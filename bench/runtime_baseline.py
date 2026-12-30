#!/usr/bin/env python3
"""Replay Phase 0 with two prebuilt glc binaries (Python 3.11+, Apple silicon).

python3 bench/runtime_baseline.py --compare bench/runtime-baseline.json
Override --native, --llvm and --wisp for other compiler installations/checkouts.
Nothing is installed. Fixtures come from local Git, not the current runtime.
"""

import argparse
import contextlib
import datetime
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
from statistics import median
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
WORK = ROOT / "target/baseline-work"
REF = "34761b1e92e0c647ce9ddf04def74f44f84a2694"
RUNS = 7
FLAGS = ["build", "--release", "--backend"]
ENV = dict(
    PATH="/usr/bin:/bin",
    MACOSX_DEPLOYMENT_TARGET="11.0",
    NO_COLOR="1",
    WISP_PROVIDER="responses",
    WISP_MODEL="test",
    WISP_BASE_URL="http://127.0.0.1:1/v1",
    no_proxy="*",
)
# All five commands are local. The terminating /exit isn't a work unit.
CYCLE = b"/memory add Phase zero\n/memory\n/context\n/reset\n/memory clear\n"
CYCLES = 64
OUTPUT = b"Preference saved.\n- Phase zero\n\nMemory cleared.\n" * CYCLES
# (source, expected stdout, units per process, unit)
PROGRAMS = {
    "hello": ("docs/examples/01_hello.gl", b"hello, world #1\n", 1, "launch"),
    "strings": ("bench/strings.gl", b"7899590\n", 400000, "items"),
    "wordcount": ("bench/wordcount.gl", b"1164\n1857\n", 2000000, "words"),
    "wisp": ("native/wisp.gl", OUTPUT, CYCLES * 5, "commands"),
}


def output(*cmd):
    return subprocess.check_output(cmd, text=True).strip()


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def fixtures(work, wisp):
    archive = subprocess.check_output(
        ["git", "archive", REF, "tests/run", *(s for s, *_ in PROGRAMS.values() if s != "native/wisp.gl")], cwd=ROOT
    )
    subprocess.run(["tar", "-xf", "-", "-C", work], input=archive, check=True)
    if wisp is None:
        return None
    project = work / "wisp"
    project.mkdir()
    # Hash the original snapshot paths before adapting the pre-Gale manifest.
    manifest = "gale.toml" if (wisp / "gale.toml").is_file() else "gs.toml"
    shutil.copyfile(wisp / manifest, project / manifest)
    for path in (wisp / "native").rglob("*.gl"):
        dest = project / path.relative_to(wisp)
        dest.parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(path, dest)
    files = sorted(p for p in project.rglob("*") if p.is_file())
    tree = "".join(f"{sha(p)}  {p.relative_to(project)}\n" for p in files)
    if manifest != "gale.toml":
        (project / manifest).rename(project / "gale.toml")
    return hashlib.sha256(tree.encode()).hexdigest()


def build(compiler, backend, source, exe, env):
    if source.name == "wisp.gl":
        project = source.parents[1]
    else:
        project = source.parent
        (project / "gale.toml").write_text(f'[package]\nname="fixture"\nversion="0.1.0"\nentry="{source.name}"\n')
    exe.unlink(missing_ok=True)
    # subprocess.run(timeout=...) polls waitpid at up to 50 ms intervals.
    start = time.perf_counter_ns()
    subprocess.run([compiler, *FLAGS, backend, "-o", exe], env=env, cwd=project, check=True, stdout=subprocess.DEVNULL)
    return (time.perf_counter_ns() - start) / 1e6


