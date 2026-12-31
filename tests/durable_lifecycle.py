"""Black-box tests of worker admission, cancellation, retry and reconciliation."""

import concurrent.futures
import contextlib
import http.server
import os
from pathlib import Path
import sqlite3
import subprocess
import threading
import time


def instrument(root, compiler, backend):
    """Gate the actual SQLite transaction between writes, without production hooks."""
    source = Path("std/durable/adapters/sqlite.gl").read_text()
    anchor = "    try query(db, write)"
    assert source.count(anchor) == 1
    source = source.replace(anchor, anchor + "\n    boundary(write.sql)")
    # Only the resolution commit, before the caller can acknowledge it.
    anchor = '  try query(db, q("COMMIT", []))\n  return 1'
    assert source.count(anchor) == 1
    source = source.replace(anchor, anchor.replace("  return 1", '  boundary("committed")\n  return 1'))
    (root / "gated.gl").write_text(
        'import { writeAtomic } from "std/fs"\nimport { env } from "std/process"\nimport { sleepMs } from "std/time"\n'
        + source.replace("function sqlite(", "function gated(")
        + """
function boundary(statement: string): void {
  if (statement.startsWith(env("BREAK_AT") ?? "-")) {
    assert(writeAtomic("boundary", "reached") == "")
    while (true) sleepMs(50)
  }
}
"""
    )
    main = root / "resolver.gl"
    main.write_text("""import { sqlite } from "std/durable/adapters/sqlite"
import { gated } from "./gated"
import { DurableError, open, completed } from "std/durable"
export function main(): void throws DurableError {
  const db = open(try gated("work.db"))
  const h = try db.openRun("0")
  const op = try h.uncertainEffect()
  try h.resolve(op.id, op.revision, completed("receipt", "test"))
}
""")
    exe = root / "resolver"
    subprocess.run([compiler, "build", main, "--release", "--backend", backend, "-o", exe], check=True)
    return exe


