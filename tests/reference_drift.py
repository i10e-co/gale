"""Slow release gate: independent compiler builds and an actual export rename."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def run(work, *args, success=True):
    result = subprocess.run(args, cwd=work, capture_output=True, text=True, timeout=240)
    if (result.returncode == 0) != success:
        raise AssertionError(f"{args}: {result.stderr[-3000:]}")
    return result.stdout


def replace(path, before, after):
    text = path.read_text()
    assert before in text
    path.write_text(text.replace(before, after))


def build(work):
    run(work, "cargo", "build", "--locked", "--release", "-p", "glc", "--bins", "--no-default-features")
    glc = work / "target/release/glc"
    output = subprocess.check_output(
        [glc, "api"], input=b'{"operation":"docs.snapshot","id":"snapshot","apiVersion":1}', cwd=work
    )
    assert str(work).encode() not in output
    return glc, json.loads(output)["result"]


def main():
    os.environ.pop("GALE_REVISION", None)
    os.environ.pop("CARGO_TARGET_DIR", None)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as tmp:
        for index in (1, 2):
            work = Path(tmp) / str(index)
            for name in ("toolchain", "std", "packages", "runtime", "tools/glc", "tools/lsp", "docs/reference"):
                shutil.copytree(ROOT / name, work / name, ignore=shutil.ignore_patterns("target"))
            for name in (
                "Cargo.toml",
                "Cargo.lock",
                "docs/build-reference.py",
                "docs/codecs.md",
                "docs/rpcDocs.md",
                "tests/run/derive_shapes.gl",
                "tests/run/derive_json.gl",
            ):
                (work / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(ROOT / name, work / name)
            if index == 1:
                _, first = build(work)
            else:
                replace(work / "docs/build-reference.py", "color:#272725", "color:#111111")
                glc, second = build(work)
                assert first == second
        # Rename the public function and its internal callers, not the reviewed example.
        for name in ("std/utf8.gl", "toolchain/frontend/check/src/reference.rs"):
            replace(work / name, "decodeAt", "scalarAt")
        for path in (work / "tools").rglob("*.gl"):
            if "decodeAt" in path.read_text():
                replace(path, "decodeAt", "scalarAt")
        replace(work / "docs/reference/usage.toml", "decodeAt =", "scalarAt =")
        _, changed = build(work)
        assert changed["snapshotId"] != first["snapshotId"]
        stale = json.loads(run(work, glc, "doc", "std/text.decodeAt", "--format", "json", success=False))
        assert stale["error"]["code"] == "not_found"
        run(work, glc, "doc", "--test", success=False)
        replace(work / "docs/reference/scalars.gl", "decodeAt", "scalarAt")
        replace(work / "docs/reference/usage.toml", "text.decodeAt", "text.scalarAt")
        test = work / "toolchain/language-server/src/analysis/tests.rs"
        for old, new in [("readFile", "scalarAt"), ("readF<|>ile", "scal<|>arAt"), ("std/io", "std/text")]:
            replace(test, old, new)
        _, fixed = build(work)
        run(
            work,
            "cargo",
            "test",
            "--locked",
            "--release",
            "-p",
            "language-server",
            "--no-default-features",
            "--lib",
            "imported_reference",
        )
        run(work, "python3", "docs/build-reference.py", "--test", "--out", "bundle", success=False)
        run(work, "python3", "docs/build-reference.py", "--update-tables", "--test", "--out", "bundle")
        lookup = json.loads(run(work, glc, "doc", "std/text.scalarAt", "--format", "json"))
        symbol = lookup["result"]["items"][0]
        assert symbol in json.loads((work / "bundle/std/text/api.json").read_bytes())["symbols"]
        assert lookup["snapshotId"] == fixed["snapshotId"]
        assert 'id="scalarAt"' in (work / "bundle/std/text/index.html").read_text()
        assert not any(m["path"].startswith("<") for m in fixed["modules"])
        print("PASS: independent builds, CSS independence, export rename, stale example, CLI/editor/page parity")


if __name__ == "__main__":
    main()
