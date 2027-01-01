"""Check the published handbook and, with GLC set, run the handbook examples."""

from html import unescape
from html.parser import HTMLParser
import http.client
import json
import socket
import time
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
        self.assertIn('<details><summary><a href="#built-ins">Built-ins</a></summary>', site)
        children = re.findall(r'<a class="child" href="#(built-ins--[^"]+)">', site)
        parent = site.split('<article id="built-ins">', 1)[1].split("</article>", 1)[0]
        self.assertNotIn('class="declaration"', parent)
        self.assertEqual(re.findall(r'href="#(built-ins--[^"]+)"', parent), children)
        pages = re.findall(r'<article id="([^"]+)"', site)
        self.assertEqual(
            pages[:30],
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
                "built-ins",
                "built-ins--strings",
                "built-ins--integer",
                "built-ins--float",
                "built-ins--boolean",
                "built-ins--arrays",
                "built-ins--map",
                "built-ins--comparison-and-hashing",
                "built-ins--assertions-and-failures",
                "built-ins--type-information",
                "built-ins--package-metadata",
                "create-a-full-stack-app",
                "create-an-mcp-server",
                "use-structured-logging",
                "deploy-a-gale-app",
                "test-a-gale-app",
                "io",
                "pool",
                "task",
            ],
        )
        self.assertEqual(
            re.findall(r'<div class="group">([^<]+)</div>', site),
            ["Writing Gale", "Guides", "Standard Libraries", "Reference", "On this page"],
        )
        self.assertEqual(re.findall(r'<h2 id="getting-started--([^"]+)"', site), ["installation", "hello-world"])
        modules = re.findall(r'<div class="eyebrow">(std/[^<]+)</div>', site)
        self.assertEqual(len(modules), 15)
        projection = json.loads((DOCS / "reference/handbook.json").read_text())
        self.assertCountEqual(modules, [key for key in projection if key.startswith("std/")])
        builtins = []
        outlines = site.split('<nav id="outline"', 1)[1].split("</nav>", 1)[0]
        for article in re.findall(r"<article .*?</article>", site, re.S):
            key = re.search(r'<article id="([^"]+)"', article)[1]
            outline = outlines.split(f'<div data-page="{key}">', 1)[1].split("<div data-page=", 1)[0]
            self.assertEqual(
                re.findall(r'href="#([^"]+)"', outline),
                re.findall(r'<(?:h2|section class="declaration") id="([^"]+)"', article),
                key,
            )
            module = re.search(r'<div class="eyebrow">(std/[^<]+)</div>', article)
            if module or key in children:
                path = module[1] if module else "builtins"
                if module:
                    self.assertIn('<figure class="code">', article, path)
                    self.assertNotIn('class="section-label', article)
                    self.assertNotIn('data-symbol="builtins:', article)
                    group = "Types" if path == "std/pool" else "Functions"
                    self.assertIn(f'<h2 id="{key}--api-{group.lower()}">{group}</h2>', article)
                    if path not in ("std/math", "std/text"):
                        self.assertIn(f'href="#{key}-guide"', article)
                else:
                    self.assertIn('class="eyebrow" href="#built-ins"', article)
                if path in ("std/math", "std/text"):
                    self.assertNotIn('class="section-label', article)
                    self.assertNotIn('data-name="string.', article)
                    groups = (
                        ["Functions", "Constants"] if path == "std/math" else ["Functions", "Types", "Scalar members"]
                    )
                    self.assertEqual(re.findall(r"<h2 [^>]*>(.*?)</h2>", article), groups)
                for declaration in re.findall(r'<section class="declaration" .*?</section>', article, re.S):
                    if module or 'data-name="string.' in declaration:
                        label = re.search(r'data-name="([^"]+)"', declaration)[1]
                        self.assertIn(f"<h3>{label}</h3><pre>", declaration)
                        self.assertIn("<h4>Usage</h4>", declaration)
                        self.assertIn('<figure class="code">', declaration)
                symbols = [unescape(symbol) for symbol in re.findall(r'data-symbol="(.*?)"', article)]
                if not module:
                    builtins.extend(symbols)
                    continue
                self.assertCountEqual(
                    symbols,
                    [s["id"] for s in projection[path]],
                )
        self.assertIn(
            'data-symbol="gale/sqlite:function::sqlite"',
            site.split('<article id="durable-guide">')[1].split("</article>")[0],
        )
        self.assertCountEqual(builtins, [s["id"] for s in projection["builtins"]])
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
            guide_titles = set(
                re.findall(
                    r"^## (.*)$",
                    (DOCS / "handbook.md").read_text().split("\n# Guides\n")[1].split("\n# Standard Libraries")[0],
                    re.M,
                )
            )

            def cli(*args, stdin=""):
                return subprocess.check_output([glc, *args], cwd=root, input=stdin, text=True, timeout=30)

            self.assertIn(f"<pre><code>{cli('--version').strip()}</code></pre>", build(False))
            cli("init", "hello")
            root /= "hello"
            self.assertEqual(cli("run"), "Hello, Gale!\n")
            main = root / "src/main.gl"
            for name, chapter in chapters.items():
                if name == "Modules" or name in guide_titles:  # Multi-file project below.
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

    @unittest.skipUnless(os.getenv("GLC"), "set GLC to exercise the guides")
    def test_guides(self):
        glc = Path(os.environ["GLC"]).resolve()
        guides = (DOCS / "handbook.md").read_text().split("\n# Guides\n")[1].split("\n# Standard Libraries")[0]
        web, mcp, logging, library, test = re.findall(r"```gale\n(.*?)```", guides, re.S)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            def run(*args, stdin=""):
                return subprocess.run(
                    args, cwd=root, input=stdin, capture_output=True, text=True, timeout=40, check=True
                )

            run(glc, "init", "totals", "--lib")
            root /= "totals"
            (root / "src/total.gl").write_text(library)
            (root / "tests/total.gl").write_text(test)
            run(glc, "check")
            run(glc, "test")
            run(glc, "run", "tests/total.gl")
            root = Path(tmp)
            for name, source in [("orders", logging), ("greet", mcp)]:
                (root / f"{name}.gl").write_text(source)
                run(glc, "build", f"{name}.gl", "-o", name)
            event = run("./orders")
            self.assertEqual(event.stdout, "Ready\n")
            record = json.loads(event.stderr)
            self.assertEqual(
                (record["request"], record["name"], record["fields"]), ("req-42", "orders.loaded", {"count": "3"})
            )
            messages = guides.split("<<'MESSAGES'\n")[1].split("\nMESSAGES")[0]
            result = run("./greet", stdin=messages + '\n{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{}}\n')
            replies = [json.loads(line) for line in result.stdout.splitlines()]
            self.assertEqual([r["id"] for r in replies], [1, 2, 3, 4])
            self.assertEqual(replies[0]["result"]["protocolVersion"], "2025-06-18")
            self.assertEqual(replies[1]["result"]["tools"][0]["name"], "greet")
            self.assertEqual(replies[2]["result"]["content"][0]["text"], "Hello, Ada!")
            self.assertEqual(replies[3]["error"]["code"], -32602)
            run(glc, "init", "greetings")
            root /= "greetings"
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                port = sock.getsockname()[1]
            (root / "src/main.gl").write_text(web.replace(":8787", f":{port}"))
            run(glc, "build", "--release")
            html = re.search(r"```html\n(.*?)```", guides, re.S)[1]
            jsx = re.search(r"```jsx\n(.*?)```", guides, re.S)[1]
            dist = root / "web/dist"
            if os.getenv("TEST_REACT"):
                # Only install third-party packages when explicitly requested.
                (root / "web").mkdir()
                (root / "web/index.html").write_text(html)
                (root / "web/main.jsx").write_text(jsx)
                for cmd in re.findall(r"^npm (?:init|install) .+$", guides, re.M):
                    run("npm", "--prefix", "web", *shlex.split(cmd)[1:])
                run("web/node_modules/.bin/vite", "build", "web")
                self.assertRegex((dist / "index.html").read_text(), r'src="/assets/[^"]+\.js"')
            else:
                # Exercise static serving without requiring Node or network access.
                dist.mkdir(parents=True)
                (dist / "index.html").write_text(html)
            with subprocess.Popen([root / ".gale/release/greetings"], cwd=root) as server:
                try:
                    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
                    for _ in range(100):
                        try:
                            conn.connect()
                            break
                        except ConnectionRefusedError:
                            self.assertIsNone(server.poll())
                            time.sleep(0.025)
                    for path, status in [
                        ("/", 200),
                        ("/api/greet?name=Ada+Lovelace", 200),
                        ("/api/greet?name=", 400),
                        ("/api/unknown", 404),
                        ("/src/main.gl", 404),
                    ]:
                        conn.request("GET", path)
                        response = conn.getresponse()
                        body = response.read()
                        self.assertEqual(response.status, status)
                        if path == "/":
                            self.assertEqual(body, (dist / "index.html").read_bytes())
                        elif status == 200:
                            self.assertEqual(json.loads(body), {"message": "Hello, Ada Lovelace!"})
                        elif status == 400:
                            self.assertEqual(json.loads(body), {"error": "Enter a short, non-empty name."})
                        conn.close()
                finally:
                    server.terminate()
                    server.wait(timeout=5)

    @unittest.skipUnless(os.getenv("GLC"), "set GLC to check library examples")
    def test_library_examples(self):
        glc = Path(os.environ["GLC"]).resolve()
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run([glc, "init", "demo"], cwd=tmp, capture_output=True, check=True, timeout=10)
            root = Path(tmp) / "demo"
            for section in (DOCS / "std.md").read_text().split("\n## ")[1:]:
                module = section.splitlines()[0]
                for source in re.findall(r"```gale\n(.*?)```", section, re.S):
                    with self.subTest(module=module):
                        (root / "src/main.gl").write_text(source)
                        command = "build" if "try serve(" in source else "run"
                        result = subprocess.run([glc, command], cwd=root, capture_output=True, text=True, timeout=30)
                        self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
    unittest.main()
