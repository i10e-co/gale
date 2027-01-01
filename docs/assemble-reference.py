"""Assemble verified documentation into a disposable, unpublished Pages staging tree."""

import argparse
import hashlib
import json
import re
import shutil
from pathlib import Path


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify_bundle(root, revision):
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise ValueError("expected full revision")
    manifest = json.loads((root / "bundle.json").read_bytes())
    if manifest["revision"] != revision:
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


def assemble(site, reference, revision, tag):
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag):
        raise ValueError("expected pinned installer tag")
    verify_bundle(reference, revision)
    docs = site / "docs"
    page = docs / "index.html"
    if (site / "handbook").exists() or set(docs.iterdir()) != {page} or (reference / "index.html").exists():
        raise ValueError("refusing to mix bundles in an existing tree")
    content = page.read_text()
    if (
        f"/releases/download/{tag}/install.sh" not in content
        or f"/releases/download/{tag}" not in (site / "install.sh").read_text()
    ):
        raise ValueError("wrong installer")
    anchor = '<div class="group">Standard Libraries</div>'
    if anchor not in content:
        raise ValueError("missing standard library navigation")
    shutil.copytree(reference, docs, dirs_exist_ok=True)
    page.write_text(content.replace(anchor, anchor + '<a href="std/">API Reference</a>', 1))
    home = site / "index.html"
    home.write_text(home.read_text().replace('href="./docs/#library-guide"', 'href="./docs/std/"'))
    files = {p.relative_to(site).as_posix(): digest(p) for p in site.rglob("*") if p.is_file()}
    (site / "site-manifest.json").write_text(json.dumps({"revision": revision, "files": files}, sort_keys=True))
    print(digest(site / "site-manifest.json"))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--site", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--tag", required=True)
    assemble(**vars(parser.parse_args()))


if __name__ == "__main__":
    main()
