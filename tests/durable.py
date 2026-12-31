"""Compile a real Gale application, kill it with SIGKILL, and reopen its files."""

import argparse
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time

import durable_lifecycle


def test(root, exe):
    def run(*args, change="", error=""):
        result = subprocess.run(
            [exe, *args],
            cwd=case,
            env=dict(os.environ, GALE_LEAKCHECK="1", CHANGE=change),
            capture_output=True,
            text=True,
            timeout=10,
        )
        if error:
            assert result.returncode == 1 and error in result.stderr, result
        else:
            assert result.returncode == 0 and "live allocations: 0" in result.stderr, result
        return result.stdout.splitlines()

    def kill(mode, stage, while_live=None):
        marker = case / "paused"
        with subprocess.Popen([exe, "run", mode], cwd=case, env=dict(os.environ, HOLD=stage)) as proc:
            try:
                deadline = time.monotonic() + 5
                while not marker.exists():
                    assert proc.poll() is None and time.monotonic() < deadline, (mode, stage)
                    time.sleep(0.005)
                assert marker.read_text() == stage
                if while_live:
                    while_live()
            finally:
                proc.kill()
                proc.wait(timeout=5)

    def lines(name):
        return (case / name).read_text().splitlines()

    def directory(name):
        path = root / name
        path.mkdir()
        return path

    case = directory("timer")
    kill("timer", "idle")
    sleeping = run("drive")
    assert sleeping[0] == "sleeping" and not (case / "sent").exists(), sleeping
    wake = int(sleeping[-1].split(":")[-1])
    assert wake > time.time() * 1000 and run("run", "timer") == sleeping
    time.sleep(max(0, wake / 1000 - time.time()) + 0.05)
    done = run("drive")
    assert done[:2] == ["completed", "profile:timer:receipt"] and done[3] == f"sleep:true:{wake}", done
    assert run("run", "timer") == done and run("cancel") == done
    assert lines("fetches") == ["timer"] and len(lines("sent")) == 1
    run("run", "different", error="run ID conflict")

    case = directory("repeatable")
    kill("step", "fetch")
    assert run("other")[0] == "ready" and len(lines("fetches")) == 1
    assert run("drive")[0] == "completed" and len(lines("fetches")) == 2

    case = directory("keyed")
    kill("keyed", "sent", lambda: run("drive", error="cannot acquire driver"))
    assert run("drive")[0] == "completed"
    key, retry = lines("attempts")
    assert key and key == retry and lines("sent") == [key]

    case = directory("unknown")
    kill("unsafe", "sent")
    assert run("drive")[0] == run("run", "unsafe")[0] == "unknown"
    assert lines("attempts") == [""]

    case = directory("cancel-unsafe")
    kill("unsafe", "sent", lambda: run("cancel"))
    assert run("drive")[0] == "unknown" and lines("attempts") == [""]

    case = directory("confirmed")
    kill("unsafe", "confirmed")
    assert run("drive")[0] == "completed" and lines("attempts") == [""]

    case = directory("cancel")
    kill("step", "fetch", lambda: run("cancel"))
    assert run("drive")[0] == "cancelled" and not (case / "sent").exists()

    for change in ("input", "name", "short"):
        case = directory(change)
        kill("step", "fetch")
        assert run("drive", change=change)[0] == "diverged" and len(lines("fetches")) == 1

    case = directory("signals")
    assert run("run", "wait")[0] == "waiting"
    assert run("signal", "other", "ignored")[0] == "waiting"
    assert run("signal", "ok", "a'?")[0] == "ready"
    assert run("drive")[0] == "waiting"
    run("signal", "ok", "b")
    assert run("drive")[:2] == ["completed", "a'?:b"]
    run("signal", "ok", "late", error="not active")

    case = directory("rollback")
    run("run", "wait")
    run("signal", "ok", "once")
    with sqlite3.connect(case / "work.db") as sql:
        sql.execute("CREATE TRIGGER reject BEFORE DELETE ON gale_signals BEGIN SELECT RAISE(ABORT,'blocked'); END")
    run("drive", error="blocked")
    with sqlite3.connect(case / "work.db") as sql:
        assert sql.execute("SELECT payload FROM gale_signals").fetchall() == [("once",)]
        assert sql.execute("SELECT output FROM gale_events WHERE kind='wait'").fetchall() == [(None,)]
        sql.execute("DROP TRIGGER reject")
    run("signal", "ok", "twice")
    assert run("drive")[1] == "once:twice"

    case = directory("early")
    run("start", "wait")
    run("signal", "ok", "first")
    run("signal", "ok", "second")
    assert run("drive")[1] == "first:second"

    case = directory("failure")
    assert run("run", "fail")[0] == run("drive")[0] == "failed"
    with sqlite3.connect(case / "work.db") as sql:
        sql.execute("UPDATE gale_format SET version=999")
    run("drive", error="unsupported durable schema")
    case = directory("serve")
    assert run("serve", "timer")[0] == "completed"
    print("PASS: process recovery, effect policies, timer, signals, cancellation, versions and replay")


def benchmark(exe, root, count):
    # Use per-child accounting, not the peak RSS of the compiler.
    start = time.perf_counter()
    with subprocess.Popen([exe, "bench", str(count)], cwd=root) as child:
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
        assert child.returncode == 0
    elapsed = time.perf_counter() - start
    rss = usage.ru_maxrss / (1024 if sys.platform == "darwin" else 1)
    db = root / "work.db"
    with sqlite3.connect(db) as sql:
        assert sql.execute("SELECT count(*) FROM gale_runs WHERE state='completed'").fetchone() == (count,)
    print(
        f"{count} runs: {elapsed:.3f}s wall, {usage.ru_utime + usage.ru_stime:.3f}s CPU, "
        f"{rss:.0f} KiB peak RSS, {db.stat().st_size} database bytes, {exe.stat().st_size} executable bytes"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--backend", default="native")
    parser.add_argument("--bench", type=int)
    opts = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        exe = root / "worker"
        subprocess.run(
            [opts.compiler, "build", "tests/durable.gl", "--release", "--backend", opts.backend, "-o", exe], check=True
        )
        if opts.bench:
            benchmark(exe, root, opts.bench)
        else:
            adapter = root / "adapter"
            subprocess.run(
                [
                    opts.compiler,
                    "build",
                    "tests/durable_adapter.gl",
                    "--release",
                    "--backend",
                    opts.backend,
                    "-o",
                    adapter,
                ],
                check=True,
            )
            result = subprocess.run(
                [adapter],
                cwd=root,
                env=dict(os.environ, GALE_LEAKCHECK="1"),
                capture_output=True,
                timeout=10,
                check=True,
            )
            assert b"live allocations: 0" in result.stderr, result
            inspect = ["otool", "-L"] if sys.platform == "darwin" else ["readelf", "-d"]
            assert b"libsqlite3" in subprocess.check_output([*inspect, exe])
            assert b"libsqlite3" not in subprocess.check_output([*inspect, adapter])
            print("PASS: application-defined journal, retry after interruption, no SQLite dependency")
            test(root, exe)
            lifecycle = root / "lifecycle"
            subprocess.run(
                [
                    opts.compiler,
                    "build",
                    "tests/durable_lifecycle.gl",
                    "--release",
                    "--backend",
                    opts.backend,
                    "-o",
                    lifecycle,
                ],
                check=True,
            )
            resolver = durable_lifecycle.instrument(root, opts.compiler, opts.backend)
            cases = root / "cases"
            cases.mkdir()
            durable_lifecycle.exercise(cases, lifecycle, resolver)
