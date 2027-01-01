import json
import os
import runpy
import shutil
import subprocess
import tempfile
import unittest
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ASSEMBLE = runpy.run_path(str(ROOT / "docs/assemble-reference.py"))
BUILD = runpy.run_path(str(ROOT / "docs/build-reference.py"))
GLC = Path(os.getenv("GLC", ROOT / "target/release/glc")).resolve()


class Reference(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.snapshot = BUILD["query"](GLC, "docs.snapshot")

    def test_contracts(self):
        for request, expected in json.loads((ROOT / "docs/reference/contracts.json").read_text()):
            with self.subTest(id=request["id"]):
                run = subprocess.run(
                    [GLC, "api"], input=json.dumps(request), text=True, capture_output=True, timeout=15
                )
                self.assertEqual(run.stderr, "")
                reply = json.loads(run.stdout)
                for key in ("id", "apiVersion"):
                    self.assertEqual(reply[key], request[key])
                self.assertEqual(reply["snapshotId"], self.snapshot["snapshotId"])
                self.assertNotEqual("error" in reply, "result" in reply)
                if run.returncode:
                    self.assertEqual(reply["error"]["code"], expected)
                else:
                    self.assertEqual(reply["result"]["items"][0]["id"], expected)

    def test_offline_lookup(self):
        with tempfile.TemporaryDirectory() as tmp:

            def cli(*args, status=0):
                result = subprocess.run(
                    [GLC, *args, "--format", "json"], cwd=tmp, capture_output=True, text=True, timeout=10
                )
                self.assertEqual(result.returncode, status, result.stderr)
                return json.loads(result.stdout)

            exact = cli("doc", "std/io.readFile")
            self.assertEqual(exact["snapshotId"], self.snapshot["snapshotId"])
            symbol = exact["result"]["items"][0]
            self.assertEqual(symbol["examples"][0]["id"], "files")
            self.assertIn(symbol, cli("doc", "--search", "read a file")["result"]["items"])
            self.assertIn(symbol, cli("doc", "--search", "readFle")["result"]["items"])
            miss = cli("doc", "std/io.readFle", status=1)["error"]
            self.assertIn(symbol["id"], miss["details"]["candidates"])
            self.assertEqual(cli("doc", "std/missing", status=1)["error"]["code"], "not_found")
            self.assertEqual(cli("doc", "std/io", "--version", "0.0.0", status=1)["error"]["code"], "version_mismatch")
            Path(tmp, "bad.gl").write_text(
                'import { readFile } from "std/io"\nexport function main(): void { readFile(1) }\n'
            )
            errors = cli("check", "bad.gl", status=1)["result"]["diagnostics"]
            self.assertEqual(errors[0]["source"]["path"], "bad.gl")
            explanation = cli("doc", "--explain", errors[0]["code"])["result"]
            self.assertEqual(explanation["category"], "compiler")
            self.assertEqual(cli("doc", "--explain", "schema.missing")["result"]["category"], "validation")
            self.assertEqual(cli("doc", "--explain", "private.unknown", status=1)["error"]["code"], "not_found")
            Path(tmp, "dupe.gl").write_text("type X = { a: int, a: int }\n")
            dupe = cli("check", "dupe.gl", status=1)["result"]["diagnostics"][0]
            self.assertLess(dupe["related"][0]["start"], dupe["source"]["start"])
            Path(tmp, "equal.gl").write_text("export function main(): void { assert(1 === 1) }\n")
            equal = cli("check", "equal.gl", status=1)["result"]["diagnostics"][0]
            self.assertEqual(equal["edits"][0]["text"], "==")
            self.assertGreater(errors[0]["source"]["end"], errors[0]["source"]["start"])

    def test_embedded_tools(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "main.gl").write_text("not a valid program")
            run = subprocess.run(
                [GLC, "doc", "--test", "--format", "json"],
                cwd=tmp,
                text=True,
                capture_output=True,
                timeout=60,
                check=True,
            )
            self.assertEqual(
                set(json.loads(run.stdout)["result"]["passed"]), set(BUILD["examples"](self.snapshot["modules"]))
            )
            self.assertFalse(Path(tmp, "greeting.txt").exists())
            with subprocess.Popen(
                [GLC, "doc", "--serve", "--format", "json"], cwd=tmp, text=True, stdout=subprocess.PIPE
            ) as proc:
                try:
                    url, token = json.loads(proc.stdout.readline())["result"]["url"].split("#")
                    self.assertTrue(url.startswith("http://127.0.0.1:"))
                    request = urllib.request.Request(url + "api.json", headers={"Authorization": "Bearer " + token})
                    with urllib.request.urlopen(request, timeout=3) as response:
                        self.assertEqual(json.load(response), self.snapshot)
                finally:
                    proc.terminate()
                    proc.wait(timeout=5)

    def test_documentation_coverage(self):
        snapshot = BUILD["query"](GLC, "docs.snapshot")
        for module in snapshot["modules"]:
            for symbol in module["symbols"]:
                self.assertTrue(symbol["doc"].strip(), symbol["id"])
                self.assertNotIn("//", symbol["signature"], symbol["id"])
        snapshot["modules"][0]["symbols"][0]["doc"] = None
        with self.assertRaisesRegex(ValueError, "undocumented"):
            BUILD["validate"](snapshot)

    def test_release_handbook_uses_only_pinned_tables(self):
        build = runpy.run_path(str(ROOT / "docs/build-handbook.py"))["build"]
        with tempfile.TemporaryDirectory() as tmp:
            docs = Path(tmp)
            lessons = docs / "handbook.md"
            shutil.copy(ROOT / "docs/handbook.md", lessons)
            with self.assertRaises(FileNotFoundError):
                build(False, source_path=lessons)
            (docs / "reference").mkdir()
            shutil.copy(ROOT / "docs/std.md", docs / "std.md")
            tables = json.loads((ROOT / "docs/reference/handbook.json").read_text())
            tables["names"] = ["Pinned release only."]
            (docs / "reference/handbook.json").write_text(json.dumps(tables))
            self.assertIn("Pinned release only.", build(False, source_path=lessons))
            self.assertNotIn("Pinned release only.", build(False))

    def test_release_separation(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            revision = "a" * 40
            development = root / "dev"
            BUILD["render"]({**self.snapshot, "revision": revision}, development)
            site = root / "site"
            (site / "docs/v0.1.5").mkdir(parents=True)
            shutil.copy(ROOT / "website/index.html", site / "index.html")
            page = site / "docs/index.html"
            build = runpy.run_path(str(ROOT / "docs/build-handbook.py"))["build"]
            page.write_text(build(False, repo="https://github.com/i10e-co/gale", release_tag="v0.1.5"))
            (site / "docs/v0.1.5/index.html").write_text(
                '<main id="reader"><article id="start">/releases/download/v0.1.5/install.sh</article></main>'
            )
            (site / "install.sh").write_text("/releases/download/v0.1.5")
            with self.assertRaisesRegex(ValueError, "revision"):
                ASSEMBLE["assemble"](site, development, "b" * 40, "v0.1.5")
            self.assertFalse((site / "docs/next").exists())
            ASSEMBLE["assemble"](site, development, revision, "v0.1.5")
            self.assertTrue((site / "docs/next/std/telemetry/index.html").is_file())
            self.assertIn("predates", (site / "docs/v0.1.5/index.html").read_text())
            self.assertFalse((site / "docs/std").exists())
            self.assertFalse((site / "docs/v0.1.5/api.json").exists())
            self.assertIn("./docs/next/std/", (site / "index.html").read_text())
            self.assertIn('href="./docs/"', (site / "index.html").read_text())
            self.assertFalse((site / "handbook").exists())
            self.assertIn('id="built-in-data-types"', page.read_text())
            self.assertIn('href="v0.1.5/"', page.read_text())
            self.assertNotIn("predates", page.read_text())
            self.assertIn("docs only", (site / "docs/versions/index.html").read_text())
            verify = runpy.run_path(str(ROOT / "docs/verify-site.py"))["verify"]
            digest = ASSEMBLE["digest"](site / "site-manifest.json")
            verify(site, revision, digest)
            self.assertIn(f"/blob/{revision}/docs/rpcDocs.md", (site / "docs/next/codecs.md").read_text())
            # Simulate two independent consumers, then roll back from the retained
            # bytes rather than rerendering either host's current checkout.
            for host in ("public", "mirror"):
                copy = shutil.copytree(site, root / host)
                verify(copy, revision, digest)
                (copy / "index.html").write_text("replacement")
                with self.assertRaisesRegex(ValueError, "digest"):
                    verify(copy, revision, digest)
                restored = shutil.copytree(site, root / (host + "-rollback"))
                verify(restored, revision, digest)
            with self.assertRaisesRegex(ValueError, "digest"):
                verify(site, revision, "0" * 64)
            (site / "docs/next/api.md").write_text("stale")
            with self.assertRaisesRegex(ValueError, "digest"):
                verify(site, revision, digest)
            (development / "api.md").write_text("stale")
            with self.assertRaisesRegex(ValueError, "digest"):
                ASSEMBLE["verify_bundle"](development, revision)

    def test_exports(self):
        for module in self.snapshot["modules"]:
            if module["path"] == "std/package":
                continue
            source = (ROOT / (module["path"] + ".gl")).read_text()
            for s in module["symbols"]:
                span = s["source"]
                if s["kind"] == "builtin":
                    self.assertIsNone(span)
                    continue
                declaration = source.encode()[span["start"] : span["end"]].decode()
                self.assertIn(s["name"], declaration, s["id"])

    def test_deterministic_bundle_and_drift(self):
        other = BUILD["query"](GLC, "docs.snapshot")
        self.assertEqual(self.snapshot, other)
        with tempfile.TemporaryDirectory() as tmp:
            a, b = Path(tmp) / "a", Path(tmp) / "b"
            BUILD["render"](self.snapshot, a)
            BUILD["render"](other, b)
            self.assertEqual((a / "bundle.json").read_bytes(), (b / "bundle.json").read_bytes())
            page = a / "std/io/index.html"
            page.write_text(page.read_text().replace('id="readFile"', 'id="stale"'))
            with self.assertRaisesRegex(ValueError, "wrong declarations"):
                BUILD["verify"](self.snapshot, a)
            other["modules"].pop()
            with self.assertRaisesRegex(ValueError, "orphan"):
                BUILD["validate"](other)


if __name__ == "__main__":
    unittest.main()
