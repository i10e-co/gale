#!/usr/bin/env python3
"""Time release programs, or compare the working compiler with a Git revision.

python3 bench/run.py                 # native vs LLVM, all programs
python3 bench/run.py --only llvm     # one backend
python3 bench/run.py fib sieve       # selected programs
python3 bench/run.py --compare HEAD  # working tree vs last commit
"""

import argparse
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import NamedTuple

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "target" / "bench"
RUNS = 5
PAIRS = 7
RUN_LIMIT = 0.05
BUILD_LIMIT = 0.10


def compiler(root, backends):
    # The first Gale changeset still has a pre-rename parent.
    name = "galec" if (root / "toolchain/galec").is_dir() else "glrsc"
    if (root / "toolchain/driver").is_dir():
        name = "glc"
    features = ["--features", "llvm"] if "llvm" in backends else ["--no-default-features"]
    target = root / "target"
    subprocess.run(
        ["cargo", "build", "--locked", "--release", "-q", "-p", name, "--bin", name, "--target-dir", target, *features],
        cwd=root,
        check=True,
    )
    return target / "release" / name


def timed(command):
    start = time.perf_counter_ns()
    result = subprocess.run(command, capture_output=True, timeout=60)
    elapsed = (time.perf_counter_ns() - start) / 1e6
    if result.returncode:
        raise RuntimeError(f"{command[0]} exited with {result.returncode}: {result.stderr.decode(errors='replace')}")
    return elapsed, result.stdout


def build(cc, prog, backend, exe):
    exe.unlink(missing_ok=True)
    elapsed, _ = timed([cc, "build", prog, "--release", "--backend", backend, "-o", exe])
    if not exe.is_file():
        raise RuntimeError(f"{cc} did not produce {exe}")
    return elapsed


def run(exe, expected):
    elapsed, output = timed([exe])
    if output != expected:
        raise RuntimeError(f"{exe.name} OUTPUT DIFFERS: expected {expected!r}, got {output!r}")
    return elapsed


class Measurement(NamedTuple):
    before: float
    after: float
    ratio: float
    count: int
    spread: float

    def __str__(self):
        return (
            f"{self.before:8.2f} -> {self.after:8.2f} ms  paired {self.ratio - 1:+.1%}  "
            f"({self.count} pairs, MAD {self.spread:.1%})"
        )


def paired(measure, limit):
    """Alternate order and keep every timed sample, including confirmation runs."""
    base, head = [], []
    for count in (PAIRS, 2 * PAIRS, 6 * PAIRS):
        for pair in range(len(base), count):
            if pair % 2 == 0:
                base.append(measure(0))
                head.append(measure(1))
            else:
                head.append(measure(1))
                base.append(measure(0))
        ratios = [b / a for a, b in zip(base, head)]
        ratio = statistics.median(ratios)
        spread = statistics.median(abs(r - ratio) for r in ratios)
        # A busy host can move even identical binaries outside the budget.
        # Spend more time on noisy cases, never raise or waive the limit.
        if spread <= limit and (ratio <= 1 + limit or count >= 2 * PAIRS):
            break
    return Measurement(statistics.median(base), statistics.median(head), ratio, len(base), spread)


def workloads(base, current):
    """Don't let dropping or shortening a benchmark hide a regression."""
    old = {p.name: p for p in base.glob("*.gl")}
    new = {p.name: p for p in current.glob("*.gl")}
    if not old or not new:
        raise RuntimeError("missing benchmark suite")
    missing = old.keys() - new.keys()
    if missing:
        raise RuntimeError(f"removed benchmarks: {', '.join(sorted(missing))}")
    for name in sorted(new):
        if name in old and old[name].read_bytes() != new[name].read_bytes():
            yield name + " (base)", old[name]
        yield name, new[name]


