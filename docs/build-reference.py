"""Render an immutable standard-library snapshot. Never run examples during lookup."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import tempfile
from collections import defaultdict
from html import escape
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import quote, unquote

ROOT = Path(__file__).resolve().parents[1]
DATA = ROOT / "docs/reference"
GROUPS = json.loads((DATA / "catalog.json").read_text())


def query(glc, operation, **params):
    request = {"apiVersion": 1, "operation": operation, "id": "reference", "params": params}
    reply = subprocess.run([glc, "api"], input=json.dumps(request), text=True, capture_output=True, timeout=30)
    data = json.loads(reply.stdout)
    if reply.returncode or "error" in data:
        raise ValueError(data)
    return data["result"]


def examples(modules):
    found = {}
    for module in modules:
        for symbol in module["symbols"]:
            for example in symbol["examples"]:
                name = example["id"]
                if found.setdefault(name, example) != example:
                    raise ValueError(f"conflicting example {name}")
    return found


def check_examples(glc, snapshot):
    fixtures = {p.stem: p for p in DATA.glob("*.gl")}
    embedded = examples(sections(snapshot))
    if fixtures.keys() != {name for name in embedded if not name.startswith("usage-")}:
        raise ValueError("unregistered or missing examples")
    for name, example in embedded.items():
        if name in fixtures and fixtures[name].read_text() != example["source"]:
            raise ValueError(f"stale compiler example {name}")
        expected = example["stdout"]
        with tempfile.TemporaryDirectory() as tmp:
            project = Path(tmp)
            (project / "main.gl").write_text(example["source"])
            if example.get("checkOnly"):
                subprocess.run([glc, "check", "main.gl"], cwd=tmp, timeout=45, check=True)
                continue
            subprocess.run([glc, "build", "main.gl", "-o", "example"], cwd=tmp, timeout=45, check=True)
            run = subprocess.run(["./example"], cwd=tmp, capture_output=True, text=True, timeout=5, check=True)
            if run.stdout != expected or run.stderr:
                raise ValueError(f"stale example {name}: {run.stdout!r}, {run.stderr!r}")


def sections(snapshot):
    return [*snapshot["modules"], snapshot["builtins"], *snapshot["packages"]]


def validate(snapshot):
    paths = {m["path"] for m in snapshot["modules"]}
    catalog = {"std/" + path for group in GROUPS.values() for path in group}
    if paths != catalog or len(paths) != len(snapshot["modules"]):
        raise ValueError(f"orphan modules: {paths ^ catalog}")
    files = {p.relative_to(ROOT).as_posix() for p in (ROOT / "std").rglob("*.gl")} | {"packages/sqlite/src/lib.gl"}
    seen = set()
    missing = set()
    for m in sections(snapshot):
        if set(m["imports"]) - paths:
            raise ValueError(f"unresolved imports: {m['path']}")
        for s in m["symbols"]:
            if not s["doc"]:
                missing.add(s["id"])
            if inline_usage(s) and not s["examples"]:
                raise ValueError(f"missing usage for {s['id']}")
            source = s["source"]
            if source:
                seen.add(source["path"])
    if seen != files:
        raise ValueError(f"source inventory mismatch: {seen ^ files}")
    if missing:
        raise ValueError(f"undocumented declarations: {sorted(missing)}")


def handbook_tables(snapshot):
    # Keep offline handbook builds compiler-free. The release gate compares
    # this compact projection, not a target- or revision-dependent snapshot.
    fields = ("id", "kind", "name", "owner", "signature", "doc")
    modules = {
        module["path"]: [
            {key: symbol[key] for key in fields} | ({"examples": symbol["examples"]} if symbol["examples"] else {})
            for symbol in module["symbols"]
        ]
        for module in sections(snapshot)
    }
    return json.dumps(modules, ensure_ascii=False, indent=2) + "\n"


def inventory(modules):
    linker = (ROOT / "toolchain/linker.rs").read_text()
    host = {
        "std/http": {"macos": ["Security", "CoreFoundation"], "linux": ["ssl", "crypto"]},
        "gale/sqlite": {"macos": ["sqlite3"], "linux": ["sqlite3"]},
    }
    if set(re.findall(r'f\.path == "((?:std|gale)/[^"]+)"', linker)) != host.keys():
        raise ValueError("host inventory differs from linker module checks")
    graph = {m["path"]: set(m["imports"]) for m in modules}
    names = defaultdict(list)
    result = {}
    for m in modules:
        path = m["path"]
        for symbol in m["symbols"]:
            if not symbol["owner"]:
                names[symbol["name"]].append(path)
        seen = set()
        todo = list(graph[path])
        while todo:
            dep = todo.pop()
            if dep not in seen:
                seen.add(dep)
                todo.extend(graph[dep])
        result[path] = {
            "direct": sorted(graph[path]),
            "implicit": path == "builtins",
            "hostLibraries": {
                os: sorted({lib for dep in seen | {path} for lib in host.get(dep, {}).get(os, [])})
                for os in ("macos", "linux")
            },
            "reverse": sorted(p for p, deps in graph.items() if path in deps),
            "cycle": path in seen,
            "transitive": sorted(seen - {path}),
            "intrinsics": sorted(s["intrinsic"] for s in m["symbols"] if s["intrinsic"]),
        }
    builtins = result.pop("builtins")
    packages = {path: result.pop(path) for path in list(result) if path.startswith("gale/")}
    return {
        "modules": result,
        "builtins": builtins,
        "packages": packages,
        "collisions": {k: v for k, v in names.items() if len(v) > 1},
    }


def anchor(s):
    return (s["owner"].replace(" ", "") + "." if s["owner"] else "") + s["name"]


def page(title, body, meta):
    return f"""<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{escape(title)} · Gale</title><style>
