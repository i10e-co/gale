"""Offline TLS streaming and reuse. Run python3 tests/http_stream_secure.py <compiled http_stream_secure.gl>."""

from http.client import parse_headers
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import tempfile

from http_tls import certificates, darwin_test_roots


def check(client):
    certificates()
    env = dict(os.environ, GALE_LEAKCHECK="1")
    if sys.platform == "darwin":
        darwin_test_roots()
        env["DYLD_INSERT_LIBRARIES"] = str(Path("roots.dylib").resolve())
    else:
        Path("empty").mkdir()
        env.update(SSL_CERT_FILE="ca.pem", SSL_CERT_DIR="empty")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("ip.pem", "server.key")
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(6)
        url = f"https://127.0.0.1:{listener.getsockname()[1]}/"
        with subprocess.Popen([client, url], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            raw, _ = listener.accept()
            raw.settimeout(6)
            with context.wrap_socket(raw, server_side=True) as tls, tls.makefile("rb") as requests:
                assert requests.readline() == b"POST / HTTP/1.1\r\n"
                fields = parse_headers(requests)
                assert fields.get_all("Transfer-Encoding") == ["chunked"] and "Content-Length" not in fields
                assert requests.read(13) == b"3\r\na\0b\r\n0\r\n\r\n"
                tls.sendall(b"HTTP/1.1 202 Accepted\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nx")
                assert proc.stdout.readline() == b"first\n"
                tls.sendall(b"\0\r\n0\r\nX-End: ok\r\n\r\n")
                # The second POST must arrive over this same authenticated TLS session.
                assert requests.readline() == b"POST / HTTP/1.1\r\n"
                assert parse_headers(requests).get_all("Content-Length") == ["0"]
                tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            out, err = proc.communicate(timeout=7)
            assert proc.returncode == 0 and out == b"ok\n" and err == b"live allocations: 0\n", (out, err)


if __name__ == "__main__":
    client = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        os.chdir(tmp)
        check(client)
    print("ok")
