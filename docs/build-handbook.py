#!/usr/bin/env python3
"""Builds docs/handbook.html from docs/handbook.md.

The Markdown file is the source. This script turns it into one
self-contained HTML page with one view for each chapter, a contents
menu, search, syntax colors for Gale code and copy buttons.

    python3 docs/build-handbook.py            # writes docs/handbook.html
    python3 docs/build-handbook.py --pages OWNER/REPO  # writes target/site/docs/index.html
    python3 docs/build-handbook.py --body out # writes the page without
                                              # <html>/<head>/<body> tags,
                                              # and links to other docs
                                              # as plain text

It reads only the Markdown that the handbook uses: headings, paragraphs,
lists, tables, fenced code, inline code and links.
"""

import argparse
import base64
import html
import json
import re
from urllib.parse import urljoin
from pathlib import Path

HERE = Path(__file__).resolve().parent
BRAND = HERE.parent / "brand/web"

KEYWORDS = {
    "as",
    "async",
    "await",
    "break",
    "catch",
    "const",
    "continue",
    "else",
    "export",
    "extern",
    "false",
    "for",
    "function",
    "if",
    "impl",
    "import",
    "inout",
    "interface",
    "let",
    "match",
    "new",
    "null",
    "return",
    "self",
    "throw",
    "throws",
    "true",
    "try",
    "type",
    "unsafe",
    "while",
    "from",
    "of",
}
BUILTIN_TYPES = {
    "int",
    "float",
    "bool",
    "string",
    "void",
    "never",
    "i8",
    "i16",
    "i32",
    "i64",
    "u8",
    "u16",
    "u32",
    "u64",
    "usize",
    "isize",
    "f32",
    "f64",
}
TOKEN = re.compile(
    r"(?P<com>//[^\n]*|/\*.*?\*/)"
    r"|(?P<str>\"(?:\\.|[^\"\\\n])*\"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`)"
    r"|(?P<num>\b0x[0-9A-Fa-f_]+\b|\b\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?\b)"
    r"|(?P<id>[A-Za-z_][A-Za-z0-9_]*)"
    r"|(?P<other>.)",
    re.S,
)


def highlight_gale(code: str) -> str:
    out = []
    for m in TOKEN.finditer(code):
        kind = m.lastgroup
        text = m.group(0)
        esc = html.escape(text, quote=False)
        if kind == "id":
            rest = code[m.end() :]
            if text in KEYWORDS:
                out.append(f'<span class="k">{esc}</span>')
            elif text in BUILTIN_TYPES or text[0].isupper():
                out.append(f'<span class="t">{esc}</span>')
            elif rest.startswith("(") or re.match(r"<[A-Za-z, ]*>\(", rest):
                out.append(f'<span class="f">{esc}</span>')
            else:
                out.append(esc)
        elif kind == "com":
            out.append(f'<span class="c">{esc}</span>')
        elif kind == "str":
            out.append(f'<span class="s">{esc}</span>')
        elif kind == "num":
            out.append(f'<span class="n">{esc}</span>')
        else:
            out.append(esc)
    return "".join(out)


def slug(text: str, limit=5) -> str:
    words = re.sub(r"[^a-z0-9 ]", "", text.lower()).split()
    return "-".join(words[:limit]) or "section"


class Inline:
    """Turns inline Markdown into HTML: code spans and links."""

    def __init__(self, plain_doc_links: bool, repo=""):
        self.repo = repo
        self.plain_doc_links = plain_doc_links
        self.chapter_links = {}

    def __call__(self, text: str) -> str:
        parts = re.split(r"(``.+?``|`[^`]+`)", text)
        out = []
        for p in parts:
            if p.startswith("``") and p.endswith("``") and len(p) > 4:
                out.append(f"<code>{html.escape(p[2:-2].strip())}</code>")
            elif p.startswith("`") and p.endswith("`") and len(p) > 1:
                out.append(f"<code>{html.escape(p[1:-1])}</code>")
            else:
                out.append(re.sub(r"\*\*(.+?)\*\*", r"<strong>\1</strong>", self.links(html.escape(p, quote=False))))
        return "".join(out)

    def links(self, text: str) -> str:
        def repl(m):
            label, url = m.group(1), m.group(2)
            if url in self.chapter_links or url.startswith("#"):
                url = self.chapter_links[url]
            elif self.repo and not url.startswith("http"):
                url = urljoin(self.repo + "/blob/main/docs/", url)
            elif self.plain_doc_links and not url.startswith("http"):
                return label
            return f'<a href="{html.escape(url)}">{label}</a>'

        return re.sub(r"\[([^\]]+)\]\(([^)]+)\)", repl, text)