def exercise(root, exe, resolver):
    def new(name, *inputs):
        nonlocal case
        case = root / name
        case.mkdir()
        for i, value in enumerate(inputs):
            run("start", str(i), value)

    def run(*args, error="", **env):
        p = subprocess.run(
            [exe, *args],
            cwd=case,
            env=dict(os.environ, GALE_LEAKCHECK="1", **env),
            capture_output=True,
            text=True,
            timeout=45,
        )
        if error:
            assert p.returncode == 1 and error in p.stderr, (args, p)
        else:
            assert p.returncode == 0 and "live allocations: 0" in p.stderr, (args, p)
        return p.stdout.splitlines()

    @contextlib.contextmanager
    def process(*args, program=exe, **env):
        with subprocess.Popen([program, *args], cwd=case, env=dict(os.environ, **env)) as p:
            try:
                yield p
            finally:
                if p.poll() is None:
                    p.kill()
                p.wait(timeout=5)

    def query(sql, args=()):
        with contextlib.closing(sqlite3.connect(case / "work.db")) as db, db:
            return db.execute(sql, args).fetchall()

    def states():
        return [r[0] for r in query("SELECT state FROM gale_runs ORDER BY rowid")]

    def wait(proc, name):
        end = time.monotonic() + 8
        while not (case / name).exists():
            assert proc.poll() is None and time.monotonic() < end, (case, name, proc.poll())
            time.sleep(0.003)

    def lines(name):
        return (case / name).read_text().splitlines()

    def release(p):
        (case / "release").write_text("go")
        assert p.wait(timeout=8) == 0

    def inspect():
        effect, state = run("inspect", "0")
        oid, rev, name, payload, policy = effect.split(":")
        assert state == "unknown" and (name, payload, policy) == ("publish", "article", "stopIfUncertain")
        return oid, rev

    case = root
    new("migration")
    with contextlib.closing(sqlite3.connect(case / "work.db")) as db:
        db.executescript("""
        CREATE TABLE gale_format(slot INTEGER PRIMARY KEY CHECK(slot=1), version INTEGER NOT NULL);
        INSERT INTO gale_format VALUES(1,1);
        CREATE TABLE gale_runs(id TEXT PRIMARY KEY,workflow TEXT NOT NULL,version INTEGER NOT NULL,input TEXT NOT NULL,
            state TEXT NOT NULL DEFAULT 'ready',result TEXT NOT NULL DEFAULT '',wake INTEGER NOT NULL DEFAULT 0,waiting TEXT NOT NULL DEFAULT '');
        CREATE TABLE gale_events(id TEXT,pos INTEGER,kind TEXT NOT NULL,name TEXT NOT NULL,input TEXT NOT NULL,
            token TEXT NOT NULL,wake INTEGER NOT NULL,output TEXT,PRIMARY KEY(id,pos));
        CREATE TABLE gale_signals(seq INTEGER PRIMARY KEY,id TEXT NOT NULL,name TEXT NOT NULL,payload TEXT NOT NULL);
        INSERT INTO gale_runs(id,workflow,version,input,state) VALUES ('0','job',1,'publish','ready'),
            ('1','job',1,'fast','ready'),('2','job',1,'fast','cancelled'),('3','job',1,'publish','unknown');
        INSERT INTO gale_events VALUES ('0',0,'step','prepare','','',0,'article'),
            ('0',1,'unsafe','publish','article','',0,NULL),('1',0,'step','now','fast','',0,'ok'),
            ('3',0,'unsafe','publish','article','',0,NULL);
        CREATE TRIGGER fail_upgrade BEFORE UPDATE ON gale_format BEGIN SELECT RAISE(ABORT,'rollback'); END;
        """)
    run("serial", error="rollback")
    assert query("SELECT version FROM gale_format") == [(1,)] and len(query("PRAGMA table_info(gale_events)")) == 8
    query("DROP TRIGGER fail_upgrade")
    run("serial")
    assert query("SELECT version FROM gale_format") == [(2,)]
    assert states() == ["unknown", "completed", "cancelled", "unknown"]
    assert query("SELECT stopped FROM gale_runs ORDER BY id") == [(0,), (0,), (1,), (1,)]
    run("resolve", "0", *inspect(), "legacy")
    run("serial")
    assert lines("verified") == ["legacy"] and not any((case / f).exists() for f in ("prepared", "published", "fast"))
    print("PASS: v1 migration, rollback, cancellation and confirmed history")
    new("limits")
    for count in ("0", "-1", "65"):
        run("drive", count, error="concurrency")
    run("barrier")
    assert states() == ["completed"] * 100
    new("sleepers")
    run("sleepers")
    assert states() == ["sleeping"] * 1000 + ["completed"]
    run("cancel", "1")
    assert states()[1] == "cancelled"
    new("serial", "slow", "fast")
    with process("serial") as p:
        wait(p, "slow")
        assert not (case / "fast").exists()
        release(p)
    new("concurrent", "slow", "wait", "fail", "fast")
    with process("drive", "2") as p:
        wait(p, "fast")
        wait(p, "slow")
        run("drive", "4", error="cannot acquire driver")
        deadline = time.monotonic() + 5
        while states() != ["ready", "waiting", "failed", "completed"]:
            assert time.monotonic() < deadline
            time.sleep(0.002)
        run("cancel", "1")
        run("signal", "1", error="not active")
        run("start", "another", "other")
        wait(p, "other")
        assert p.poll() is None
    (case / "release").write_text("go")
    run("drive", "4")
    assert states() == ["completed", "cancelled", "failed", "completed", "completed"]
    assert lines("fast") == ["fast"] and len(lines("slow-calls")) == len(lines("other-calls")) == 2
    new("drain-error", "slow", "other")
    query("""CREATE TRIGGER blocked BEFORE UPDATE OF output ON gale_events WHEN NEW.id='1'
        BEGIN SELECT RAISE(ABORT,'storage failure'); END""")
    with subprocess.Popen([exe, "drive", "2"], cwd=case, stderr=subprocess.PIPE) as p:
        wait(p, "slow")
        wait(p, "other")
        (case / "release").write_text("yes")
        assert p.wait(timeout=6) == 1 and b"storage failure" in p.stderr.read()
    query("DROP TRIGGER blocked")
    run("drive", "2")
    assert states() == ["completed", "completed"] and len(lines("slow-calls")) == 1 and len(lines("other-calls")) == 2
    new("same-id")
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        list(pool.map(lambda _: run("start", "0", "fast"), range(12)))
    run("drive", "4")
    assert lines("fast") == ["fast"] and states() == ["completed"]
    new("shutdown", "slow", "other", "fast")
    with process("shutdown") as p:
        wait(p, "slow")
        wait(p, "other")
        (case / "shutdown").write_text("stop")
        wait(p, "stopping")
        release(p)
    assert states() == ["completed", "completed", "ready"]
    run("drive", "2")
    assert states() == ["completed"] * 3
    print("PASS: bounded 4/100, 1000 timers, exclusion, isolation, kill/restart, shutdown")

    new("local")
    run("local")
    assert states() == ["cancelled"] and not (case / "later").exists()
    new("remote", "cancel", "other", "fast")
    with process("drive", "2") as p:
        wait(p, "cancel")
        wait(p, "other")
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            list(pool.map(lambda _: run("cancel", "0"), range(4)))
        wait(p, "observed")
        wait(p, "fast")
        release(p)
    assert states() == ["cancelled", "completed", "completed"] and not (case / "later").exists()
    for mode, marker, state in [("command", "child", "unknown"), ("confirm", "confirm", "cancelled")]:
        new(mode, mode)
        with process("drive", "1") as p:
            wait(p, marker)
            run("cancel", "0")
            assert p.wait(timeout=6) == 0
        assert (case / "observed").exists() and not (case / "later").exists() and states() == [state]
        if mode == "command":
            try:
                os.kill(int(lines("child")[0]), 0)
            except ProcessLookupError:
                pass
            else:
                raise AssertionError("child still running")
        else:
            assert query("SELECT output FROM gale_events") == [("late success",)]

    for i in range(15):
        new(f"race{i}", "race")
        query("""CREATE TRIGGER check_stop BEFORE INSERT ON gale_events
            WHEN (SELECT stopped FROM gale_runs WHERE id=NEW.id)
            BEGIN SELECT RAISE(ABORT,'admitted after stop'); END""")
        run("race")
        assert query("SELECT output FROM gale_events WHERE pos=0") == [("sent",)]
        before = query("SELECT name,output FROM gale_events ORDER BY pos")
        assert states()[0] in ("cancelled", "completed")
        assert (case / "second").exists() == (len(before) == 2)
        run("serial")
        assert query("SELECT name,output FROM gale_events ORDER BY pos") == before

    disconnected = threading.Event()

    class Stream(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Length", "1048576")
            self.end_headers()
            try:
                while True:
                    self.wfile.write(b"x" * 4096)
                    time.sleep(0.005)
            except OSError:
                disconnected.set()

        def log_message(self, *args):
            pass

    new("stream", "http")
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Stream) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with process("drive", "1", URL=f"http://127.0.0.1:{server.server_port}/") as p:
                wait(p, "stream")
                run("cancel", "0")
                assert p.wait(timeout=6) == 0 and disconnected.wait(2)
        finally:
            server.shutdown()
            thread.join()
    assert (case / "observed").exists() and not (case / "later").exists() and states() == ["cancelled"]
    print("PASS: local and remote cancellation, HTTP, command, confirmed late effect")

    new("lost", "publish")
    with process("drive", "2", PAUSE="after") as p:
        wait(p, "after")
    run("drive", "2")
    oid, rev = inspect()
    run("resolve", "0", "wrong", rev, "bad", error="stale")
    for table, action in [("gale_resolutions", "INSERT"), ("gale_events", "UPDATE"), ("gale_runs", "UPDATE")]:
        query(f"CREATE TRIGGER abort_resolution AFTER {action} ON {table} BEGIN SELECT RAISE(ABORT,'interrupted'); END")
        run("resolve", "0", oid, rev, "bad", error="interrupted")
        query("DROP TRIGGER abort_resolution")
        assert inspect() == (oid, rev) and run("audit", "0") == ["unknown"]

    for statement in ("INSERT INTO gale_resolutions", "UPDATE gale_events", "UPDATE gale_runs"):
        with process(program=resolver, BREAK_AT=statement) as p:
            wait(p, "boundary")
        (case / "boundary").unlink()
        assert inspect() == (oid, rev) and run("audit", "0") == ["unknown"]

    def resolve(receipt):
        return subprocess.run(
            [exe, "resolve", "0", oid, rev, receipt], cwd=case, capture_output=True, text=True, timeout=6
        )

    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        attempts = list(pool.map(resolve, ["proof-a", "proof-b"]))
    assert sorted(r.returncode for r in attempts) == [0, 1], attempts
    winner = next(r.args[-1] for r in attempts if r.returncode == 0)
    assert run("audit", "0") == ["1:completed:verified", "ready"]
    run("drive", "2")
    assert lines("verified") == [winner] and lines("prepared") == ["prepared"] and lines("published") == ["applied"]
    assert states() == ["completed"]
    new("committed", "publish")
    run("serial", PAUSE="error")
    with process(program=resolver, BREAK_AT="committed") as p:
        wait(p, "boundary")
    assert run("audit", "0") == ["1:completed:test", "ready"]
    run("serial")
    assert lines("verified") == ["receipt"] and lines("published") == ["applied"]
    new("never", "publish")
    for revision in ("1", "2"):
        with process("drive", "2", PAUSE="before") as p:
            wait(p, "before")
        (case / "before").unlink()
        run("serial")
        oid, rev = inspect()
        assert rev == revision
        if rev == "2":
            run("resolve", "0", oid, "1", "stale", error="stale")
        run("resolve", "0", oid, rev, "retry")
        assert not (case / "published").exists()
    run("drive", "2")
    assert lines("published") == ["applied"] and lines("verified") == ["issued"]
    assert run("audit", "0") == ["1:notExecuted:not found", "2:notExecuted:not found", "completed"]
    new("abandon", "publish")
    run("serial", PAUSE="error")
    run("resolve", "0", *inspect(), "abandon")
    run("serial")
    assert run("audit", "0") == ["1:abandoned:no proof", "abandoned"]
    new("stop", "publish")
    with process("drive", "2", PAUSE="after") as p:
        wait(p, "after")
        run("cancel", "0")
        oid, rev = inspect()
        run("resolve", "0", oid, rev, "proof", error="cannot acquire driver")
    run("resolve", "0", oid, rev, "proof")
    run("serial")
    assert states() == ["cancelled"] and not (case / "verified").exists()
    print("PASS: verified receipt, not executed, stale/competing operators, rollback and stop precedence")

    def due():
        # Advance only the persisted deadlines in an isolated test database.
        query("UPDATE gale_runs SET wake=1 WHERE state='retrying'")
        query("UPDATE gale_events SET retry_at=1 WHERE retry_at>0")

    for mode, count, state in [
        ("recover", 3, "completed"),
        ("exhaust", 3, "failed"),
        ("permanent", 1, "failed"),
        ("keyed", 2, "completed"),
        ("unsafe", 1, "unknown"),
        ("elapsed", 1, "failed"),
    ]:
        new(mode, mode)
        for _ in range(count):
            due()
            run("serial")
        run("serial")
        assert states() == [state] and len(lines("requests")) == count, (mode, states())
        assert run("ops", "0")[0].startswith(f"{count}:3:0:")
        if mode in ("exhaust", "elapsed"):
            assert query("SELECT result FROM gale_runs") == [("RetryExhausted",)]
        if mode == "keyed":
            assert len(lines("applied")) == 1 and lines("requests")[0] == lines("requests")[1]

    class Receiver(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            key = self.headers["Idempotency-Key"]
            assert key and self.rfile.read(int(self.headers["Content-Length"])) == b"article"
            received.append(key)
            if key not in receipts:
                receipts[key] = b"receipt"
                self.close_connection = True  # apply but drop the acknowledgement
                return
            self.send_response(200)
            self.send_header("Content-Length", str(len(receipts[key])))
            self.end_headers()
            self.wfile.write(receipts[key])

        def log_message(self, *args):
            pass

    received, receipts = [], {}
    new("receiver", "remote-key")
    with http.server.HTTPServer(("127.0.0.1", 0), Receiver) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            url = f"http://127.0.0.1:{server.server_port}/"
            run("serial", URL=url)
            assert states() == ["retrying"]
            due()
            run("serial", URL=url)
        finally:
            server.shutdown()
            thread.join()
    assert len(received) == 2 and len(receipts) == 1 and query("SELECT result FROM gale_runs") == [("receipt",)]
    new("policy-change", "throttle")
    run("serial")
    due()
    run("serial", POLICY="changed")
    assert states() == ["diverged"] and len(lines("requests")) == 1
    new("schedule-error", "throttle")
    query("""CREATE TRIGGER no_retry BEFORE UPDATE ON gale_runs WHEN NEW.state='retrying'
        BEGIN SELECT RAISE(ABORT,'schedule failed'); END""")
    run("serial", error="schedule failed")
    assert states() == ["ready"] and query("SELECT attempts,retry_at FROM gale_events") == [(1, 0)]
    query("DROP TRIGGER no_retry")
    run("serial")
    assert states() == ["retrying"] and len(lines("requests")) == 2
    new("throttle", "throttle", "fast")
    with process("shutdown") as p:
        wait(p, "fast")
        deadline = time.monotonic() + 5
        while states() != ["retrying", "completed"]:
            assert time.monotonic() < deadline
            time.sleep(0.005)
    first = run("ops", "0")
    assert states() == ["retrying", "completed"] and int(first[0].split(":")[2]) > 1000 * time.time() + 50000
    run("drive", "4")
    assert first == run("ops", "0") and len(lines("requests")) == 1
    due()
    run("serial")
    assert len(lines("requests")) == 2
    run("cancel", "0")
    due()
    run("serial")
    assert len(lines("requests")) == 2 and states()[0] == "cancelled"
    new("interruption", "interrupted")
    with process("serial") as p:
        wait(p, "inflight")
    run("serial")
    due()
    run("serial")
    assert len(lines("requests")) == 3 and states() == ["completed"]
    new("invalid", "invalid")
    run("serial")
    assert states() == ["failed"] and not (case / "requests").exists()
    new("expired", "throttle")
    run("serial")
    query("UPDATE gale_events SET started=1")
    due()
    run("serial")
    assert len(lines("requests")) == 1 and states() == ["failed"]
    print("PASS: budgets, deadlines, retry classification, provider minimum, stable key, restart")
