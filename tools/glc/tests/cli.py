"""Extra installed-CLI contracts. Run in tools/glc with `glc run integration`."""

from pathlib import Path
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest


class Workflow(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="glc workflow ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.glc = Path(os.environ["GLC"]).resolve()
        self.alias = self.root / "renamed glc"
        self.alias.symlink_to(self.glc)

    def cli(self, *args, cwd=None, code=0, stdin="", **env):
        result = subprocess.run(
            [self.alias, *args],
            cwd=cwd or self.root,
            timeout=30,
            env={**os.environ, "HOME": str(self.root), **env},
            input=stdin,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, code, f"{args}: {result.stdout}{result.stderr}")
        return result

    def test_copied_tool_handles_projects_and_single_files_without_a_sibling(self):
        import shutil

        self.cli("init", "app")
        exe = self.root / "separate"
        shutil.copy2(self.glc, exe)
        self.alias = exe
        app = self.root / "app"
        self.assertEqual(self.cli("check", cwd=app).stdout, "Checked app 0.1.0\n")
        self.cli("build", cwd=app)
        self.assertEqual(self.cli("run", "--", "arg.gl", cwd=app).stdout, "Hello, arg.gl!\n")
        source = "app/src/main.gl"
        for command in ("check", "lex", "parse"):
            self.assertTrue(self.cli(command, source).stdout)
        self.cli("build", "-o", "demo", source)
        self.assertTrue((self.root / "demo").is_file())
        self.assertEqual(self.cli("run", source, "--", "--release").stdout, "Hello, --release!\n")

    def test_init_rejects_symlinks_without_partial_sources(self):
        outside = self.root / "other"
        outside.mkdir()
        for i, path in enumerate(["src", "tests", "src/main.gl", "gale.toml", ".gitignore"]):
            dest = self.root / f"case{i}"
            target = dest / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.symlink_to(outside if path in ("src", "tests") else outside / "missing")
            before = set(dest.rglob("*"))
            self.assertIn("refusing to overwrite", self.cli("init", dest, code=1).stderr)
            self.assertEqual(set(dest.rglob("*")), before)
            self.assertEqual(list(outside.iterdir()), [])

    def test_task_inherits_streams_sets_glc_and_never_parses_shell_syntax(self):
        self.cli("init", "app")
        app = self.root / "app"
        manifest = app / "gale.toml"
        command = ["python3", str(Path(__file__).resolve()), "child", "fixed arg"]
        with manifest.open("a") as f:
            f.write("[tasks]\nreport = " + json.dumps(command) + "\n")
            f.write("[dependencies]\nmissing = { path = './missing' }\n")
        self.assertIn("missing", self.cli("check", cwd=app, code=1).stderr)
        words = ["", "$HOME; *", "--release", "two words", "a\nb"]
        result = self.cli(
            "run", "report", *words, cwd=app / "src", code=19, stdin="from stdin\n", GLC="wrong", MARKER="kept"
        )
        self.assertEqual(
            json.loads(result.stdout), [str(app), str(self.glc), "kept", "from stdin", ["fixed arg", *words]]
        )
        self.assertIn("from stderr", result.stderr)

    def test_run_forwards_application_arguments_after_separator(self):
        self.cli("init", "words")
        app = self.root / "words"
        manifest = ["--manifest-path", "words/gale.toml"]
        self.assertEqual(self.cli("run", *manifest, "--", "notes.txt").stdout, "Hello, notes.txt!\n")
        self.assertEqual(self.cli("run", "--", "--help", "--release", cwd=app).stdout, "Hello, --help --release!\n")
        self.assertFalse((app / ".gale/release/words").exists())
        self.assertEqual(
            self.cli("run", "--release", "--", "notes file", "--backend", "app", "--", cwd=app).stdout,
            "Hello, notes file --backend app --!\n",
        )
        self.assertTrue((app / ".gale/release/words").is_file())
        self.assertEqual(self.cli("run", "--", "--release", cwd=app).stdout, "Hello, --release!\n")
        self.assertIn("needs a value", self.cli("run", "--backend", cwd=app, code=1).stderr)
        self.assertIn("unexpected argument", self.cli("build", "notes.txt", cwd=app, code=1).stderr)

    def test_package_constants_follow_each_source_manifest(self):
        self.cli("init", "words")
        app = self.root / "words"
        with (app / "gale.toml").open("a") as f:
            f.write('[dependencies]\ntally = { path = "../tally" }\n')
        lib = self.root / "tally"
        (lib / "src").mkdir(parents=True)
        manifest = lib / "gale.toml"
        manifest.write_text('[package]\nname = "tally"\nversion = "1.2.3"\nkind = "lib"\n')
        (lib / "src/lib.gl").write_text("""import { packageName, packageVersion } from "std/package"

export function libraryInfo(): string {
  return `${packageName} ${packageVersion}`
}
""")
        (app / "src/main.gl").write_text("""import { print } from "std/io"
import { packageName, packageVersion } from "std/package"
import { libraryInfo } from "pkg/tally"

export function main(): void {
  print(`${packageName} ${packageVersion}`)
  print(libraryInfo())
}
""")
        (app / "tests/package.gl").write_text("""import { packageName, packageVersion } from "std/package"
import { libraryInfo } from "pkg/tally"

export function main(): void {
  assert(packageName == "words")
  assert(packageVersion == "0.1.0")
  assert(libraryInfo() == "tally 1.2.3")
}
""")
        self.assertIn("PASS tests/package.gl", self.cli("test", cwd=app).stdout)
        binary = app / ".gale/release/words"
        self.cli("build", "--release", cwd=app)
        self.assertEqual(subprocess.check_output([binary], cwd=app, text=True), "words 0.1.0\ntally 1.2.3\n")

        manifest.write_text(manifest.read_text().replace("1.2.3", "1.2.4-rc.1+build.7"))
        self.cli("build", "--release", cwd=app)
        moved = binary.rename(self.root / "standalone")
        manifest.unlink()
        (app / "gale.toml").unlink()
        self.assertEqual(
            subprocess.check_output([moved], cwd=self.root, text=True), "words 0.1.0\ntally 1.2.4-rc.1+build.7\n"
        )

    def test_run_distinguishes_tasks_from_application_arguments(self):
        self.cli("init", "app")
        app = self.root / "app"
        with (app / "gale.toml").open("a") as f:
            f.write('[tasks]\ndev = ["/bin/echo", "task"]\n')
        self.assertEqual(self.cli("run", cwd=app).stdout, "Hello, Gale!\n")
        self.assertEqual(self.cli("run", "--", "dev", cwd=app).stdout, "Hello, dev!\n")
        flags = ["--release", "--manifest-path", "other", "--"]
        result = self.cli("run", "--manifest-path", "app/gale.toml", "dev", *flags)
        self.assertEqual(result.stdout, "task " + " ".join(flags) + "\n")
        self.assertIn("unknown task", self.cli("run", "missing", cwd=app, code=1).stderr)
        self.assertIn("unknown command", self.cli("task", "dev", cwd=app, code=1).stderr)
        self.assertIn("--release", self.cli("run", "--release", "dev", cwd=app, code=1).stderr)

    def test_task_command_string_with_sibling_library(self):
        self.cli("init", "words")
        self.cli("init", "tally", "--lib")
        app = self.root / "words"
        entry = app / "src/main.gl"
        entry.write_text(entry.read_text().replace('"./lib"', '"pkg/tally"'))
        with (app / "gale.toml").open("a") as f:
            f.write("""
[dependencies]
tally = { path = "../tally", version = "^0.1" }
[tasks]
sample = "glc run -- notes.txt"
literal = "/bin/echo $HOME; *"
""")
        self.cli("check", cwd=app)
        # Invoke the renamed tool, with no glc on PATH. The task must use this executable.
        result = self.cli("run", "sample", cwd=app / "src", PATH="/usr/bin:/bin")
        self.assertEqual(result.stdout, "Hello, notes.txt!\n")
        self.assertEqual(self.cli("run", "literal", "extra", "--flag", cwd=app).stdout, "$HOME; * extra --flag\n")

    def test_run_preserves_caller_and_inherits_stdin_env_and_status(self):
        self.cli("init", "app")
        app = self.root / "app"
        (app / "src/main.gl").write_text("""import { cwd } from "std/fs"
import { print, eprint, readLine } from "std/io"
import { args, env, exit } from "std/process"
export function main(): void {
  print(cwd())
  print(args().join("|"))
  print(readLine() ?? "no stdin")
  eprint(env("GLC") ?? "unset")
  exit(27)
}""")
        result = self.cli(
            "run",
            "--manifest-path",
            "app/gale.toml",
            "--",
            "--help",
            "",
            "$HOME; *",
            stdin="text\n",
            GLC="untouched",
            code=27,
        )
        self.assertEqual(result.stdout, f"{self.root}\n--help||$HOME; *\ntext\n")
        self.assertIn("untouched", result.stderr)
        (app / ".gale/release").symlink_to(self.root)
        self.assertIn("symlink", self.cli("build", "--release", cwd=app, code=1).stderr)

    def test_entry_and_test_checks_do_not_mistake_methods_or_literals_for_main(self):
        self.cli("init", "app")
        app = self.root / "app"
        test = app / "tests/greet.gl"
        test.write_text("""// function main(): void {}
const example = `function main(): void {}`
type Item = { n: int }
impl Item { function main(self): int { return self.n } }
""")
        self.assertIn("must define main", self.cli("check", cwd=app, code=1).stderr)
        test.write_text("export function /* entry */ main(): void {}")
        (app / "tests/directory.gl").mkdir()
        self.assertIn("Checked app", self.cli("check", cwd=app).stdout)
        (app / "src/main.gl").write_text('const fake = "function main"')
        self.assertIn("must define main", self.cli("test", cwd=app, code=1).stderr)

    def test_relative_output_and_install_are_isolated_and_never_clobber(self):
        self.cli("init", "app")
        manifest = ["--manifest-path", "app/gale.toml"]
        output = self.root / "out folder" / "a.out"
        self.cli("build", *manifest, "-o", "out folder/a.out")
        before = output.read_bytes()
        # An empty PATH doesn't prevent a release kit from linking. Force a
        # real linker error after code generation in both kinds of install.
        entry = self.root / "app/src/main.gl"
        source = entry.read_text()
        entry.write_text(
            'extern "C" { function absent_gale_test_symbol(): void }\n'
            "export function main(): void { unsafe { absent_gale_test_symbol() } }\n"
        )
        result = self.cli("build", *manifest, "-o", "out folder/a.out", code=1)
        self.assertIn("absent_gale_test_symbol", result.stderr)
        entry.write_text(source)
        self.assertEqual(output.read_bytes(), before)
        self.assertEqual(list(output.parent.iterdir()), [output])
        self.cli("install", *manifest, "--prefix", "my prefix")
        destination = self.root / "my prefix/bin/app"
        self.assertEqual(subprocess.check_output([destination, "Ada"], text=True), "Hello, Ada!\n")
        self.assertIn("refusing to overwrite", self.cli("install", *manifest, "--prefix", "my prefix", code=1).stderr)
        self.cli("install", *manifest)
        self.assertTrue((self.root / ".local/bin/app").is_file())

    def test_fmt_check_scopes_and_idempotence(self):
        self.cli("init", "app")
        app = self.root / "app"
        lib = app / "src/lib.gl"
        raw = "export  function greet (name:string):string{\nreturn `  ${name}  \n  // literal }  `\n}"
        lib.write_text(raw)
        lib.chmod(0o640)
        nested = app / "src/nested/sub.gl"
        nested.parent.mkdir()
        nested.write_text("const x=1")
        ignored = [app / "src/other-package/ignored.gl", app / ".gale/cache.gl", self.root / "outside.gl"]
        for path in ignored:
            path.parent.mkdir(exist_ok=True)
            path.write_text("const untouched=0")
        (ignored[0].parent / "gale.toml").write_text("[package]")
        (app / "src/loop").symlink_to(app / "src")
        (app / "src/link.gl").symlink_to(ignored[-1])
        (app / "src/external").symlink_to(self.root)
        dirty = self.cli("fmt", "--check", cwd=nested.parent, code=1)
        self.assertEqual(dirty.stdout.splitlines(), [f"Would format {lib}", f"Would format {nested}"])
        self.assertEqual(lib.read_text(), raw)
        self.assertEqual(nested.read_text(), "const x=1")
        self.cli("fmt", "--manifest-path", "app/gale.toml", "src/lib.gl", "./src/lib.gl")
        self.assertEqual(lib.stat().st_mode & 0o777, 0o640)
        self.assertEqual(
            lib.read_text(),
            "export function greet(name: string): string {\n  return `  ${name}  \n  // literal }  `\n}\n",
        )
        self.assertEqual(nested.read_text(), "const x=1")
        self.cli("fmt", cwd=app)
        self.assertEqual(nested.read_text(), "const x = 1\n")
        before = lib.stat().st_ino, nested.stat().st_ino
        self.cli("fmt", "--check", cwd=app)
        self.cli("fmt", cwd=app)
        self.assertEqual((lib.stat().st_ino, nested.stat().st_ino), before)
        self.assertEqual(self.cli("run", "--", "Ada", cwd=app).stdout, "  Ada  \n  // literal }  \n")
        for path in ("src/link.gl", "src/external/outside.gl"):
            self.assertIn("symlink", self.cli("fmt", path, cwd=app, code=1).stderr)
        for path in ignored:
            self.assertEqual(path.read_text(), "const untouched=0")

    def test_fmt_preflights_all_standalone_files(self):
        first = self.root / "a file.gl"
        second = self.root / "z.gl"
        first.write_text("const x=1")
        for bad in (b"/* unfinished", b"`oops", b"{]", b"\xff", b"\0"):
            second.write_bytes(bad)
            self.cli("fmt", first, second, code=1)
            self.assertEqual(first.read_text(), "const x=1")
            self.assertEqual(second.read_bytes(), bad)
        self.cli("fmt", first, "gale.toml", code=1)
        second.write_text("const y=2")
        self.cli("fmt", first, "--", second)
        self.cli("fmt", "--check", first, second)
        self.assertEqual(second.read_text(), "const y = 2\n")

    def test_doc_links_exports_escapes_source_and_protects_edits(self):
        self.cli("init", "app", "--lib")
        app = self.root / "app"
        source = app / "src/a #&.gl"
        source.write_text("""// Read <script> & "text".
export function read<T>(x: T): T { return x }
function privateHelper(): void {}
const fake = `export function notPublic(): void {}`
""")
        (app / "src/loop").symlink_to(app)
        self.cli("doc", "--manifest-path", "app/gale.toml")
        output = app / ".gale/doc/index.html"
        page = output.read_text()
        self.assertIn("app 0.1.0", page)
        self.assertIn("Read &lt;script&gt; &amp; &quot;text&quot;.", page)
        self.assertIn("export function read&lt;T&gt;(x: T): T", page)
        self.assertIn('href="../../src/a%20%23%26.gl#L2"', page)
        self.assertIn("export function greet", page)
        for hidden in ("tests/greet.gl", "privateHelper", "return x", "notPublic", "<script>"):
            self.assertNotIn(hidden, page)
        ids = re.findall(r'id="([^"]+)"', page)
        self.assertEqual(len(ids), len(set(ids)))
        self.assertGreaterEqual(len(ids), 5)
        for anchor in re.findall(r'href="#([^"]+)"', page):
            self.assertIn(anchor, ids)
        self.cli("doc", cwd=app / "src")
        self.assertEqual(output.read_text(), page)
        source.write_text("// Updated.\nexport const size = 7\n")
        self.cli("doc", cwd=app)
        self.assertIn("Updated.", output.read_text())
        for existing in [output.read_text() + "edited", "unrelated file"]:
            output.write_text(existing)
            self.assertIn("refusing to overwrite", self.cli("doc", cwd=app, code=1).stderr)
            self.assertEqual(output.read_text(), existing)

    def test_doc_comment_parity(self):
        # Same fixture as check/tests/reference.rs::comments_and_type_metadata.
        self.cli("init", "app", "--lib")
        app = self.root / "app"
        fixture = "const x = 1 // trailing\n/// Summary\n/** More\n * detail */\n"
        source = app / "src/comments.gl"
        for gap in ("", "\n"):
            source.write_text(fixture + gap + "export const answer = 42\n")
            self.cli("doc", cwd=app)
            page = (app / ".gale/doc/index.html").read_text()
            self.assertNotIn("trailing", page)
            for word in ("Summary", "More", "detail"):
                self.assertEqual(word in page, not gap)

    def test_custom_entry_and_sibling_sources(self):
        for entry in ("api.gl", "lib/custom.gl"):
            app = self.root / Path(entry).stem
            folder = (app / entry).parent
            folder.mkdir(parents=True)
            (app / "gale.toml").write_text(f'[package]\nname="custom"\nversion="1.0.0"\nkind="lib"\nentry="{entry}"\n')
            (app / entry).write_text("export const answer=42")
            sibling = folder / "util.gl"
            sibling.write_text("export const other=7")
            self.cli("fmt", cwd=app)
            self.assertEqual(sibling.read_text(), "export const other = 7\n")
            self.cli("doc", cwd=app)
            page = (app / ".gale/doc/index.html").read_text()
            self.assertIn("export const answer = 42", page)
            self.assertIn("export const other = 7", page)

    def test_doc_refuses_output_symlinks(self):
        for i, name in enumerate((".gale", ".gale/doc", ".gale/doc/index.html")):
            app = self.root / f"app{i}"
            self.cli("init", app)
            path = app / name
            path.parent.mkdir(exist_ok=True, parents=True)
            outside = self.root / f"outside{i}"
            outside.mkdir()
            path.symlink_to(outside if i < 2 else outside / "missing")
            self.assertIn("symlink", self.cli("doc", cwd=app, code=1).stderr)
            self.assertEqual(list(outside.iterdir()), [])

    def test_bench_warms_up_and_reports_failures_in_name_order(self):
        self.cli("init", "app")
        app = self.root / "app"
        benches = app / "benches"
        benches.mkdir()
        (benches / "z.gl").write_text("""import { cwd } from "std/fs"
import { print } from "std/io"
export function main(): void { print(cwd()) }""")
        (benches / "a.gl").write_text("""import { exit } from "std/process"
export function main(): void { exit(3) }""")
        self.cli("bench", "--iterations", "0", cwd=app, code=1)
        result = self.cli("bench", "--iterations", "2", cwd=app / "src", code=1)
        self.assertTrue(result.stdout.startswith("FAIL benches/a.gl\n"))
        self.assertEqual(result.stdout.count(str(app) + "\n"), 3)  # warm-up + two runs
        self.assertRegex(result.stdout, r"BENCH benches/z\.gl: median \d+ ms \(2 runs\)")
        self.assertIn("1 passed, 1 failed", result.stdout)


if __name__ == "__main__":
    if sys.argv[1:2] == ["child"]:
        print(json.dumps([os.getcwd(), os.environ["GLC"], os.environ["MARKER"], input(), sys.argv[2:]]))
        print("from stderr", file=sys.stderr)
        sys.exit(19)
    unittest.main()