def split_cells(line: str) -> list:
    line = line.strip().strip("|")
    cells = re.split(r"(?<!\\)\|", line)
    return [c.strip().replace("\\|", "|") for c in cells]


def render_blocks(lines: list, inline: Inline) -> str:
    out = []
    i = 0
    while i < len(lines):
        line = lines[i]
        if line.startswith("```"):
            lang = line[3:].strip()
            if lang == "gl":
                lang = "gale"
            body = []
            i += 1
            while i < len(lines) and not lines[i].startswith("```"):
                body.append(lines[i])
                i += 1
            i += 1
            code = "\n".join(body)
            inner = highlight_gale(code) if lang == "gale" else html.escape(code)
            label = {"gale": "Gale", "sh": "Shell", "text": "Output", "toml": "TOML", "keywords": "Reserved words"}.get(
                lang, lang
            )
            out.append(
                f'<figure class="{"output" if lang == "text" else "code"}"><figcaption><span>{label}</span>'
                f'<button type="button" class="copy">Copy</button></figcaption>'
                f"<pre><code>{inner}</code></pre></figure>"
            )
            continue
        m = re.match(r"^(#{3,4}) (.*)", line)
        if m:
            level = len(m.group(1))
            text = m.group(2)
            out.append(f'<h{level} data-anchor="{slug(text)}">{inline(text)}</h{level}>')
            i += 1
            continue
        if line.startswith("|") and i + 1 < len(lines) and re.match(r"^\|[-| ]+\|$", lines[i + 1].strip()):
            head = split_cells(line)
            i += 2
            rows = []
            while i < len(lines) and lines[i].startswith("|"):
                rows.append(split_cells(lines[i]))
                i += 1
            th = "".join(f"<th>{inline(c)}</th>" for c in head)
            trs = "".join("<tr>" + "".join(f"<td>{inline(c)}</td>" for c in r) + "</tr>" for r in rows)
            out.append(f'<div class="table"><table><thead><tr>{th}</tr></thead><tbody>{trs}</tbody></table></div>')
            continue
        m = re.match(r"^(\d+\.|-) (.*)", line)
        if m:
            ordered = m.group(1) != "-"
            items = []
            while i < len(lines):
                m = re.match(r"^(\d+\.|-) (.*)", lines[i])
                if not m:
                    break
                items.append(m.group(2))
                i += 1
            tag = "ol" if ordered else "ul"
            out.append(f"<{tag}>" + "".join(f"<li>{inline(x)}</li>" for x in items) + f"</{tag}>")
            continue
        if line.strip() == "":
            i += 1
            continue
        para = [line]
        i += 1
        while i < len(lines) and lines[i].strip() and not re.match(r"^(```|#|\||\d+\. |- )", lines[i]):
            para.append(lines[i])
            i += 1
        out.append(f"<p>{inline(' '.join(para))}</p>")
    return "\n".join(out)


def fragment(text):
    return re.sub(r"[^a-z0-9 -]", "", text.lower()).replace(" ", "-")


def declarations(symbols, inline, group_heading, sections, prefix=""):
    """Group the complete compiler projection by declaration kind and receiver."""
    groups = {}
    for symbol in symbols:
        owner = symbol["owner"]
        title = (
            owner + " members"
            if owner
            else {"type": "Types", "function": "Functions", "constant": "Constants", "interface": "Interfaces"}[
                symbol["kind"]
            ]
        )
        groups.setdefault(title, []).append(symbol)
    out = []
    for title in sorted(groups, key=lambda name: (name != "Functions", name.endswith(" members"), name)):
        entries = groups[title]
        if prefix:
            title = prefix + " " + title
        # Generic and array receiver names can share the same prose slug.
        key = re.sub(r"[^a-z0-9]+", "-", title.lower().replace("[]", "-array-")).strip("-")
        out.append(group_heading(f"api-{key}", html.escape(title)))
        for symbol in entries:
            label = (symbol["owner"] + "." if symbol["owner"] else "") + symbol["name"]
            anchor = re.sub(r"[^A-Za-z0-9_-]+", "-", symbol["id"].replace("[]", "-array"))
            sections.append(f'<a class="member" href="#{anchor}">{html.escape(label)}</a>')
            show_usage = bool(symbol.get("examples"))
            heading = f"<h3>{html.escape(label)}</h3>" if show_usage else ""
            out.append(
                f'<section class="declaration" id="{anchor}" data-symbol="{html.escape(symbol["id"])}" data-name="{html.escape(label)}">'
                f"{heading}<pre><code>{html.escape(symbol['signature'])}</code></pre>"
                f"<p>{inline(symbol['doc'])}</p>"
            )
            if show_usage:
                out.append("<h4>Usage</h4>")
                for example in symbol["examples"]:
                    out.append(render_blocks(["```gale", *example["source"].splitlines(), "```"], inline))
                    if example["stdout"]:
                        out.append(render_blocks(["```text", *example["stdout"].splitlines(), "```"], inline))
            out.append("</section>")
    return "".join(out)


