import json
import os
from pathlib import Path
import subprocess
import socket
import resource
import signal
import tempfile
import time
import unittest
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
GLC = Path(os.getenv("GLC", ROOT / "target/release/glc")).resolve()


class Trace(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)

    def cli(self, *args, status=0):
        run = subprocess.run([GLC, "trace", *args], cwd=self.root, timeout=15, text=True, capture_output=True)
        self.assertEqual(run.returncode, status, run.stderr + run.stdout[:200])
        self.assertNotIn("secret-canary", run.stdout)
        return [json.loads(line) for line in run.stdout.splitlines()]

    def api(self, operation, **params):
        run = subprocess.run(
            [GLC, "api"],
            cwd=self.root,
            text=True,
            input=json.dumps({"apiVersion": 1, "id": "probe", "operation": operation, "params": params}),
            capture_output=True,
            timeout=10,
        )
        self.assertNotIn("secret-canary", run.stdout)
        return json.loads(run.stdout)

    def test_project_and_queries(self):
        (self.root / "gale.toml").write_text(
            '[package]\nname = "orders"\nversion = "0.1.0"\nkind = "bin"\nentry = "orders.gl"\n'
        )
        (self.root / "orders.gl").write_bytes((ROOT / "tests/trace/orders.gl").read_bytes())
        start, end = self.cli("run", "--project", ".", "--json", "--", "--port", "8080")
        self.assertEqual(end["result"]["exitCode"], 0)
        session = start["result"]["session"]
        methods = {v["operation"] for v in self.api("capabilities")["result"]["operations"]}
        self.assertTrue({"logs.follow", "traces.list", "traces.get", "metrics.query"} <= methods)
        (summary,) = self.api("traces.list", session=session, failed=True, service="inventory")["result"]["items"]
        trace = summary["trace"]
        graph = self.api("traces.get", session=session, trace=trace)["result"]
        self.assertEqual(graph, self.cli("show", session, trace)[0]["result"])
        self.assertEqual(
            self.api("logs.query", session=session, trace=trace)["result"],
            self.cli("logs", session, "--trace", trace)[0]["result"],
        )
        page = self.api("events.follow", session=session, limit=2)["result"]
        self.assertEqual(page["events"], graph["events"][:2])
        self.assertFalse(page["end"])
        cursor = page["cursor"]
        stream = self.cli("follow", session, "--limit", "2", "--cursor", cursor)
        self.assertEqual(stream[-1]["result"]["event"], "end")
        self.assertEqual([v["result"] for v in stream if "signal" in v["result"]], graph["events"][2:])
        other = self.cli("run", "--", "/usr/bin/false")[0]["result"]["session"]
        self.assertEqual(
            self.api("events.follow", session=other, cursor=cursor, limit=2)["error"]["code"], "stale_cursor"
        )
        self.assertEqual(
            self.api("logs.follow", session=session, cursor=cursor, limit=2)["error"]["code"], "stale_cursor"
        )
        self.assertEqual(self.api("events.follow", session=session, limit=201)["error"]["code"], "invalid_params")

    def check_viewer(self, saved, graph):
        with subprocess.Popen(
            [GLC, "trace", "open", saved, "--view"], cwd=self.root, text=True, stdout=subprocess.PIPE
        ) as proc:
            try:
                url, token = json.loads(proc.stdout.readline())["result"]["url"].split("#")
                self.assertTrue(url.startswith("http://127.0.0.1:"))
                auth = {"Authorization": "Bearer " + token}
                for headers in [
                    {},
                    {**auth, "Origin": "https://untrusted.invalid"},
                    {**auth, "Host": "untrusted.invalid"},
                ]:
                    with self.assertRaises(urllib.error.HTTPError) as caught:
                        urllib.request.urlopen(urllib.request.Request(url + "session", headers=headers), timeout=3)
                    self.assertEqual(caught.exception.code, 403)
                with urllib.request.urlopen(
                    urllib.request.Request(url + "session", headers=auth), timeout=3
                ) as response:
                    self.assertIn("frame-ancestors 'none'", response.headers["Content-Security-Policy"])
                    data = json.load(response)
                    self.assertEqual(data["events"], graph["events"])
                    self.assertEqual(data["source"], graph["source"])
                    self.assertEqual(data["summaries"], [graph["summary"]])
                    self.assertNotIn("secret-canary", json.dumps(data))
            finally:
                proc.terminate()
                proc.wait(timeout=5)

    def test_local_capture(self):
        subprocess.run([GLC, "build", ROOT / "tests/trace/orders.gl", "-o", self.root / "orders"], check=True)
        revision = "a" * 40
        start, end = self.cli(
            "run", "--source", "example/orders@" + revision, "--json", "--", "./orders", "secret-canary"
        )
        session = start["result"]["session"]
        self.assertEqual(end["result"]["exitCode"], 0)
        (summary,) = self.cli("list", session, "--failed")[0]["result"]
        self.assertEqual(summary["spans"], 4)
        self.assertFalse(summary["incomplete"])
        trace = summary["trace"]
        (log,) = self.cli("logs", session, trace)[0]["result"]["events"]
        (metric,) = self.cli("metrics", session, trace)[0]["result"]["events"]
        self.assertEqual(log["signal"]["code"], "inventory.missing")
        self.assertEqual(log["signal"]["causes"], ["io.read"])
        self.assertEqual(self.cli("show", session, trace)[0]["result"]["source"]["revision"], revision)
        (series,) = self.api("metrics.query", session=session, trace=trace)["result"]["series"]
        self.assertEqual((series["count"], series["sum"]), (1, "1"))
        self.assertEqual(self.cli("metrics", session, trace, "--until-ms", "0")[0]["result"]["series"], [])
        self.assertEqual(metric["signal"]["span"], log["signal"]["span"])
        self.assertEqual(log["signal"]["source"], "tests/trace/orders.gl")
        saved = self.root / "orders.galetrace"
        self.cli("export", session, "--out", saved)
        self.assertEqual(saved.stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.cli("open", saved), self.cli("status", session))
        self.assertEqual(self.cli("export", session, "--out", saved, status=1)[0]["error"]["code"], "already_exists")
        self.check_viewer(saved, self.cli("show", session, trace)[0]["result"])
        saved.chmod(0o644)
        self.assertEqual(self.cli("open", saved, status=1)[0]["error"]["code"], "unauthorized")

    @unittest.skipUnless(os.getenv("OTELCOL"), "set OTELCOL to a local OpenTelemetry Collector binary")
    def test_collector(self):
        subprocess.run([GLC, "build", ROOT / "tests/trace/orders.gl", "-o", self.root / "orders"], check=True)
        session = self.cli("run", "--", "./orders")[0]["result"]["session"]
        trace = self.cli("list", session)[0]["result"][0]["trace"]
        span = self.cli("logs", session, trace)[0]["result"]["events"][0]["signal"]["span"]
        output = self.root / "collector.log"
        with output.open("w") as stream:
            collector = subprocess.Popen(
                [os.environ["OTELCOL"], "--config", ROOT / "tests/trace/collector.yaml"], stdout=stream, stderr=stream
            )
            try:
                for _ in range(100):
                    if "Everything is ready" in output.read_text():
                        break
                    self.assertIsNone(collector.poll(), output.read_text())
                    time.sleep(0.05)
                else:
                    self.fail("collector startup timed out")
                sent = self.cli("export", session, "--otlp", "127.0.0.1:14318", "--policy", "labels-only")
                self.assertEqual(sent[0]["result"]["sent"], 6)
            finally:
                collector.terminate()
                collector.wait(timeout=10)
        text = output.read_text()
        self.assertGreaterEqual(text.count(trace), 6)
        self.assertGreaterEqual(text.count(span), 3)
        self.assertIn("inventory.missing", text)
        self.assertIn("Name: failures", text)

    def test_stop_crash_and_retention(self):
        for interrupt in [False, True]:
            with subprocess.Popen(
                [GLC, "trace", "run", "--", "/bin/sleep", "1"],
                cwd=self.root,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
            ) as recorder:
                try:
                    start = json.loads(recorder.stdout.readline())["result"]
                    session = start["session"]
                    self.assertEqual(self.cli("status", session)[0]["result"]["state"], "recording")
                    self.assertEqual(self.cli("prune", "--keep", "0", "--days", "0")[0]["result"]["sessions"], [])
                    if interrupt:
                        recorder.terminate()
                    else:
                        self.cli("stop", session)
                    recorder.wait(timeout=5)
                    os.kill(start["pid"], 0)
                    state = "interrupted" if interrupt else "stopped"
                    self.assertEqual(self.cli("status", session)[0]["result"]["state"], state)
                    self.assertEqual(self.cli("follow", session)[-1]["result"]["event"], "end")
                    prune = ["prune", "--keep", "0", "--days", "7"]
                    self.assertEqual(self.cli(*prune)[0]["result"], {"applied": False, "sessions": [session]})
                    self.assertEqual(self.cli(*prune, "--apply")[0]["result"], {"applied": True, "sessions": [session]})
                    self.assertEqual(self.cli("status", session, status=1)[0]["error"]["code"], "not_found")
                finally:
                    if recorder.poll() is None:
                        recorder.terminate()

    def test_context_and_sampling(self):
        subprocess.run([GLC, "build", ROOT / "tests/trace/scopes.gl", "-o", self.root / "scopes"], check=True)
        subprocess.run([self.root / "scopes"], check=True, timeout=10)
        start, end = self.cli("run", "--", "./scopes")
        self.assertEqual(end["result"]["exitCode"], 0)
        session = start["result"]["session"]
        traces = self.cli("list", session)[0]["result"]
        self.assertEqual(len(traces), 4)
        (partial,) = [t for t in traces if t["incomplete"]]
        self.assertEqual(partial["missingParents"], ["b" * 16])
        data = self.cli("status", session)[0]["result"]
        signals = [e["signal"] for e in data["events"]]
        self.assertNotIn("quiet", {s["service"] for s in signals})
        self.assertTrue(any(s["role"] == "consumer" and s["link"].startswith("00-") for s in signals))
        for name in ["alpha", "beta"]:
            (scope,) = [s for s in signals if s["name"] == name]
            (log,) = [s for s in signals if s["request"] == name]
            self.assertEqual(log["span"], scope["span"])
            self.assertEqual(log["trace"], scope["trace"])
        with socket.socket() as slow:
            slow.bind(("127.0.0.1", 0))
            slow.listen()
            address = "127.0.0.1:" + str(slow.getsockname()[1])
            before = time.monotonic()
            error = self.cli("export", session, "--otlp", address, "--policy", "labels-only", status=1)[0]["error"]
            self.assertEqual(error["code"], "capture_failed")
            self.assertLess(time.monotonic() - before, 6)
        self.assertEqual(
            self.cli("export", session, "--otlp", "192.0.2.1:4318", "--policy", "labels-only", status=1)[0]["error"][
                "code"
            ],
            "unauthorized",
        )

    def test_disk_limit(self):
        def restrict():
            signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
            resource.setrlimit(resource.RLIMIT_FSIZE, (0, 0))

        proc = subprocess.run(
            [GLC, "trace", "run", "--", "/usr/bin/true"],
            cwd=self.root,
            timeout=5,
            preexec_fn=restrict,
            capture_output=True,
        )
        self.assertEqual(json.loads(proc.stdout)["error"]["code"], "capture_failed")
        self.assertEqual(list((self.root / ".gale/traces").iterdir()), [])

    def test_dev_viewer(self):
        (self.root / "gale.toml").write_text('[package]\nname="demo"\nversion="1.0.0"\nentry="main.gl"\n')
        (self.root / "main.gl").write_text(
            'import { begin, finish } from "std/telemetry"\nexport function main(): void { assert(finish(begin("dev", "ping", null), null)) }\n'
        )
        run = subprocess.run([GLC, "dev", "--traces"], cwd=self.root, timeout=20, capture_output=True, check=True)
        self.assertIn(b"Local traces: http://127.0.0.1:", run.stderr)
        (capture,) = (self.root / ".gale/traces").iterdir()
        self.assertEqual(json.loads(capture.read_bytes())["events"][0]["signal"]["name"], "ping")

    def test_permissions(self):
        for op in self.api("capabilities")["result"]["operations"]:
            self.assertIn("oneOf", op["response"])
            if op["risk"] != "read":
                reply = self.api(op["operation"], allowExecution=True, executable="/bin/echo")
                self.assertEqual(reply["error"]["code"], "unauthorized")
        self.assertFalse((self.root / ".gale").exists())

    def test_exit_and_isolation(self):
        sub = self.root / "child"
        sub.mkdir()
        start, end = self.cli("run", "--cwd", sub, "--policy", "labels-only", "--", "/usr/bin/false")
        self.assertFalse((sub / ".gale").exists())
        self.assertEqual(end["result"]["exitCode"], 1)
        self.assertEqual(self.cli("list", start["result"]["session"])[0]["result"], [])
        self.assertEqual(self.cli("status", "../outside", status=1)[0]["error"]["code"], "invalid_params")


if __name__ == "__main__":
    unittest.main()
