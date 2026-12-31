"""Run with python3 bench/durable/run.py target/debug/glc [llvm|native]."""

import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile


def drive(directory, limit):
    with subprocess.Popen([exe, "drive", str(limit)], cwd=directory, stdout=subprocess.PIPE, text=True) as p:
        _, status, usage = os.wait4(p.pid, 0)
        p.returncode = os.waitstatus_to_exitcode(status)
        assert p.returncode == 0
        ns, *latency = map(int, p.stdout.read().splitlines())
    rss = usage.ru_maxrss / (1024 if sys.platform == "darwin" else 1)
    print(f"{ns / 1e9:7.3f}s {rss:6.0f}KiB", *(f"{t / 1e6:.3f}ms" for t in latency), flush=True)


with tempfile.TemporaryDirectory() as tmp:
    exe = Path(tmp).resolve() / "driver"
    backend = sys.argv[2] if len(sys.argv) > 2 else "llvm"
    subprocess.run(
        [sys.argv[1], "build", "bench/durable/driver.gl", "--release", "--backend", backend, "-o", exe], check=True
    )
    print("limit workload      wall   peak RSS  admission p50 p95")
    for limit in (1, 4, 16, 64):
        for workload, n in [("empty", 0), ("io", 128), ("cpu", 128), ("sleep", 1000)]:
            case = exe.parent / f"{workload}{limit}"
            case.mkdir()
            subprocess.run([exe, workload, str(n)], cwd=case, check=True)
            print(f"{limit:5} {workload:9}", end="")
            drive(case, limit)
            state = "sleeping" if workload == "sleep" else "completed"
            with sqlite3.connect(case / "runs.db") as db:
                assert db.execute("SELECT count(*) FROM gale_runs WHERE state=?", (state,)).fetchone() == (n,)
            if workload == "sleep":
                print(f"{limit:5} suspended", end="")
                drive(case, limit)