def builtin_pages(lines, symbols, inline):
    # Keep the original array, string and API section fragments as deep links.
    categories = {
        "String": ("string",),
        "Integer": ("parseInt", "range"),
        "Float": ("parseFloat",),
        "Boolean": (),
        "Array": ("T[]", "T[N]", "float[]", "int[]", "string[]"),
        "Map": ("Map", "Map<K, V>"),
        "Comparison and hashing": ("min", "max", "hashOf"),
        "Assertions and failures": ("assert", "panic"),
        "Type information": ("fieldNames", "typeName"),
        "Package metadata": ("packageName", "packageVersion"),
    }
    parent = {"name": "Built-ins", "part": "Writing Gale", "lines": []}
    children = {}
    page = parent
    for line in lines:
        if line.startswith("### ") and line[4:] in categories:
            name = line[4:]
            slug = fragment(name) + ("s" if name in {"Array", "String"} else "")
            key = "built-ins--" + slug
            inline.chapter_links["std.md#" + slug] = "#" + key
            page = {"id": key, "name": name, "part": "Writing Gale", "parent": "Built-ins", "lines": [], "symbols": []}
            children[name] = page
        else:
            page["lines"].append(line)
    if children.keys() != categories.keys():
        raise ValueError("Missing built-in category guide")
    owners = {owner: children[name] for name, owners in categories.items() for owner in owners}
    for symbol in symbols:
        owners[symbol["owner"] or symbol["name"]]["symbols"].append(symbol)
    inline.chapter_links["#built-ins--api-string-members"] = "#built-ins--api-string-members"
    return [parent, *children.values()]


def add_libraries(pages, inline):
    """Keep the API pages generated; put longer walkthroughs under Library Guide."""
    titles = {"io": "IO", "http": "HTTP", "json": "JSON", "rpc": "RPC"}
    modules = json.loads((HERE / "reference/handbook.json").read_text())
    catalog = json.loads((HERE / "reference/catalog.json").read_text())
    tutorials = {p["name"]: p for p in pages if p["part"] == "Standard Libraries"}
    prose = {}
    for section in (HERE / "std.md").read_text().split("\n## ")[1:]:
        path, text = section.split("\n", 1)
        if path in prose:
            raise ValueError(f"Duplicate module: {path}")
        prose[path] = text.strip().splitlines()
    if modules.keys() != prose.keys():
        raise ValueError(f"Module guide mismatch: {modules.keys() ^ prose.keys()}")
    # Built-ins are language features, not imports. The optional SQLite package
    # belongs with the workflow that uses it, outside the std/durable API.
    start = next(i for i, p in enumerate(pages) if p["part"] == "Guides")
    pages[start:start] = builtin_pages(prose.pop("builtins"), modules.pop("builtins"), inline)
    prose["std/durable"].extend(["", *prose.pop("gale/sqlite")])
    sqlite = modules.pop("gale/sqlite")
    lessons = []
    extra = []
    index = []
    listed = set()
    for group, entries in catalog.items():
        index.extend(["### " + group, ""])
        for name, summary in entries.items():
            module = "std/" + name
            if module in listed:
                raise ValueError(f"Duplicate catalog entry: {module}")
            listed.add(module)
            title = titles.get(name, name.capitalize())
            page = tutorials.pop(title, None)
            if not page:
                page = {"name": title, "part": "Standard Libraries", "lines": []}
                extra.append(page)
            target = "#" + fragment(title)
            inline.chapter_links["std.md#" + fragment(module)] = target
            lines = [*page["lines"], "", *prose[module]]
            page.update(module=module, symbols=modules[module], lines=[])
            item = f"- [{module}]({target}): {summary}"
            if any(line.strip() for line in lines):
                guide_id = name + "-guide"
                lesson = {
                    "id": guide_id,
                    "name": title + " guide",
                    "parent": "Library Guide",
                    "part": "Reference",
                    "lines": [f"[View {module} API]({target})", "", *lines],
                }
                if name == "durable":
                    lesson["package"] = sqlite
                lessons.append(lesson)
                page["lines"] = [f"{summary} [Read the guide](#{guide_id})"]
                item += f" [Guide](#{guide_id})"
            index.append(item)
    if tutorials or listed != modules.keys():
        raise ValueError("Library catalog does not match the compiler or tutorials")
    guide = next(p for p in pages if p["name"] == "Library Guide")
    marker = guide["lines"].index("<!-- module-index -->")
    guide["lines"][marker : marker + 1] = index
    end = next(i for i, p in enumerate(pages) if p["part"] == "Reference")
    pages[end:end] = sorted(extra, key=lambda page: page["name"])
    position = pages.index(guide) + 1
    pages[position:position] = sorted(lessons, key=lambda page: page["name"])


