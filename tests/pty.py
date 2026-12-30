"""Unix PTY boundary: fd inheritance, relay termios and a live, reloadable RPC server."""

import argparse
import fcntl
import http.client
import json
import os
from pathlib import Path
import queue
import re
import resource
import select
import struct
import subprocess
import tempfile
import termios
import threading
import time


def compile_app(glc, backend, source, exe):
    compiler = glc.with_name("galec")
    subprocess.run([compiler, "build", source, "--backend", backend, "-o", exe], check=True, timeout=30)


def lifecycle(glc, backend, root):
    exe = root / "lifecycle"
    compile_app(glc, backend, "tests/pty_lifecycle.gl", exe)
    with open(os.devnull) as file:
        soft, _ = resource.getrlimit(resource.RLIMIT_NOFILE)
        high = fcntl.fcntl(file, fcntl.F_DUPFD, 4096 if soft > 4096 else 192)
        try:
            result = subprocess.run(
                [exe],
                pass_fds=(high,),
                env=dict(os.environ, PTY_TEST_FD=str(high), GALE_LEAKCHECK="1"),
                capture_output=True,
                timeout=30,
            )
            assert result.returncode == 0 and b"live allocations: 0" in result.stderr, result
        finally:
            os.close(high)
    print(f"{backend}: descriptor isolation, failed exec, reaping, last release and fd counts")


def relay(glc, backend, root):
    exe = root / "relay"
    compile_app(glc, backend, "docs/examples/pty_relay.gl", exe)
    master, slave = os.openpty()
    original = termios.tcgetattr(slave)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 25, 90, 0, 0))
    env = dict(os.environ, PS1="GALE>", ENV="", GALE_LEAKCHECK="1")
    child = subprocess.Popen([exe], stdin=slave, stdout=slave, stderr=slave, env=env)

    def expect(marker):
        output = b""
        end = time.monotonic() + 6
        while marker not in output:
            assert time.monotonic() < end, (marker, output)
            if select.select([master], [], [], 0.1)[0]:
                output += os.read(master, 8192)

    try:
        expect(b"GALE>")
        os.write(master, b"stty -echo\r")
        expect(b"GALE>")
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 42, 105, 0, 0))
        time.sleep(0.15)
        os.write(master, b"stty size; sh -c 'printf running; exec sleep 10'\r")
        expect(b"42 105")
        time.sleep(0.2)
        os.write(master, b"\x03")
        expect(b"GALE>")
        os.write(master, b"printf alive\r")
        expect(b"alive")
        os.write(master, b"exit 0\r")
        expect(b"live allocations: 0")
        assert child.wait(timeout=5) == 0
        assert termios.tcgetattr(slave) == original
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=5)
        os.close(master)
        os.close(slave)
    print(f"{backend}: raw relay, resize, foreground Ctrl+C, shell survival and host termios restoration")


def service(glc, backend, root):
    source = root / "main.gl"
    original = Path("tests/pty_service.gl").read_text()
    source.write_text(original)
    (root / "gale.toml").write_text('[package]\nname="terminal"\nversion="1.0.0"\nentry="main.gl"\n')
    args = [glc, "dev", "--backend", backend]
    child = subprocess.Popen(
        args, cwd=root, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
    )
    lines = queue.Queue()

    def drain():
        for line in child.stdout:
            lines.put(line.strip())
        lines.put(None)

    threading.Thread(target=drain, daemon=True).start()

    def expect(pattern):
        seen = []
        while True:
            try:
                line = lines.get(timeout=20)
            except queue.Empty:
                raise TimeoutError((pattern, seen)) from None
            assert line is not None, (pattern, seen)
            seen.append(line)
            found = re.search(pattern, line)
            if found:
                return found

    try:
        port, pid = expect(r"ready:\{127.0.0.1:(\d+)\}:(\d+)").groups()

        def probe(cols, revision):
            conn = http.client.HTTPConnection("127.0.0.1", int(port), timeout=3)
            try:
                headers = {"Authorization": "Bearer demo", "Content-Type": "application/json"}
                conn.request("POST", "/rpc/probe", json.dumps(cols), headers)
                reply = conn.getresponse()
                assert reply.status == 200, reply.read()
                assert json.loads(reply.read()) == f"{revision}:{pid}:{cols}"
            finally:
                conn.close()

        probe(81, "original")
        source.write_text(original.replace('return "original"', 'return "updated"'))
        expect("hot reload pid=")
        probe(82, "updated")
        source.write_text(original.replace('return "original"', "return false +"))
        expect("keeping last good generation")
        probe(83, "updated")
        child.stdin.write("stop\n")
        child.stdin.flush()
        expect("clean")
        print(f"{backend}: RPC and PTY PID {pid} survived hot edit + invalid edit; child drained and reaped")
    finally:
        if child.poll() is None:
            child.terminate()
        child.wait(timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("glc", type=Path)
    parser.add_argument("--backend", choices=["native", "llvm"], required=True)
    opts = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        for check in [lifecycle, relay, service]:
            check(opts.glc.resolve(), opts.backend, Path(tmp))
