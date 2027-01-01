"""Verify a downloaded, unpacked artifact before promotion or reviewed rollback."""

import argparse
import hashlib
import json
from pathlib import Path


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify(site, revision, expected):
    manifest = site / "site-manifest.json"
    if site.is_symlink() or any(p.is_symlink() for p in site.rglob("*")):
        raise ValueError("symlinks are not allowed")
    if digest(manifest) != expected:
        raise ValueError("unexpected manifest digest")
    data = json.loads(manifest.read_bytes())
    files = {p.relative_to(site).as_posix(): digest(p) for p in site.rglob("*") if p.is_file() and p != manifest}
    if data["revision"] != revision or files != data["files"]:
        raise ValueError("site revision or file digest mismatch")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("site", type=Path)
    parser.add_argument("revision")
    parser.add_argument("expected")
    verify(**vars(parser.parse_args()))