def parse(md: str, inline: Inline):
    pages = []
    part = None
    in_code = False
    for line in md.splitlines():
        if line.startswith("```"):
            in_code = not in_code
        if not in_code and line.startswith("# "):
            part = line[2:]
        elif not in_code and line.startswith("## "):
            pages.append({"name": line[3:], "part": part, "lines": []})
        elif pages:
            pages[-1]["lines"].append(line)

    add_libraries(pages, inline)
    # Resolve links before rendering so the offline copy also supports forward links.
    for page in pages:
        key = page.get("id", fragment(page["name"]))
        page["id"] = key
        inline.chapter_links["#" + key] = "#" + key
        for line in page["lines"]:
            if line.startswith("### "):
                heading = line[4:]
                target = f"#{key}--{slug(heading)}"
                prefix = "#" + fragment(heading)
                inline.chapter_links.setdefault(prefix, target)
                inline.chapter_links["handbook.md" + prefix] = target
    for page in pages:
        page["html"] = render_blocks(page["lines"], inline)
    return pages


SITE = "https://gale.i10e.co"
REPO = "https://github.com/i10e-co/gale"


def gale_version(release_tag=None):
    if release_tag is None:
        manifest = (HERE.parent / "tools/glc/gale.toml").read_text()
        release_tag = re.search(r'^version\s*=\s*"([^"]+)"', manifest, re.M)[1]
    if not re.fullmatch(r"v?\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]+)?", release_tag):
        raise ValueError("Expected a release tag such as v0.1.0")
    return release_tag.removeprefix("v")


def install_for(version, repo=REPO):
    return f"curl -fsSL {repo}/releases/download/v{version}/install.sh | bash"


def agent_guide(version, repo=REPO):
    return (HERE / "site/llms.txt").read_text().format(version=version, command=install_for(version, repo))


def installation(version, command, inline, hosted):
    url = SITE + "/llms.txt"
    prompt = (
        f"Install Gale {version} for me using the instructions at {url}. "
        f"Verify that glc --version reports glc {version} and tell me how to run my first project."
    )
    guide = "../llms.txt" if hosted else url
    agent = render_blocks(["```Agent prompt", prompt, "```"], inline)
    manual = render_blocks(["```sh", command, "```"], inline)
    return f'''<div class="install">
<fieldset><legend>Install Gale {version}</legend>
<div class="choices"><label><input type="radio" name="install" value="agent" checked>With Agent</label>
<label><input type="radio" name="install" value="manual">Manual</label></div></fieldset>
<div class="agent"><p>Copy this prompt into your coding agent. It links to Gale’s <a href="{guide}">llms.txt</a> installation guide.</p>{agent}</div>
<div class="manual"><p>Run this command in your terminal:</p>{manual}</div>
</div>'''


