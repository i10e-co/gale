"""From the repository root: python3 tests/assets.py target/debug/galec"""

from pathlib import Path
from subprocess import run
import sys
import tempfile


MAIN = """import { assets } from "./site"
import { findAsset, serveDirectory } from "std/assets"
import { Request } from "std/server"
import { cancellationToken } from "std/task"
import { readOptional } from "std/fs"
import { args } from "std/process"

function request(path: string): Request {
  return { method: "GET", path, query: "", headers: [], body: "", token: cancellationToken(), disconnected: () => false }
}

export function main(): void {
  const files = assets()
  const path = args()[0]
  const file = findAsset(files, path)
  if (file == null) panic("missing asset")
  assert(file.body.length == 256)
  for (let i = 0; i < 256; i++) assert(file.body.byteAt(i) == u8(i))
  if (args().length > 1) {
    assert(findAsset(files, "/.secret") == null)
    const root = args()[1]
    assert(serveDirectory(request(path), root, false).body == file.body)
    for (const invalid of ["/link", "/linked/sub", "/%2e%2e/sub", "/.secret"]) {
      assert(serveDirectory(request(invalid), root, false).status == 404)
    }
    assert(serveDirectory(request("/page"), root, true).body == readOptional(root + "/index.html").data)
  }
}
"""


def test(compiler, work):
    tool = work / "embed"
    run([compiler, "build", "tools/embed.gl", "-o", tool], check=True)
    main = work / "main.gl"
    main.write_text(MAIN)
    public = work / "public"
    nested = public / "nested"
    nested.mkdir(parents=True)
    binary = nested / 'a"b.bin'
    binary.write_bytes(bytes(range(256)))
    (public / "index.html").write_text("original")
    (public / ".secret").write_text("hidden")
    module = work / "site.gl"
    app = work / "app"
    run([tool, binary, module], check=True)
    run([compiler, "run", main, "--", "/a%22b.bin"], check=True)
    run([tool, public, module], check=True)
    first = module.read_bytes()
    run([tool, public, module], check=True)
    assert module.read_bytes() == first
    run([compiler, "build", main, "-o", app], check=True)
    (work / "sub").write_text("private")
    (public / "link").symlink_to(work / "sub")
    (public / "linked").symlink_to(work)
    assert run([tool, public, module], capture_output=True).returncode != 0
    assert module.read_bytes() == first
    url = "/nested/a%22b.bin"
    run([app, url, public], check=True)
    (public / "index.html").write_text("changed")
    run([app, url, public], check=True)
    binary.unlink()
    module.unlink()
    run([app, url], check=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        test(sys.argv[1], Path(directory))