def contracts(work, compiler, backend, env):
    """Like tests/programs.rs, but require the leak line on every normal return."""
    exe = work / "contract"
    passed = {}
    for path in sorted((work / "tests/run").glob("*.gl")):
        build(compiler, backend, path, exe, env)
        text = path.read_text()
        panic = re.match(r"// panic: (.+)", text)
        expected = "".join(s + "\n" for s in re.findall(r"^// out: (.*)$", text, re.M))
        result = subprocess.run(
            [exe], cwd=work, env=dict(env, GALE_LEAKCHECK="1"), input="", capture_output=True, text=True, timeout=30
        )
        if panic:
            ok = result.returncode == 101 and result.stderr.startswith(f"panic: {panic[1]}\n  at ")
        else:
            ok = result.returncode == 0 and result.stdout == expected and result.stderr == "live allocations: 0\n"
        if not ok:
            raise RuntimeError(f"{backend}/{path.name}: {result}")
        passed[path.stem] = result.returncode
    if not passed:
        raise RuntimeError("Missing contracts")
    print(f"{backend}: {len(passed)} contracts passed ({sum(bool(v) for v in passed.values())} panics)")
    return passed


def link_evidence(work, compiler, backend, source, exe, env):
    # Only instrument the discarded warm-up build. Capture the actual inputs
    # before glc deletes them; a symbol in the binary needn't have come from Rust.
    trace = work / "trace"
    with tempfile.TemporaryDirectory(dir=work) as folder:
        tool = Path(folder) / "ld"
        tool.write_text("""#!/bin/sh
set -eu
for arg do
  case "$arg" in
    *.a|*.o) cp "$arg" "$TRACE/" ;;
  esac
done
exec /usr/bin/ld "$@"
""")
        tool.chmod(0o700)
        trace.mkdir()
        build(compiler, backend, source, exe, dict(env, TRACE=str(trace), PATH=f"{folder}:{env['PATH']}"))
    objects = sorted(trace.glob("*.o"))
    if not objects:
        raise RuntimeError("No linker inputs captured")
    refs = set()
    for obj in objects:
        refs.update(output("nm", "-uj", obj).splitlines())
    evidence = {
        "objects": [p.name for p in objects],
        "archives_sha256": {p.name: sha(p) for p in sorted(trace.glob("*.a"))},
        "archive_members": {p.name: output("ar", "t", p).splitlines() for p in sorted(trace.glob("*.a"))},
        "object_imports": sorted(refs),
        "dylibs": [line.split()[0] for line in output("otool", "-L", exe).splitlines()[1:]],
        "defined_gale_names": sum(
            s.startswith("_gale_") and s != "_gale_entry" for s in output("nm", "-gjU", exe).splitlines()
        ),
    }
    shutil.rmtree(trace)
    return evidence


def timed(work, exe, args, data):
    # Fresh HOME/cwd per process. File-backed streams can't deadlock wait4.
    # ru_maxrss is per child, in bytes on Darwin; RUSAGE_CHILDREN is cumulative.
    with (
        tempfile.TemporaryDirectory(dir=work) as home,
        contextlib.chdir(home),
        open("in", "w+b") as inp,
        open("out", "w+b") as out,
        open("err", "w+b") as err,
    ):
        inp.write(data)
        inp.seek(0)
        actions = [(os.POSIX_SPAWN_DUP2, f.fileno(), i) for i, f in enumerate((inp, out, err))]
        env = dict(ENV, HOME=home, TMPDIR=home, GALE_LEAKCHECK="1")
        start = time.perf_counter_ns()
        pid = os.posix_spawn(exe, [exe, *args], env, file_actions=actions)
        signal.alarm(30)
        try:
            _, status, usage = os.wait4(pid, 0)
        except TimeoutError:
            os.kill(pid, signal.SIGKILL)
            os.wait4(pid, 0)
            raise
        finally:
            signal.alarm(0)
        elapsed = (time.perf_counter_ns() - start) / 1e6
        out.seek(0)
        err.seek(0)
        stdout, stderr = out.read(), err.read()
        want_err = b"live allocations: 0\n"
        if args == ["--new"]:
            session = re.match(rb"Session ([a-f0-9-]{36})\n", stderr)
            if not session or not (Path(".wisp/sessions") / session[1].decode()).is_dir():
                raise RuntimeError(f"Wisp did not create a local session: {stderr!r}")
            stderr = stderr[session.end() :]
            want_err = b"Context and usage cleared.\n" * data.count(b"/reset\n") + want_err
        if status or not usage.ru_maxrss or stderr != want_err:
            raise RuntimeError(f"{exe.name}: wait status {status}, stderr {stderr!r}")
        return elapsed, usage.ru_maxrss, stdout


