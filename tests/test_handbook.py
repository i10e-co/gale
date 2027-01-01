"""Check the published handbook and, with GLC set, run the handbook examples."""

from html.parser import HTMLParser
import os
from pathlib import Path
import re
import runpy
import shlex
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs"
builder = runpy.run_path(str(DOCS / "build-handbook.py"))
build = builder["build"]


class Links(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = []
        self.fragments = set()

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            self.ids.append(attrs["id"])
        href = attrs.get("href", "")
        if href.startswith("#"):
            self.fragments.add(href[1:])


class Handbook(unittest.TestCase):
    def test_output(self):
        self.assertEqual(build(False), (DOCS / "handbook.html").read_text())
        repo = "https://github.com/example/gale"
        site = build(False, repo=repo, release_tag="v1.2.3")
        command = f"curl -fsSL {repo}/releases/download/v1.2.3/install.sh | bash"
        guide = builder["agent_guide"]("1.2.3", repo)
        self.assertIn(command, site)
        self.assertIn(command, guide)
        self.assertIn("glc 1.2.3", guide)
        self.assertIn('href="../llms.txt"', site)
        self.assertIn("Install Gale 1.2.3 for me using the instructions at https://gale.i10e.co/llms.txt", site)
        self.assertIn('value="agent" checked>With Agent', site)
        self.assertIn('value="manual">Manual', site)
        self.assertIn("<pre><code>glc 1.2.3</code></pre>", site)
        self.assertIn('href="#syntax-reference--type-notation"', site)
        self.assertIn('href="#prelude--arrays"', site)
        pages = re.findall(r'<article id="([^"]+)"', site)
        self.assertEqual(
            pages[:14],
            [
                "getting-started",
                "variables",
                "types",
                "built-in-data-types",
                "control-flow",
                "functions",
                "errors-and-logging",
                "schemas",
                "null",
                "generics",
                "modules",
                "io",
                "pool",
                "task",
            ],
        )
        self.assertEqual(
            re.findall(r'<div class="group">([^<]+)</div>', site),
            ["Writing Gale", "Standard Libraries", "Reference", "On this page"],
        )
        self.assertEqual(re.findall(r'<h2 id="getting-started--([^"]+)"', site), ["installation", "hello-world"])
        modules = re.findall(r'<div class="eyebrow">(std/[^<]+)</div>', site)
        self.assertCountEqual(
            modules,
            ["std/" + path.stem for path in (ROOT / "std").glob("*.gl") if path.stem != "prelude"]
            + ["std/durable/adapters/sqlite"],
        )
        book = build(False, install_command="bash install.sh --offline-example")
        self.assertIn("bash install.sh --offline-example", book)
        self.assertNotIn('href="std.md', book)
        self.assertIn("../brand/fonts.css", site)
        self.assertNotIn("../brand/", book)
        self.assertIn('href="data:image/svg+xml;base64,', book)
        for content in [site, book, build(True)]:
            self.assertIn('id="pennants" fill="currentColor"', content)
            links = Links()
            links.feed(content)
            self.assertEqual(len(links.ids), len(set(links.ids)))
            self.assertFalse(links.fragments.difference(links.ids))

    @unittest.skipUnless(os.getenv("GLC"), "set GLC to run the examples")
    def test_examples(self):
        glc = Path(os.environ["GLC"]).resolve()
        chapters = dict(
            part.split("\n", 1) for part in re.split(r"^## ", (DOCS / "handbook.md").read_text(), flags=re.M)[1:]
        )
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)

            def cli(*args, stdin=""):
                return subprocess.check_output([glc, *args], cwd=root, input=stdin, text=True, timeout=30)

            self.assertIn(f"<pre><code>{cli('--version').strip()}</code></pre>", build(False))
            cli("init", "hello")
            root /= "hello"
            self.assertEqual(cli("run"), "Hello, Gale!\n")
            main = root / "src/main.gl"
            for name, chapter in chapters.items():
                if name == "Modules":  # Multi-file project below.
                    continue
                for part in chapter.split("```gale\n")[1:]:
                    source, rest = part.split("```", 1)
                    if "export function main()" not in source:
                        if source.startswith(("interface ", "type ", "function ")):
                            source += "\nexport function main(): void {}\n"
                        else:
                            source = 'import { print } from "std/io"\nexport function main(): void {\n' + source + "}\n"
                    with self.subTest(chapter=name, source=source):
                        main.write_text(source)
                        command = re.search(r"```sh\nglc run (.*?)\n```", rest)
                        args = shlex.split(command[1]) if command else []
                        expected = re.search(r"```text\n(.*?)```", rest, re.S)
                        stdin = "Rain\n\nSun\n" if name == "IO" and "readLine" in source else ""
                        if name == "Getting Started":
                            cli("build")
                            output = subprocess.check_output([root / ".gale/debug/hello"], text=True)
                        elif "eprint(" in source:
                            result = subprocess.run([glc, "run"], cwd=root, capture_output=True, text=True, check=True)
                            self.assertEqual(result.stderr, "Counting 3 entries\n")
                            output = result.stdout
                        else:
                            output = cli("run", *args, stdin=stdin)
                        self.assertEqual(output, expected[1] if expected else "")

            root = Path(temp)
            cli("init", "words")
            root /= "words"
            examples = re.findall(r"```gale\n(.*?)```", chapters["Modules"], re.S)
            for path, source in zip(["src/count.gl", "tests/count.gl", "src/main.gl"], examples):
                (root / path).write_text(source)
            (root / "notes.txt").write_text("Rain sun rain\nfog sun rain snow\n")
            cli("test")
            expected = "3 rain\n2 sun\n1 fog\n"
            self.assertEqual(cli("run", "--", "notes.txt"), expected)
            library = root.parent / "tally"
            (library / "src").mkdir(parents=True)
            (root / "src/count.gl").rename(library / "src/lib.gl")
            manifests = re.findall(r"```toml\n(.*?)```", chapters["Modules"], re.S)
            (library / "gale.toml").write_text(manifests[0])
            (root / "gale.toml").write_text(manifests[1])
            for path in [root / "src/main.gl", root / "tests/count.gl"]:
                path.write_text(re.sub(r'import \{ countWords \} from "[^"\n]+"\n', examples[3], path.read_text()))
            cli("check", "--manifest-path", "../tally/gale.toml")
            cli("test")
            self.assertEqual(cli("run", "sample"), expected)
            (root / "src/main.gl").write_text(examples[4])
            self.assertEqual(cli("run"), "words 0.1.0\n")


if __name__ == "__main__":
    unittest.main()
