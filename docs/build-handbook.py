#!/usr/bin/env python3
"""Builds docs/handbook.html from docs/handbook.md.

The Markdown file is the source. This script turns it into one
self-contained HTML page with one view for each chapter, a contents
menu, search, syntax colors for Gale code and copy buttons.

    python3 docs/build-handbook.py            # writes docs/handbook.html
    python3 docs/build-handbook.py --pages OWNER/REPO  # writes target/site/index.html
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
                out.append(self.links(html.escape(p, quote=False)))
        return "".join(out)

    def links(self, text: str) -> str:
        def repl(m):
            label, url = m.group(1), m.group(2)
            if url.startswith("#"):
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


def parse(md: str, inline: Inline):
    """Split the handbook into chapters grouped by part."""
    lines = md.split("\n")
    chapters = []
    part = None
    current = None
    in_code = False
    for line in lines:
        if line.startswith("```"):
            in_code = not in_code
        if not in_code and line.startswith("# "):
            text = line[2:].strip()
            if text.startswith("Part"):
                part = re.sub(r"^Part \d+\.\s*", "", text)
                current = None
            continue
        if not in_code and line.startswith("## "):
            text = line[3:].strip()
            m = re.match(r"^(\d+)\.\s*(.*)", text)
            number, name = (m.group(1), m.group(2)) if m else ("", text)
            current = {"number": number, "name": name, "part": part, "lines": []}
            chapters.append(current)
            continue
        if current:
            current["lines"].append(line)
    # Markdown links include the chapter number and full name. Keep short
    # reader URLs and resolve forward references before rendering any pages.
    for c in chapters:
        c["id"] = slug(c["name"])
        name = re.sub(r"[^a-z0-9 -]", "", c["name"].lower()).replace(" ", "-")
        inline.chapter_links[f"#{c['number']}-{name}"] = "#" + c["id"]
    # Markdown fragment links use heading slugs. The reader prefixes them with the chapter ID.
    for c in chapters:
        for line in c["lines"]:
            if line.startswith("### "):
                heading = line[4:]
                inline.chapter_links["#" + slug(heading, None)] = f"#{c['id']}--{slug(heading)}"
    for c in chapters:
        c["html"] = render_blocks(c["lines"], inline)
    return chapters


def build(body_only: bool, install_command=None, repo="", release_tag=None, source_path=HERE / "handbook.md") -> str:
    md = source_path.read_text()
    before, install = md.split("<!-- gale-install -->\n")
    instructions, after = install.split("<!-- /gale-install -->")
    if install_command:
        instructions = f"```sh\n{install_command}\n```\n"
    elif repo:
        instructions = re.sub(r"https://github.com/[^/]+/[^/]+/releases/", repo + "/releases/", instructions)
    if release_tag is not None:
        if not re.fullmatch(r"v?\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]+)?", release_tag):
            raise ValueError("Expected a release tag such as v0.1.0")
        version = release_tag.removeprefix("v")
    else:
        # Offline and distribution copies describe the matching source build.
        manifest = (HERE.parent / "tools/glc/gale.toml").read_text()
        version = re.search(r'^version\s*=\s*"([^"]+)"', manifest, re.M)[1]
    after = after.replace("glc X.Y.Z", f"glc {version}", 1)
    inline = Inline(plain_doc_links=body_only or bool(install_command), repo=repo)
    pages = parse(before + instructions + after, inline)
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
        menu.append(f'<a href="#{key}">{name}</a>')
        sections = []

        def heading(match):
            anchor = f"{key}--{match[1]}"
            if anchor in ids:
                raise ValueError(f"Duplicate heading: {anchor}")
            ids.add(anchor)
            sections.append(f'<a href="#{anchor}">{match[2]}</a>')
            return f'<h2 id="{anchor}">{match[2]}</h2>'

        content = re.sub(r'<h3 data-anchor="([^"]+)">(.*?)</h3>', heading, page["html"])
        eyebrow = f"{html.escape(part)} &nbsp; / &nbsp; {int(page['number']):02}"
        articles.append(
            f'<article id="{key}"><div class="eyebrow">{eyebrow}</div><h1 tabindex="-1">{name}</h1>{content}</article>'
        )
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
    mode.add_argument("--release-docs", type=Path, help="render verified release Markdown for the hosted docs")
    parser.add_argument("--release-tag", help="latest published GitHub release, e.g. v0.1.0")
    args = parser.parse_args()
    out = args.body or HERE / "handbook.html"
    repo = ""
    if args.pages:
        if not re.fullmatch(r"[\w.-]+/[\w.-]+", args.pages):
            parser.error("--pages requires OWNER/REPO")
        repo = "https://github.com/" + args.pages
        out = HERE.parent / "target/site/index.html"
        out.parent.mkdir(exist_ok=True, parents=True)
    if args.release_docs:
        if not args.release_tag:
            parser.error("--release-docs requires --release-tag")
        out = HERE.parent / "target/site/docs/index.html"
        out.parent.mkdir(exist_ok=True, parents=True)
        repo = "https://github.com/i10e-co/gale"
        command = f"curl -fsSL {repo}/releases/download/{args.release_tag}/install.sh | bash"
        page = build(False, command, repo, args.release_tag, args.release_docs)
    else:
        page = build(bool(args.body), repo=repo, release_tag=args.release_tag)
    out.write_text(page)
    print(f"wrote {out}")


if __name__ == "__main__":
    main()
