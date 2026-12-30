"""From the repo root: python3 tests/rpc.py target/debug/galec. No installs."""

import argparse
import concurrent.futures
import contextlib
import http.client
import json
import os
import pathlib
import platform
import shutil
import socket
import statistics
import subprocess
import tempfile
import time


@contextlib.contextmanager
def server(executable):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    addr = f"127.0.0.1:{port}"
    env = dict(os.environ, NOTES_ADDRESS=addr, JOBS_ADDRESS=addr, NOTES_TOKEN="a", ALICE_TOKEN="a", BOB_TOKEN="b")
    proc = subprocess.Popen([executable], env=env)

    def request(method, path, body=None, token="a", status=200, stream=False, **extra):
        conn = http.client.HTTPConnection(addr, timeout=6)
        try:
            headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json", **extra}
            conn.request(method, path, None if body is None else json.dumps(body), headers)
            reply = conn.getresponse()
            assert reply.status == status, (path, reply.status, reply.read(256))
            if stream:
                assert reply.getheader("Content-Type") == "text/event-stream"
                event = reply.readline().strip()
                assert event.startswith(b"id: ")
                data = json.loads(reply.readline().removeprefix(b"data: "))
                assert int(event[4:]) == data["revision"]
                return data
            if reply.getheader("Content-Type") == "application/json":
                return json.loads(reply.read())
            return reply.read()
        finally:
            conn.close()

    try:
        for _ in range(100):
            assert proc.poll() is None
            try:
                with socket.create_connection(("127.0.0.1", port), 1):
                    break
            except ConnectionRefusedError:
                time.sleep(0.02)
        else:
            raise TimeoutError(f"server not listening on {addr}")
        yield request
    finally:
        proc.terminate()
        proc.wait(5)


def crud(app):
    doc = json.loads(subprocess.check_output([app, "openapi"]))
    assert set(doc["paths"]["/v1/notes/{id}"]) == {"post", "put", "get", "delete"}
    with server(app) as req:
        url = "/v1/notes/1"
        req("GET", url, token="", status=401)
        req("GET", url, Origin="http://bad.example", status=403)
        req("POST", url, {"text": "x", "id": 2}, status=400)
        req("POST", url, {"text": "x", "unexpected": 2}, status=400)
        req("POST", url, {"text": "x"}, status=201)
        assert req("POST", url, {"text": "x"}, status=409)["code"] == "EXISTS"
        assert req("POST", "/rpc/notes.read", {"id": 1}) == {"id": 1, "text": "x"}
        req("PUT", url, {"text": "abc"})
        assert req("GET", url)["text"] == "abc"
        req("DELETE", url)
        req("GET", url, status=404)
        with concurrent.futures.ThreadPoolExecutor(6) as pool:
            rows = pool.map(lambda n: req("POST", f"/v1/notes/{n}", {"text": str(n)}, status=201), range(40))
            assert all(row == {"id": n, "text": str(n)} for n, row in enumerate(rows))


def jobs(app):
    with server(app) as req:
        assert req("GET", "/") == b"<h1>Reports</h1>"
        assert req("GET", "/report/2") == req("GET", "/")
        for title in ["first", "second"]:
            req("POST", "/rpc/jobs.start", {"title": title})
        watch = "/rpc/jobs.watch"
        assert not req("POST", watch, {}, token="b", stream=True)["jobs"]
        state = req("POST", watch, {}, stream=True)
        assert len(state["jobs"]) == 2
        deadline = time.monotonic() + 10
        while any(j["phase"] == "preparing" for j in state["jobs"]):
            assert time.monotonic() < deadline, state
            state = req("POST", watch, {}, stream=True, **{"Last-Event-ID": str(state["revision"])})
        decision = {"id": 1, "revision": 2, "choice": "trust"}
        req("POST", "/rpc/jobs.decide", decision, token="b", status=409)
        req("POST", "/rpc/jobs.decide", decision)
        req("POST", "/rpc/jobs.decide", decision, status=409)
        req("POST", "/rpc/jobs.stop", {"id": 2})
        assert req("POST", watch, {}, stream=True)["jobs"][1]["phase"] == "cancelled"


