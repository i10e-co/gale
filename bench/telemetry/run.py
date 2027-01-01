"""Measure application signals with no changes to the shipping allocator or checkout."""

import argparse
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]


def compiler(work):
    for folder in ("std", "packages", "runtime", "toolchain", "tools/glc", "docs/reference"):
        shutil.copytree(ROOT / folder, work / folder, ignore=shutil.ignore_patterns("target"))
    for file in ("Cargo.toml", "Cargo.lock", "rustfmt.toml"):
        shutil.copy2(ROOT / file, work / file)
    core = work / "runtime/core.gl"
    src = core.read_text()
    src = src.replace(
        "function live():",
        """function calls(): int { unsafe { return staticWord() } }
export function bench_calls(): int { unsafe { return atomicLoad(calls()) } }
function live():""",
    )
    src = src.replace("atomicAdd(live(), 1)", "atomicAdd(calls(), 1)\n    atomicAdd(live(), 1)").replace(
        "const next = size < 0", "atomicAdd(calls(), 1)\n    const next = size < 0"
    )
    core.write_text(src)
    subprocess.run(["cargo", "build", "--release", "--locked", "-p", "glc", "--bins"], cwd=work, check=True)
    return work / "target/release/glc"


MAIN = """import { nanos } from "std/time"
import { print } from "std/io"
IMPORTS
extern "C" { function bench_calls(): int }
function count(): int { unsafe { return bench_calls() } }
export function main(): void {
  let times: int[] = []
  let lost = 0
  let result = 0
  let allocations = 0
  for (let i = 0; i < 512; i++) {
    const before = count()
    const start = nanos()
    result += i
    WORK
    times.push(nanos() - start)
    allocations += count() - before
  }
  assert(result == 130816)
  print(allocations)
  print(lost)
  for (const t of times) print(t)
}
"""


def run(work, glc, backend, mode, collector):
    source = work / "bench.gl"
    binary = work / "bench"
    source.write_text(
        MAIN.replace(
            "IMPORTS", "" if mode == "plain" else 'import { begin, finish, capturing } from "std/log"'
        ).replace(
            "WORK", "" if mode == "plain" else 'if (capturing() && !finish(begin("bench", "work", null), null)) lost++'
        )
    )
    instrumented = source.read_text()
    source.write_text(instrumented.replace("unsafe { return bench_calls() }", "return 0"))
    args = ["build", source, "--release", "--backend", backend, "-o", binary]
    subprocess.run([ROOT / "target/release/glc", *args], cwd=work, check=True, stdout=subprocess.DEVNULL)
    size = binary.stat().st_size
    source.write_text(instrumented)
    subprocess.run([glc, *args], cwd=work, check=True, stdout=subprocess.DEVNULL)
    samples = []
    allocations = []
    losses = []
    export = []
    for attempt in range(6):
        capture = mode in ["local", "export"]
        command = [glc, "trace", "run", "--", binary] if capture else [binary]
        result = subprocess.run(command, cwd=work, capture_output=True, text=True, timeout=30, check=True)
        alloc, lost, *times = map(int, (result.stderr if capture else result.stdout).splitlines())
        assert len(times) == 512
        if capture:
            start, end = [json.loads(line)["result"] for line in result.stdout.splitlines()]
            assert end["exitCode"] == 0 and not end["dropped"]
            if mode == "export":
                before = time.monotonic_ns()
                response = subprocess.check_output(
                    [glc, "trace", "export", start["session"], "--otlp", collector, "--policy", "labels-only"],
                    cwd=work,
                    timeout=12,
                )
                elapsed = time.monotonic_ns() - before
                assert json.loads(response)["result"]["sent"] == 512 - lost
                if attempt:
                    export.append(elapsed / 1e6)
        if attempt:
            samples.extend(times)
            losses.append(lost)
            allocations.append(alloc / 512)
    return dict(
        bytes=size,
        allocations=statistics.median(allocations),
        perSecond=round(1e9 / statistics.mean(samples)),
        p99Ns=sorted(samples)[int(len(samples) * 0.99)],
        lost=sum(losses),
        exportMs=statistics.median(export) if export else None,
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--collector", help="explicit numeric loopback OTLP HTTP host:port")
    args = parser.parse_args()
    if os.getenv("GALE_CAPTURE_FD"):
        raise ValueError("run outside capture")
    modes = ["plain", "disabled", "local"] + (["export"] if args.collector else [])
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as path:
        work = Path(path)
        glc = compiler(work)
        for backend in ["llvm", "gust"]:
            for mode in modes:
                print(backend, mode, run(work, glc, backend, mode, args.collector), flush=True)


if __name__ == "__main__":
    main()