def check_limits(results):
    if not results:
        raise RuntimeError("no measurements")
    failures = []
    for name, (builds, runs) in results.items():
        for metric, measurement, limit in (("build", builds, BUILD_LIMIT), ("run", runs, RUN_LIMIT)):
            ratio = measurement.ratio
            if ratio > 1 + limit:
                failures.append(f"{name} {metric}: {ratio - 1:+.1%} (limit +{limit:.0%})")
    if failures:
        raise RuntimeError("performance regressions:\n" + "\n".join(failures))


def compare(revision, cc, backends, work):
    sha = subprocess.check_output(
        ["git", "rev-parse", "--verify", "--end-of-options", f"{revision}^{{commit}}"], cwd=ROOT, text=True
    ).strip()
    print(f"Base {sha}; limits: build +{BUILD_LIMIT:.0%}, runtime +{RUN_LIMIT:.0%}")
    archive = subprocess.check_output(["git", "archive", sha], cwd=ROOT)
    subprocess.run(["tar", "-xf", "-", "-C", work], input=archive, check=True)
    programs = list(workloads(work / "bench", ROOT / "bench"))
    compilers = [compiler(work, backends), cc]
    results = {}
    for name, prog in programs:
        expected = None
        for backend in backends:
            exes = [work / f"{side}-{backend}" for side in ("base", "head")]

            def compile_one(side):
                return build(compilers[side], prog, backend, exes[side])

            print(f"{name}/{backend}", flush=True)
            for side in (0, 1):
                compile_one(side)  # Warm the compiler and linker before measuring.
            builds = paired(compile_one, BUILD_LIMIT)
            # Validate every run, including warmups, against the first base result.
            if expected is None:
                _, expected = timed([exes[0]])
            else:
                run(exes[0], expected)
            run(exes[1], expected)
            runs = paired(lambda side: run(exes[side], expected), RUN_LIMIT)
            results[f"{name}/{backend}"] = builds, runs
            print(f"  build {builds}\n  run   {runs}")
    check_limits(results)
    print(f"PASS {len(programs)} programs x {len(backends)} backends: output, build time and runtime")


def report(cc, backends, programs):
    print(f"{'program':<12}" + "".join(f"{b:>10}" for b in backends) + ("   speedup" if len(backends) == 2 else ""))
    speedups = []
    for prog in programs:
        results = {}
        expected = None
        for backend in backends:
            exe = OUT / f"{prog.stem}-{backend}"
            build(cc, prog, backend, exe)
            if expected is None:
                first, expected = timed([exe])
            else:
                first = run(exe, expected)
            times = [first] + [run(exe, expected) for _ in range(RUNS - 1)]
            results[backend] = statistics.median(times) / 1000
        line = f"{prog.stem:<12}" + "".join(f"{results[b]:>9.3f}s" for b in backends)
        if len(backends) == 2:
            speedups.append(results["llvm"] / results["native"])
            line += f"   {speedups[-1]:>6.2f}x"
        print(line)
    if speedups:
        print(
            f"\np50 speedup of Gust (native) over LLVM: {statistics.median(speedups):.2f}x over {len(speedups)} programs"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--only", choices=("llvm", "gust", "native"))
    parser.add_argument("--compare", metavar="REV", help="check the full suite against a Git revision")
    parser.add_argument("programs", nargs="*")
    args = parser.parse_intermixed_args()
    if args.compare is not None and (not args.compare or args.programs):
        parser.error("--compare needs a revision and runs the full suite")
    if args.only == "gust":
        args.only = "native"  # stable benchmark keys across revisions
    backends = [args.only] if args.only else ["llvm", "native"]
    programs = sorted((ROOT / "bench").glob("*.gl"))
    unknown = set(args.programs) - {p.stem for p in programs}
    if unknown or not programs:
        parser.error(f"unknown benchmarks or empty suite: {sorted(unknown)}")
    cc = compiler(ROOT, backends)
    OUT.mkdir(parents=True, exist_ok=True)
    if args.compare:
        with tempfile.TemporaryDirectory(dir=OUT) as folder:
            compare(args.compare, cc, backends, Path(folder))
    else:
        report(cc, backends, [p for p in programs if not args.programs or p.stem in args.programs])


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f"FAILED: {error}")
