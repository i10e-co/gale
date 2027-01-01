"""Live native-code replacement, ABI rejection, dependency watching and last-good recovery."""

import argparse
import os
from pathlib import Path
import queue
import re
import subprocess
import tempfile
import threading
import time


MAIN = """import { render, State } from "pkg/text"
import { print } from "std/io"
import { args, env } from "std/process"
import { sleepMs } from "std/time"

extern "C" { function getpid(): i32 }
export function main(): void {
  const prefix = env("DEV_TEST") ?? "missing"
  const display = (s: State) => prefix + "A" + render(s)
  let state: State = { n: 0 }
  unsafe { print(`boot:${getpid()}:${args().join("|")}`) }
  while (true) {
    state.n++
    print(display(state))
    sleepMs(30)
  }
}
"""

DEP = """export type State = { n: int }
export function render(s: State): string { return `old:${s.n}` }
"""


def test(glc, backend):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        app = root / "app"
        dep = root / "lib"
        app.mkdir()
        dep.mkdir()
        (app / "gale.toml").write_text(
            '[package]\nname="hot"\nversion="1.0.0"\nentry="main.gl"\n'
            '[dependencies]\ntext={path="../lib"}\n[tasks]\ndev=["unused-task"]\n'
        )
        (dep / "gale.toml").write_text('[package]\nname="text"\nversion="1.0.0"\nentry="text.gl"\nkind="lib"\n')
        # A task named dev is separate from the built-in command. Don't treat
        # source files as either entry overrides or application arguments.
        rejected = subprocess.run([glc, "dev", "main.gl"], cwd=app, capture_output=True, text=True, timeout=5)
        assert rejected.returncode != 0 and "entry in gale.toml" in rejected.stderr, rejected
        source = app / "main.gl"
        source.write_text(MAIN)
        lib = dep / "text.gl"
        lib.write_text(DEP)
        child = subprocess.Popen(
            [glc, "dev", "--backend", backend, "--", "extra arg", "--flag"],
            cwd=app,
            env=dict(os.environ, DEV_TEST="marker:"),
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        output = queue.Queue()
        boots = []

        def drain():
            for line in child.stdout:
                output.put(line.strip())
            output.put(None)

        threading.Thread(target=drain, daemon=True).start()

        def wait(pattern):
            deadline = time.monotonic() + 20
            recent = []
            while time.monotonic() < deadline:
                try:
                    line = output.get(timeout=max(0.1, deadline - time.monotonic()))
                except queue.Empty:
                    break
                if line is None:
                    break
                if line.startswith("boot:"):
                    boots.append(line)
                recent.append(line)
                found = re.search(pattern, line)
                if found:
                    return found
            raise AssertionError((pattern, recent[:12], recent[-8:]))

        try:
            pid = wait(r"boot:(\d+):extra arg\|--flag").group(1)
            wait(r"marker:Aold:3$")
            # The dependency is outside the application's source tree.
            lib.write_text(DEP.replace("old", "edited"))
            wait(f"hot reload pid={pid}")
            n = int(wait(r"marker:Aedited:(\d+)").group(1))
            assert n > 3
            lib.write_text(DEP.replace("return", "return false +"))
            wait("keeping last good generation")
            assert int(wait(r"marker:Aedited:(\d+)").group(1)) > n
            lib.write_text(DEP.replace("old", "recovered"))
            wait(f"hot reload pid={pid}")
            wait(r"marker:Arecovered:")
            # Existing closure and its captured string stay live across the patch.
            source.write_text(MAIN.replace('"A"', '"BB"'))
            wait(f"hot reload pid={pid}")
            assert int(wait(r"marker:BBrecovered:(\d+)").group(1)) > n
            assert len(boots) == 1
            # Only a field type changes; main and render signatures look unchanged.
            lib.write_text(DEP.replace("n: int", "n: i32"))
            wait("restart .*resetting state")
            new_pid = wait(r"boot:(\d+):extra arg\|--flag").group(1)
            assert new_pid != pid
            wait("marker:BBold:1$")
            assert len(boots) == 2
            print(f"{backend}: hot named + closure edits pid={pid}, last-good recovery, ABI restart pid={new_pid}")
        finally:
            child.terminate()
            child.wait(timeout=10)


def live_rpc(glc, backend):
    import http.client
    import json
    import shutil
    import socket

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for filename in ("models.gl", "main.gl"):
            shutil.copy(Path("docs/examples/crud") / filename, root)
        (root / "gale.toml").write_text('[package]\nname="notes"\nversion="1.0.0"\nentry="main.gl"\n')
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        env = dict(os.environ, NOTES_ADDRESS=f"127.0.0.1:{port}", NOTES_TOKEN="demo")
        app = subprocess.Popen([glc, "dev", "--backend", backend], cwd=root, env=env)

        def call(op, body):
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
            try:
                headers = {"Authorization": "Bearer demo", "Content-Type": "application/json"}
                conn.request("POST", f"/rpc/notes.{op}", json.dumps(body), headers)
                reply = conn.getresponse()
                assert reply.status in [200, 201], (reply.status, reply.read())
                return json.loads(reply.read())
            finally:
                conn.close()

        try:
            note = {"id": 1, "text": "stored"}
            for _ in range(300):
                assert app.poll() is None
                try:
                    assert call("create", note) == note
                    break
                except ConnectionRefusedError:
                    time.sleep(0.05)
            else:
                raise TimeoutError("dev server did not start")
            source = root / "main.gl"
            source.write_text(
                source.read_text().replace(
                    "if (note == null) return fail<Note>(missing)\n      return ok(note)",
                    "if (note == null) return fail<Note>(missing)\n      let out = note\n"
                    '      out.text += "-live"\n      return ok(out)',
                )
            )
            for _ in range(300):
                # Keep issuing calls while the compiler lowers and links the new generation.
                if call("read", {"id": 1})["text"] == "stored-live":
                    print(f"{backend}: updated captured HTTP handler with existing database")
                    break
                time.sleep(0.05)
            else:
                raise TimeoutError("no hot response")
        finally:
            app.terminate()
            app.wait(timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("glc", type=Path)
    parser.add_argument("--backend", choices=["native", "llvm"], required=True)
    options = parser.parse_args()
    test(options.glc.resolve(), options.backend)
    live_rpc(options.glc.resolve(), options.backend)