body{{font:17px/1.6 system-ui;max-width:52rem;margin:auto;padding:3rem 5%;color:#272725}}
h2{{font-size:1.8em}} h3{{font-size:1.55em;line-height:1.3;margin-bottom:.45em}}
h4{{font-size:.88em;font-weight:600;color:#595955;margin-bottom:.5em}}
a{{color:inherit;text-underline-offset:.2em}} section{{border-top:1px solid #ccc;margin:2em 0}}
pre{{white-space:pre-wrap;background:#f4f4f2;padding:1em}} code,pre{{overflow-wrap:anywhere}} small{{color:#595955}}
td,th{{text-align:left;padding-right:2em}} :target{{border-color:currentColor}}
</style><main><small>Gale · {escape(meta["compilerVersion"])} · {escape(meta["target"])} · {escape(meta["revision"] or "local build")}</small>
<h1>{escape(title)}</h1>{body}</main></html>"""


def inline_usage(s):
    return s["module"].startswith("std/") or (s["module"] == "builtins" and s["owner"] == "string")


def symbol_html(s, revision, anchors):
    label = (s["owner"] + "." if s["owner"] else "") + s["name"]
    html = f'<section id="{escape(anchor(s))}"><h3>{escape(label)}</h3><pre>{escape(s["signature"])}</pre>'
    if s["doc"]:
        html += f"<p>{escape(s['doc'])}</p>"
    if s["parameters"]:
        html += "<table><tr><th>Parameter</th><th>Type</th></tr>"
        for p in s["parameters"]:
            mode = "inout " if p["inout"] else ""
            html += f"<tr><td>{mode}{escape(p['name'])}</td><td><code>{escape(p['ty'])}</code></td></tr>"
        html += "</table>"
    if s["throws"]:
        html += f"<p>Throws <code>{escape(s['throws'])}</code></p>"
    if s["related"]:
        html += (
            "<p>Related: "
            + ", ".join(f'<a href="#{quote(anchors[key])}">{escape(anchors[key])}</a>' for key in s["related"])
            + "</p>"
        )
    if inline_usage(s):
        html += "<h4>Usage</h4>"
        for example in s["examples"]:
            html += f"<pre><code>{escape(example['source'])}</code></pre>"
            if example["stdout"]:
                html += f"Output<pre>{escape(example['stdout'])}</pre>"
    src = s["source"]
    if src:
        text = f"{src['path']}:{src['line']}"
        if revision:
            text = f'<a href="https://github.com/i10e-co/gale/blob/{revision}/{src["path"]}#L{src["line"]}">{text}</a>'
        html += f"<small>{text}</small>"
    return html + "</section>"


def render(snapshot, out, capabilities=None):
    validate(snapshot)
    meta = {k: v for k, v in snapshot.items() if k not in {"modules", "builtins", "packages"}}
    revision = meta["revision"]
    if revision and not re.fullmatch("[0-9a-f]{40}", revision):
        raise ValueError("expected a full commit SHA")
    modules = {m["path"]: m for m in sections(snapshot)}
    (out / "std").mkdir(parents=True)
    (out / "api.json").write_text(json.dumps(snapshot, sort_keys=True))
    (out / "inventory.json").write_text(json.dumps(inventory(modules.values()), indent=2, sort_keys=True))
    index = '<a href="../api.json">API snapshot</a> · <a href="../inventory.json">Import graph</a>'
    if capabilities:
        (out / "operations.json").write_text(json.dumps({**meta, **capabilities}, sort_keys=True))
        index += ' · <a href="../operations.json">Tool schemas</a>'
    provenance = (
        f"Gale {meta['compilerVersion']} · {meta['target']} · {revision or 'local'} · snapshot {meta['snapshotId']}"
    )
    observations = (DATA / "observations.md").read_text()
    (out / "observations.md").write_text(provenance + "\n\n" + observations)
    index += ' · <a href="../observations.md">Tracing and logging guide</a>'
    guide = ["# Gale standard library", provenance, "[Tracing and logging guide](observations.md)"]
    for name, source in [("reference", DATA / "README.md"), ("codecs", ROOT / "docs/codecs.md")]:

        def source_link(match):
            label, url = match.groups()
            if url.startswith("https://"):
                return match[0]
            path = (source.parent / url).resolve().relative_to(ROOT)
            if not (ROOT / path).is_file():
                raise ValueError(f"missing source {path}")
            if not revision:
                return label
            return f"[{label}](https://github.com/i10e-co/gale/blob/{revision}/{path})"

        text = re.sub(r"\[([^\]\n]+)\]\(([^)]+)\)", source_link, source.read_text())
        (out / (name + ".md")).write_text(provenance + "\n\n" + text)
    index += ' · <a href="../reference.md">Toolchain</a> · <a href="../codecs.md">Validation</a>'
    full = [*guide, observations]
    groups = {group: {"std/" + name: text for name, text in entries.items()} for group, entries in GROUPS.items()}
    groups["Language"] = {"builtins": "Available without imports."}
    groups["Optional packages"] = {"gale/sqlite": "Persist workflow state in SQLite."}
    for group, entries in groups.items():
        index += f"<h2>{escape(group)}</h2>"
        guide.append(f"## {group}")
        for path, summary in entries.items():
            name = path.removeprefix("std/") if path.startswith("std/") else "../" + path
            module = modules[path]
            index += f'<p><a href="{name}/"><code>{path}</code></a> — {escape(summary)}</p>'
            dest = out / path
            dest.mkdir(parents=True)
            back = "../" if path.startswith("std/") else "../" * len(path.split("/")) + "std/"
            body = f'<a href="{back}">Standard library</a> · <a href="api.json">JSON</a><p>{escape(summary)}</p>'
            if name == "log":
                body += '<p><a href="../../observations.md">Tracing and logging guide</a></p>'
            if path.startswith("gale/"):
                first = next(s for s in module["symbols"] if not s["owner"])
                body += f'<pre>import {{ {first["name"]} }} from "{path}"</pre>'
            shared = examples([{"symbols": [s for s in module["symbols"] if not inline_usage(s)]}]).values()
            for example in shared:
                code, expected = example["source"], example["stdout"]
                body += f"<h2>Example</h2><pre>{escape(code)}</pre>Output<pre>{escape(expected)}</pre>"
            anchors = {s["id"]: anchor(s) for s in module["symbols"]}
            title = path
            if path.startswith("std/"):
                title = name.upper() if name in {"io", "http", "rpc", "json"} else name.capitalize()
                groups = defaultdict(list)
                for s in module["symbols"]:
                    group = s["owner"] + " members" if s["owner"] else s["kind"].capitalize() + "s"
                    groups[group].append(s)
                for group in sorted(groups, key=lambda g: (g != "Functions", g.endswith(" members"), g)):
                    body += f"<h2>{escape(group)}</h2>"
                    body += "".join(symbol_html(s, revision, anchors) for s in groups[group])
            else:
                body += "<h2>Declarations</h2>"
                for s in module["symbols"]:
                    body += f'<a href="#{quote(anchor(s))}">{escape(anchor(s))}</a> '
                body += "".join(symbol_html(s, revision, anchors) for s in module["symbols"])
            (dest / "index.html").write_text(page(title, body, meta))
            (dest / "api.json").write_text(json.dumps({**meta, **module}, sort_keys=True))
            guide.append(f"- [{path}]({path}/api.md): {summary}")
            markdown = [f"## {path}", summary]
            for example in shared:
                markdown.append(f"```gale\n{example['source']}```\n\nOutput:\n```text\n{example['stdout']}```")
            for symbol in module["symbols"]:
                markdown.extend([f"### {anchor(symbol)}", f"```gale\n{symbol['signature']}\n```"])
                if symbol["doc"]:
                    markdown.append(symbol["doc"])
                if inline_usage(symbol):
                    markdown.append("#### Usage")
                    for example in symbol["examples"]:
                        markdown.append(f"```gale\n{example['source']}```")
                        if example["stdout"]:
                            markdown.append(f"Output:\n```text\n{example['stdout']}```")
            full.extend(markdown)
            (dest / "api.md").write_text("\n\n".join([provenance, *markdown]) + "\n")
    (out / "llms.txt").write_text("\n\n".join(guide) + "\n")
    for file in ("api.md", "llms-full.txt"):
        (out / file).write_text("\n\n".join(full) + "\n")
    (out / "std/index.html").write_text(page("Gale standard library", index, meta))
    verify(snapshot, out)
    hashes = {
        p.relative_to(out).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
        for p in sorted(out.rglob("*"))
        if p.is_file()
    }
    (out / "bundle.json").write_text(json.dumps({**meta, "renderer": 1, "files": hashes}, sort_keys=True))


class Links(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = set()
        self.links = []

    def handle_starttag(self, tag, attrs):
        for key, value in attrs:
            if key == "id":
                if value in self.ids:
                    raise ValueError(f"duplicate anchor {value}")
                self.ids.add(value)
            if key == "href":
                self.links.append(value)


def verify(snapshot, out):
    for file in [*out.rglob("*.md"), out / "llms.txt", out / "llms-full.txt"]:
        for url in re.findall(r"\]\(([^)]+)\)", file.read_text()):
            if not url.startswith("https://") and not (file.parent / url).is_file():
                raise ValueError(f"broken link {url} in {file}")
    for module in [*sections(snapshot), {"path": "std", "symbols": []}]:
        dest = out / module["path"]
        links = Links()
        links.feed((dest / "index.html").read_text())
        if links.ids != {anchor(s) for s in module["symbols"]}:
            raise ValueError(f"wrong declarations on {dest}")
        for url in links.links:
            if url.startswith("https://"):
                continue
            if url.startswith("#"):
                valid = unquote(url[1:]) in links.ids
            else:
                valid = (dest / url / "index.html" if url.endswith("/") else dest / url).is_file()
            if not valid:
                raise ValueError(f"broken link {url} in {dest}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--glc", type=Path, default=ROOT / "target/release/glc")
    parser.add_argument("--out", type=Path, required=True, help="new bundle directory, never a live site")
    parser.add_argument("--update-tables", action="store_true", help="refresh the tracked offline handbook projection")
    parser.add_argument("--test", action="store_true", help="execute reviewed reference fixtures")
    args = parser.parse_args()
    glc = args.glc.resolve()
    snapshot = query(glc, "docs.snapshot")
    if os.getenv("GALE_REVISION") and snapshot["revision"] != os.environ["GALE_REVISION"]:
        raise ValueError("compiler revision mismatch")
    if args.out.exists():
        raise ValueError("refusing to replace an existing bundle")
    tables = handbook_tables(snapshot)
    path = DATA / "handbook.json"
    if args.update_tables:
        path.write_text(tables)
    if args.test:
        if path.read_text() != tables:
            raise ValueError("stale handbook projection: run --update-tables and rebuild handbook")
        check_examples(glc, snapshot)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.out.parent) as tmp:
        render(snapshot, Path(tmp) / "bundle", query(glc, "capabilities"))
        (Path(tmp) / "bundle").rename(args.out)
    print(snapshot["snapshotId"], args.out)


if __name__ == "__main__":
    main()