def build(body_only: bool, install_command=None, repo="", release_tag=None) -> str:
    version = gale_version(release_tag)
    command = install_command or install_for(version, repo or REPO)
    md = (HERE / "handbook.md").read_text()
    md = re.sub(r"<!-- gale-install -->.*?<!-- /gale-install -->", "INSTALL_PANEL", md, flags=re.S)
    md = md.replace("glc X.Y.Z", f"glc {version}", 1)
    inline = Inline(plain_doc_links=body_only or bool(install_command), repo=repo)
    pages = parse(md, inline)
    panel = installation(version, command, inline, bool(repo))
    pages[0]["html"] = pages[0]["html"].replace("<p>INSTALL_PANEL</p>", panel)
    menu, articles, outlines, pagers = [], [], [], []
    part = None
    ids = set()
    for i, page in enumerate(pages):
        key, name = page["id"], html.escape(page["name"])
        if key in ids:
            raise ValueError(f"Duplicate chapter: {key}")
        ids.add(key)
        if page["part"] != part:
            part = page["part"]
            menu.append(f'<div class="group">{html.escape(part)}</div>')
        child = ' class="child"' if page.get("parent") else ""
        link = f'<a{child} href="#{key}">{name}</a>'
        if i + 1 < len(pages) and pages[i + 1].get("parent") == page["name"]:
            menu.append(f"<details><summary>{link}</summary>")
        else:
            menu.append(link)
        if child and (i + 1 == len(pages) or not pages[i + 1].get("parent")):
            menu.append("</details>")
        sections = []

        def heading(slug, title):
            prefix = "built-ins" if page.get("parent") == "Built-ins" and slug.endswith("-members") else key
            anchor = f"{prefix}--{slug}"
            if anchor in ids:
                raise ValueError(f"Duplicate heading: {anchor}")
            ids.add(anchor)
            sections.append(f'<a href="#{anchor}">{title}</a>')
            return f'<h2 id="{anchor}">{title}</h2>'

        pattern = r'<h3 data-anchor="([^"]+)">(.*?)</h3>'
        content = re.sub(pattern, lambda m: heading(m[1], m[2]), page["html"])
        if "package" in page:
            content += declarations(page["package"], inline, heading, sections, "gale/sqlite")
        if "symbols" in page:
            content += declarations(page["symbols"], inline, heading, sections)
        label = page.get("module", part)
        eyebrow = f'<div class="eyebrow">{html.escape(label)}</div>' if label else ""
        if page.get("parent"):
            parent = page["parent"]
            eyebrow = f'<a class="eyebrow" href="#{fragment(parent)}">{html.escape(parent)}</a>'
        articles.append(f'<article id="{key}">{eyebrow}<h1 tabindex="-1">{name}</h1>{content}</article>')
        outlines.append(f'<div data-page="{key}">{"".join(sections)}</div>')
        links = []
        for j, label in [(i - 1, "Previous"), (i + 1, "Next")]:
            if 0 <= j < len(pages):
                dest = pages[j]
                links.append(
                    f'<a class="{label.lower()}" href="#{dest["id"]}"><span><small>{label}</small>'
                    f"{html.escape(dest['name'])}</span></a>"
                )
        pagers.append(f'<div data-page="{key}">{"".join(links)}</div>')

    site = HERE / "site"
    source = f'<a class="source" href="{repo}">GitHub ↗</a>' if repo else ""
    body = (
        (site / "layout.html")
        .read_text()
        .format(
            source=source,
            logo=(BRAND / "horizontal-blue-transparent.svg").read_text().replace("#1D5BB8", "currentColor"),
            menu="".join(menu),
            articles="\n".join(articles),
            outlines="".join(outlines),
            pagers="".join(pagers),
        )
    )
    css = (BRAND / "palette.css").read_text() + (site / "handbook.css").read_text()
    body = f"<style>{css}</style>\n{body}<script>{(site / 'handbook.js').read_text()}</script>"
    if body_only:
        return body
    assets = ""
    if repo:
        assets = (
            '<link rel="stylesheet" href="../brand/fonts.css">\n'
            '<link rel="apple-touch-icon" href="../brand/app-icon-white-on-blue-180x180.png">\n'
            '<meta property="og:image" content="https://gale.i10e.co/brand/social-preview-sky-on-night-1200x630.png">\n'
        )
    icon = base64.b64encode((BRAND / "favicon-adaptive.svg").read_bytes()).decode("ascii")
    return (
        '<!doctype html>\n<html lang="en"><head><meta charset="utf-8">\n'
        '<meta name="viewport" content="width=device-width,initial-scale=1">\n'
        f"{assets}"
        f'<link rel="icon" href="data:image/svg+xml;base64,{icon}">\n'
        '<meta name="description" content="Learn Gale by building a command-line tool, from your first program '
        'to files, tests and native executables.">\n<title>Gale — The programming language</title></head>\n'
        f"<body>{body}</body></html>\n"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--body", type=Path)
    mode.add_argument("--pages", metavar="OWNER/REPO")
    parser.add_argument("--release-tag", help="latest published GitHub release, e.g. v0.1.0")
    args = parser.parse_args()
    out = args.body or HERE / "handbook.html"
    repo = ""
    if args.pages:
        if not re.fullmatch(r"[\w.-]+/[\w.-]+", args.pages):
            parser.error("--pages requires OWNER/REPO")
        repo = "https://github.com/" + args.pages
        out = HERE.parent / "target/site/docs/index.html"
        out.parent.mkdir(exist_ok=True, parents=True)
        (out.parent.parent / "llms.txt").write_text(agent_guide(gale_version(args.release_tag), repo))
    page = build(bool(args.body), repo=repo, release_tag=args.release_tag)
    out.write_text(page)
    print(f"wrote {out}")


if __name__ == "__main__":
    main()
