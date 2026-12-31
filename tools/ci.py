#!/usr/bin/env python3
"""Local and GitHub Actions checks. Run from anywhere in the Gale checkout."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
HEADER = re.compile(
    r"(?:build|chore|ci|docs|feat|fix|perf|refactor|revert|style|test)"
    r"(?:\([a-z0-9]+(?:[./_-][a-z0-9]+)*\))?!?: [a-z0-9][^\r\n]*"
)


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True)


def revision(ref):
    return git("rev-parse", "--verify", "--end-of-options", f"{ref}^{{commit}}").strip()


def baseline(event):
    # A PR checkout is the test merge. Compare it to the exact base used for
    # that merge, not to the PR's previous update or a moving branch tip.
    if "pull_request" in event:
        ref = event["pull_request"]["base"]["sha"]
    elif "merge_group" in event:
        ref = event["merge_group"]["base_sha"]
    elif event.get("before") and event["before"] != "0" * 40:
        ref = event["before"]
    else:
        # New branch, new tag or manual run. On the default branch itself
        # the fork point is HEAD, which would measure a revision against itself.
        default = event["repository"]["default_branch"]
        ref = git("merge-base", "HEAD", f"refs/remotes/origin/{default}").strip()
        if ref == revision("HEAD"):
            ref = "HEAD^"
    base = revision(ref)
    if base == revision("HEAD"):
        raise SystemExit("No distinct base revision to check")
    return base


def message_error(message):
    lines = message.split("\n")
    title = lines[0]
    if len(title) > 100:
        return "header longer than 100 characters"
    if not HEADER.fullmatch(title):
        return "expected type(scope): lowercase summary, e.g. fix(std/fs): close the file"
    if title != title.rstrip() or title.endswith(".") or "  " in title or not title.isprintable():
        return "use single spaces, no trailing whitespace or final period"
    if len(lines) > 1 and lines[1]:
        return "separate the header and body with a blank line"
    return None


def commits(base, pr=None):
    errors = []
    if pr is not None:
        error = message_error(pr["title"])
        if error:
            errors.append(f"PR title: {error}")
    # Exclude actual merges, not ordinary commits with a 'Merge' subject.
    head = revision(pr["head"]["sha"]) if pr else "HEAD"
    log = git("log", "--no-merges", "-z", "--format=%H%n%B", f"{base}..{head}" if base else head)
    entries = log.rstrip("\0").split("\0") if log else []
    for entry in entries:
        sha, message = entry.split("\n", 1)
        error = message_error(message)
        if error:
            errors.append(f"{sha[:12]}: {error}")
    if errors:
        raise SystemExit("\n".join(errors))
    print(f"PASS {len(entries)} non-merge commits since {base[:12] if base else 'repository creation'}")


def check(*args):
    subprocess.run(args, cwd=ROOT, check=True)


def style():
    check("cargo", "fmt", "--all", "--check")
    for crate in ("toolchain/backend/llvm", "editors/zed"):
        check("cargo", "fmt", "--manifest-path", f"{crate}/Cargo.toml", "--check")
    check("cargo", "clippy", "--workspace", "--locked", "--all-targets", "--features", "llvm", "--", "-D", "warnings")
    # Include new local files, but not ignored builds, intentional errors or
    # column-sensitive Tree-sitter highlight assertions.
    files = git(
        "ls-files",
        "--cached",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
        "*.gl",
        "*.py",
        ":!tests/syntax/reject/",
        ":!tests/check/reject/",
        ":!editors/tree-sitter/test/highlight/",
    ).split("\0")
    python = [f for f in files if f.endswith(".py") and (ROOT / f).is_file()]
    gale = [ROOT / f for f in files if f.endswith(".gl") and (ROOT / f).is_file()]
    if not python or not gale:
        raise SystemExit("Expected both Python and Gale sources")
    check("ruff", "check", "--no-cache", "--", *python)
    check("ruff", "format", "--check", "--no-cache", "--line-length", "120", "--", *python)
    check(
        "cargo",
        "build",
        "--locked",
        "--release",
        "-p",
        "glc",
        "--bins",
        "--features",
        "llvm",
        "--target-dir",
        "target",
    )
    check(ROOT / "target/release/glc", "fmt", "--check", *gale)
    print(f"PASS style: Rust, {len(python)} Python files, {len(gale)} Gale files")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("style")
    commands.add_parser("commits").add_argument("base", nargs="?", help="start of the commit range, exclusive")
    commands.add_parser("performance").add_argument("base", nargs="?", help="revision to benchmark against")
    args = parser.parse_args()
    if args.command == "style":
        style()
        return
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text()) if "GITHUB_EVENT_PATH" in os.environ else None
    if not args.base and not git("show", "-s", "--format=%P", "HEAD").strip():
        # No previous revision exists on the initial push or its release tag.
        if args.command == "commits":
            commits(None)
            check("git", "diff-tree", "--root", "--check", "HEAD")
        else:
            print("Initial commit: no performance baseline yet")
        return
    if args.base:
        base = revision(args.base)
    elif event is not None:
        base = baseline(event)
    else:
        base = revision("HEAD^")
    if args.command == "commits":
        commits(base, event.get("pull_request") if event else None)
        check("git", "diff", "--check", base, "HEAD")
    else:
        check(sys.executable, "-u", "bench/run.py", "--compare", base)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
