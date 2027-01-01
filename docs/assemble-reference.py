"""Assemble verified documentation into a disposable, unpublished Pages staging tree."""

import argparse
import hashlib
import json
import re
import shutil
from pathlib import Path


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify_bundle(root, revision, version=None):
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise ValueError("expected full revision")
    manifest = json.loads((root / "bundle.json").read_bytes())
    if manifest["revision"] != revision or (version and manifest["compilerVersion"] != version):
        raise ValueError("reference revision or compiler mismatch")
    if root.is_symlink() or any(p.is_symlink() for p in root.rglob("*")):
        raise ValueError("symlinks in bundle")
    files = {
        p.relative_to(root).as_posix(): digest(p) for p in root.rglob("*") if p.is_file() and p != root / "bundle.json"
    }
    if files != manifest["files"]:
        raise ValueError("bundle digest mismatch")
    snapshot = json.loads((root / "api.json").read_bytes())
    if any(snapshot[k] != manifest[k] for k in ("revision", "target", "snapshotId", "compilerVersion")):
        raise ValueError("snapshot metadata mismatch")
    if not (root / "std/index.html").is_file():
        raise ValueError("missing module index")
    return manifest


def assemble(site, development, revision, tag, stable=None, stable_revision=None):
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag):
        raise ValueError("expected pinned stable tag")
    main = verify_bundle(development, revision)
    if not re.fullmatch(r"[a-z0-9_-]+", main["target"]):
        raise ValueError("invalid target")
    docs = site / "docs"
    handbook = (docs / "index.html").read_text()
    if f"/releases/download/{tag}/install.sh" not in handbook:
        raise ValueError("handbook installer does not match stable release")
    if not (site / "install.sh").is_file() or f"/releases/download/{tag}" not in (site / "install.sh").read_text():
        raise ValueError("wrong installer")
    if set(docs.iterdir()) != {docs / "index.html"}:
        raise ValueError("refusing to mix bundles in an existing tree")
    if stable is None:
        if tag != "v0.1.5" or stable_revision is not None:
            raise ValueError("no verified stable reference for this release")
        availability = "This release predates the generated API reference."
    else:
        if not stable_revision or stable.resolve() == development.resolve():
            raise ValueError("a separate pinned stable build is required")
        verify_bundle(stable, stable_revision, tag[1:])
        availability = '<a href="std/">Standard library reference</a>'
        shutil.copytree(stable, docs, dirs_exist_ok=True)
    versioned = docs / tag
    if stable is not None:
        shutil.copytree(stable, versioned)
    else:
        versioned.mkdir()
    shutil.copytree(development, docs / "next")
    for root, prefix in ((docs, ""), (versioned, "../")):
        page = handbook.replace('href="../brand/', f'href="{prefix}../brand/').replace(
            'href="../llms.txt"', f'href="{prefix}../llms.txt"'
        )
        links = f'<p>Stable {tag} · {availability} <a href="{prefix}next/std/">Development reference</a></p>'
        if '<main id="reader"' not in page or "<article " not in page:
            raise ValueError("unexpected handbook layout")
        page = re.sub(r"(<article [^>]*>)", lambda m: m[1] + links, page, count=1)
        (root / "index.html").write_text(page)
    # Navigation is host-specific, not part of the immutable API. Keep each
    # bundle byte-identical; expose only targets actually built for a version.
    selector = docs / "versions"
    selector.mkdir()
    links = [f'<a href="../next/std/">Development · {main["target"]}</a>']
    if stable is not None:
        stable_target = verify_bundle(stable, stable_revision, tag[1:])["target"]
        if not re.fullmatch(r"[a-z0-9_-]+", stable_target):
            raise ValueError("invalid target")
        links.insert(0, f'<a href="../{tag}/std/">{tag} · {stable_target}</a>')
    else:
        links.insert(0, f'<a href="../{tag}/">{tag} · handbook only</a>')
    (selector / "index.html").write_text(
        '<!doctype html><meta charset="utf-8"><title>Gale versions</title><h1>Version and target</h1>'
        + "<p>".join(links)
    )
    home = site / "index.html"
    if home.is_file():
        destination = "./docs/std/" if stable else "./docs/next/std/"
        home.write_text(home.read_text().replace('href="./handbook/#library-guide"', f'href="{destination}"'))
    targets = {
        "stable": {"tag": tag, "revision": stable_revision, "reference": stable is not None},
        "next": {"revision": revision, "target": main["target"], "snapshotId": main["snapshotId"]},
    }
    (docs / "versions.json").write_text(json.dumps(targets, sort_keys=True))
    files = {p.relative_to(site).as_posix(): digest(p) for p in site.rglob("*") if p.is_file()}
    (site / "site-manifest.json").write_text(json.dumps({"revision": revision, "files": files}, sort_keys=True))
    print(digest(site / "site-manifest.json"))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--site", type=Path, required=True)
    parser.add_argument("--development", type=Path, required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--stable", type=Path)
    parser.add_argument("--stable-revision")
    assemble(**vars(parser.parse_args()))


if __name__ == "__main__":
    main()