def measure(work, compilers, name, env):
    rel, want, units, unit = PROGRAMS[name]
    source = work / ("wisp" if name == "wisp" else "") / rel
    exes = {b: work / f"{name}-{b}" for b in compilers}
    samples, results = {}, {}
    for backend, compiler in compilers.items():
        link = link_evidence(work, compiler, backend, source, exes[backend], env)
        results[backend] = {"source": rel, "unit": unit, "units": units, "link": link, "metrics": {}}
        samples[backend] = {"build_ms": [], "executable_bytes": [], "peak_rss_bytes": [], "units_per_s": []}
        if name in ("hello", "wisp"):
            samples[backend]["startup_ms"] = []
    # Pair builds and launches to reduce bias from host load changes.
    for _ in range(RUNS):
        for backend, compiler in compilers.items():
            exe = exes[backend]
            samples[backend]["build_ms"].append(build(compiler, backend, source, exe, env))
            samples[backend]["executable_bytes"].append(exe.stat().st_size)
    args, data = (["--new"], CYCLE * CYCLES + b"/exit\n") if name == "wisp" else ([], b"")
    for i in range(RUNS + 1):
        for backend, exe in exes.items():
            elapsed, rss, stdout = timed(work, exe, args, data)
            if stdout != want:
                raise RuntimeError(f"{name}: unexpected stdout {stdout[:200]!r}")
            startup = elapsed
            if name == "wisp":
                startup, _, text = timed(work, exe, ["--new"], b"/exit\n")
                if text:
                    raise RuntimeError(f"Unexpected Wisp startup output: {text!r}")
            if i:  # discard one launch of each mode, including first-run OS validation
                metrics = samples[backend]
                metrics["peak_rss_bytes"].append(rss)
                metrics["units_per_s"].append(units * 1000 / elapsed)
                if "startup_ms" in metrics:
                    metrics["startup_ms"].append(startup)
    for backend, exe in exes.items():
        if name == "wisp":
            bad = subprocess.run([exe, "--invalid"], cwd=work, env=env, capture_output=True, timeout=10)
            if (bad.returncode, bad.stdout, bad.stderr) != (1, b"", b"wisp: unknown option; see --help\n"):
                raise RuntimeError(f"Unexpected Wisp error: {bad}")
        summary = results[backend]["metrics"]
        for key, values in samples[backend].items():
            values = [round(v, 4) for v in values]
            mid = median(values)
            summary[key] = {"median": mid, "mad": round(median(abs(x - mid) for x in values), 4), "samples": values}
        print(backend, name, {k: v["median"] for k, v in summary.items()})
    return results


def compare(old, new):
    for key in ("host", "protocol", "contracts"):
        if old[key] != new[key]:
            raise SystemExit(f"Not comparable: {key} changed")
    flags = []
    for backend, programs in old["results"].items():
        for name, base in programs.items():
            current = new["results"][backend][name]
            for k in ("unit", "units", "source"):
                if current[k] != base[k]:
                    raise SystemExit(f"Not comparable: {name} {k} changed")
            for k in ("dylibs", "archives_sha256"):
                added = set(current["link"][k]) - set(base["link"][k])
                if added:
                    flags.append(f"{backend}/{name} added {k}: {sorted(added)}")
            for k, v in base["metrics"].items():
                change = current["metrics"][k]["median"] - v["median"]
                # One-sided, robust to single outliers. Zero observed variation
                # means flag any adverse change; confirm with a second batch.
                if (change if k != "units_per_s" else -change) > 3 * v["mad"]:
                    flags.append(f"{backend}/{name} {k}: {change / v['median']:+.1%}")
    if flags:
        raise SystemExit("Review new dependencies and repeat metric flags (>3 baseline MAD):\n" + "\n".join(flags))
    print("No adverse median beyond 3 baseline MAD")