def benchmark(app):
    with server(app) as req:
        note = {"id": 1, "text": "x" * 128}
        req("POST", "/v1/notes/1", {"text": note["text"]}, status=201)
        for method, path, body in [("POST", "/rpc/notes.read", {"id": 1}), ("GET", "/v1/notes/1", None)]:
            for _ in range(100):
                assert req(method, path, body) == note
            samples = []
            start = time.perf_counter_ns()
            for _ in range(1000):
                before = time.perf_counter_ns()
                assert req(method, path, body) == note
                samples.append(time.perf_counter_ns() - before)
            rate = len(samples) * 1e9 / (time.perf_counter_ns() - start)
            p50 = statistics.median(samples) / 1000
            p95 = statistics.quantiles(samples, n=100, method="inclusive")[94] / 1000
            print(f"{method} {path}: {rate:.0f} req/s, p50 {p50:.1f} us, p95 {p95:.1f} us")


def fixture(compiler, flags, source, root):
    exe = root / "fixture"
    subprocess.run([compiler, "build", source, *flags, "-o", exe], check=True)
    env = dict(os.environ, no_proxy="127.0.0.1,localhost", GALE_LEAKCHECK="1")
    result = subprocess.run([exe], env=env, capture_output=True, text=True, timeout=30)
    assert result.returncode == 0, (source, result.stderr)
    expected = [s.removeprefix("// out: ") for s in source.read_text().splitlines() if s.startswith("// out: ")]
    assert result.stdout.splitlines() == expected, (source, result.stdout)
    assert result.stderr.splitlines() == ["live allocations: 0"], (source, result.stderr)
    print(source.name, "ok")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=pathlib.Path)
    parser.add_argument("--backend", choices=["native", "llvm"])
    parser.add_argument("--benchmark", action="store_true", help="build optimized programs and time notes reads")
    args = parser.parse_args()
    if not __debug__:
        parser.error("tests require Python assertions (disable -O)")
    compiler = args.compiler.resolve()
    flags = ["--backend", args.backend] if args.backend else []
    if args.benchmark:
        flags.append("--release")
    print(platform.platform(), platform.python_version(), args.backend or "default backend", flush=True)
    reject = subprocess.run(
        [compiler, "check", "tests/check/reject/rpc_output.gl", *flags], capture_output=True, text=True
    )
    assert reject.returncode == 1 and "expected `string`, found `int`" in reject.stderr, reject.stderr
    with tempfile.TemporaryDirectory() as tmp:
        tests = pathlib.Path("tests/run")
        for pattern in ["derive*.gl", "net_sockets.gl", "server*.gl", "assets.gl", "rpc*.gl"]:
            for source in sorted(tests.glob(pattern)):
                fixture(compiler, flags, source, pathlib.Path(tmp))
    for name, test in [("crud", crud), ("job_app", jobs)]:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            for path in (pathlib.Path("docs/examples") / name).glob("*.gl"):
                if path.name not in ["bindings.gl", "site.gl"]:
                    shutil.copy(path, root)
            source = root / "main.gl"
            if name == "job_app":
                for suite in ["test.gl", "rpc_test.gl"]:
                    fixture(compiler, flags, root / suite, root)
                public = root / "dist"
                public.mkdir()
                (public / "index.html").write_text("<h1>Reports</h1>")
                glc = compiler.with_name("glc")
                subprocess.run([glc, "embed", public, root / "site.gl"], check=True)
                source = root / "web.gl"
            app = root / "app"
            subprocess.run([compiler, "build", source, *flags, "-o", app], check=True)
            test(app)
            print(name, "ok")
            if args.benchmark and name == "crud":
                benchmark(app)


if __name__ == "__main__":
    main()