def timeout(*_):
    raise TimeoutError("Workload did not exit in 30s")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native", type=Path, default=ROOT / "target/release/glc")
    parser.add_argument("--llvm", type=Path, default=ROOT / "target/wisp-llvm-check/release/glc")
    parser.add_argument("--wisp", type=Path, default=ROOT.parent / "wisp")
    parser.add_argument("--out", type=Path, default=WORK / "result.json")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--compare", type=Path)
    mode.add_argument("--contracts-only", action="store_true", help="replay both suites without Wisp or timing")
    args = parser.parse_args()
    if (platform.system(), platform.machine()) != ("Darwin", "arm64"):
        parser.error("requires Apple silicon macOS (ld, Mach-O, Darwin RSS units)")
    prior = json.loads(args.compare.read_text()) if args.compare else None
    if prior and args.compare.resolve() == args.out.resolve():
        parser.error("cannot overwrite the comparison reference")
    if prior:
        # Only the leak counter's spelling changed. Still compare its value.
        prior_env = prior["protocol"]["env"]
        if "GLRS_LEAKCHECK" in prior_env and "GALE_LEAKCHECK" not in prior_env:
            prior_env["GALE_LEAKCHECK"] = prior_env.pop("GLRS_LEAKCHECK")
    signal.signal(signal.SIGALRM, timeout)
    compilers = {"native": args.native.resolve(), "llvm": args.llvm.resolve()}
    WORK.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=WORK) as folder:
        work = Path(folder)
        env = dict(ENV, TMPDIR=folder, HOME=folder)
        tree = fixtures(work, None if args.contracts_only else args.wisp)
        if prior and tree != prior["protocol"]["wisp_tree_sha256"]:
            raise SystemExit("Not comparable: Wisp changed; supply the matching snapshot with --wisp PATH")
        # The original Rust CLI embedded the compiler. Gale glc invokes a
        # sibling compiler whose identity is now part of the measurement.
        tools = {b: p.with_name("galec") for b, p in compilers.items()}
        tool_hash = {k: sha(p) for k, p in tools.items() if p.is_file()}
        compilers_hash = {k: sha(p) for k, p in compilers.items()}
        checks = {b: contracts(work, glc, b, env) for b, glc in compilers.items()}
        if args.contracts_only:
            return
        report = {
            "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
            "glc_sha256": compilers_hash,
            "galec_sha256": tool_hash,
            "host": {
                "cpu": output("sysctl", "-n", "machdep.cpu.brand_string"),
                "arch": platform.machine(),
                "memory_bytes": int(output("sysctl", "-n", "hw.memsize")),
                "macOS": output("sw_vers", "-productVersion"),
                "build": output("sw_vers", "-buildVersion"),
                "sdk": output("xcrun", "--sdk", "macosx", "--show-sdk-version"),
                "python": platform.python_version(),
            },
            "protocol": {
                "fixtures": REF,
                "wisp_tree_sha256": tree,
                "runs": RUNS,
                "flags": FLAGS + ["<backend>", "-o", "<exe>"],
                "env": dict(ENV, GALE_LEAKCHECK="1"),
                "stdin_wisp": f"--new: {CYCLES} x {CYCLE.decode()}then /exit",
                "startup_ms": "spawn to exit: hello or wisp --new with /exit (fresh HOME)",
                "sampling": "one warmup each; native then LLVM per repetition; wait4 RSS and rates include startup and shutdown",
                "comparison": "flag median worse by >3 baseline MAD; higher units_per_s is better; repeat to confirm",
            },
            "contracts": checks,
            "results": {b: {} for b in compilers},
        }
        for name in PROGRAMS:
            for backend, result in measure(work, compilers, name, env).items():
                report["results"][backend][name] = result
        for backend, compiler in compilers.items():
            if sha(compiler) != report["glc_sha256"][backend]:
                raise SystemExit(f"{compiler} changed during run")
            if backend in tool_hash and sha(tools[backend]) != tool_hash[backend]:
                raise SystemExit(f"{tools[backend]} changed during run")
    args.out.write_text(json.dumps(report, indent=2) + "\n")
    if prior:
        compare(prior, report)


if __name__ == "__main__":
    main()
