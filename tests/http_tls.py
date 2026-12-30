"""Offline TLS test for Secure Transport (macOS) and OpenSSL (Linux). From the repository root:

galec build tests/http_tls.gl --backend llvm --release -o target/http_tls
python3 tests/http_tls.py target/http_tls
"""

from http.client import parse_headers
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import tempfile


REJECTED = b"rejected\n"


def certificates():
    def openssl(*args):
        subprocess.run(["openssl", *args], check=True, capture_output=True)

    openssl(
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=Gale test CA",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
    )
    openssl(
        "req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=localhost", "-keyout", "server.key", "-out", "server.csr"
    )
    # All leaves share the key and CN. Only the SAN and EKU should decide
    # which identities this CA may authenticate as a TLS server.
    for serial, (name, san, purpose) in enumerate(
        [
            ("dns", "DNS:localhost,DNS:127.0.0.1,DNS:127.1", "serverAuth"),
            ("wrong", "DNS:other.invalid", "serverAuth"),
            ("ip", "IP:127.0.0.1,IP:::1", "serverAuth"),
            ("wrong_ip", "IP:127.0.0.2,IP:::2", "serverAuth"),
            ("cn_only", None, "serverAuth"),
            ("client", "DNS:localhost", "clientAuth"),
        ],
        1,
    ):
        names = f"subjectAltName={san}\n" if san else ""
        Path("extensions").write_text(f"{names}extendedKeyUsage={purpose}\n")
        openssl(
            "x509",
            "-req",
            "-in",
            "server.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-set_serial",
            str(serial),
            "-days",
            "1",
            "-extfile",
            "extensions",
            "-out",
            name + ".pem",
        )


def darwin_test_roots():
    # Secure Transport doesn't use SSL_CERT_FILE. Set the one private root on
    # the child's SSL contexts, not on a keychain or in host trust settings.
    # Leave the handshake, peer policy and trust evaluation entirely real.
    der = ssl.PEM_cert_to_DER_cert(Path("ca.pem").read_text())
    source = r"""
#include <Security/Security.h>
#include <stdlib.h>

static SSLContextRef test_context(CFAllocatorRef alloc, SSLProtocolSide side, SSLConnectionType kind) {
    static const UInt8 der[] = { CA_BYTES };
    SSLContextRef ctx = SSLCreateContext(alloc, side, kind);
    CFDataRef data = CFDataCreate(NULL, der, sizeof(der));
    if (!ctx || !data) abort();
    SecCertificateRef ca = SecCertificateCreateWithData(NULL, data);
    if (!ca) abort();
    const void *values[] = { ca };
    CFArrayRef roots = CFArrayCreate(NULL, values, 1, &kCFTypeArrayCallBacks);
    if (!roots || SSLSetTrustedRoots(ctx, roots, true) != errSecSuccess) abort();
    CFRelease(roots);
    CFRelease(ca);
    CFRelease(data);
    return ctx;
}

__attribute__((used, section("__DATA,__interpose")))
static const struct { const void *replacement, *original; } test_roots = { test_context, SSLCreateContext };
"""
    subprocess.run(
        [
            "xcrun",
            "clang",
            "-dynamiclib",
            "-Wno-deprecated-declarations",
            "-framework",
            "Security",
            "-framework",
            "CoreFoundation",
            "-x",
            "c",
            "-",
            "-o",
            "roots.dylib",
        ],
        check=True,
        input=source.replace("CA_BYTES", ",".join(map(str, der))),
        text=True,
    )


def check(client, cert, host, expected, *, trust=True, close=None):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert + ".pem", "server.key")
    if host == "127.0.0.1":
        ctx.maximum_version = ssl.TLSVersion.TLSv1_2
    sni = []
    ctx.set_servername_callback(lambda sock, name, context: sni.append(name))
    # Trust the ephemeral root only in the child, never install it system-wide.
    env = dict(os.environ, GALE_LEAKCHECK="1", https_proxy="http://127.0.0.1:1", no_proxy="")
    if sys.platform == "darwin":
        env.pop("DYLD_INSERT_LIBRARIES", None)
        if trust:
            env["DYLD_INSERT_LIBRARIES"] = str(Path("roots.dylib").resolve())
    else:
        env.update(SSL_CERT_FILE="ca.pem" if trust else "absent.pem", SSL_CERT_DIR="empty")
    v6 = host.startswith("[")
    with socket.socket(socket.AF_INET6 if v6 else socket.AF_INET) as listener:
        listener.bind(("::1" if v6 else "127.0.0.1", 0))
        listener.listen()
        listener.settimeout(6)
        authority = f"{host}:{listener.getsockname()[1]}"
        command = [client, f"https://{authority}/item"]
        if expected == REJECTED:
            command.append("reject")
        with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            raw, _ = listener.accept()
            raw.settimeout(6)
            with raw:
                try:
                    tls = ctx.wrap_socket(raw, server_side=True)
                except (ssl.SSLError, ConnectionResetError):
                    if expected != REJECTED:
                        raise
                else:
                    with tls:
                        assert expected != REJECTED, ("unverified TLS handshake succeeded", cert, host)
                        with tls.makefile("rb") as request:
                            assert request.readline() == b"POST /item HTTP/1.1\r\n"
                            assert parse_headers(request).get_all("Host") == [authority]
                            assert request.read(3 * 65536) == b"a\0b" * 65536
                        if close is None:
                            tls.sendall(b"HTTP/1.1 202 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nx")
                            tls.sendall(b"\0\r\n1\r\ny\r\n0\r\n\r\n")
                        else:
                            tls.sendall(b"HTTP/1.0 202 OK\r\n\r\nx\0y")
                            if close:
                                tls.unwrap().close()  # authenticated close_notify, not raw EOF
            out, err = proc.communicate(timeout=7)
            assert proc.returncode == 0 and out == expected and err == b"live allocations: 0\n", (cert, host, out, err)
            assert sni == (["localhost"] if host == "localhost" else [None]), (cert, host, sni)


if __name__ == "__main__":
    client = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        os.chdir(tmp)
        Path("empty").mkdir()
        certificates()
        if sys.platform == "darwin":
            darwin_test_roots()
        check(client, "dns", "localhost", REJECTED, trust=False)
        check(client, "ip", "127.0.0.1", REJECTED, trust=False)
        for cert in ("wrong", "ip", "cn_only", "client"):
            check(client, cert, "localhost", REJECTED)
        for host in ("127.0.0.1", "127.1"):
            check(client, "dns", host, REJECTED)  # numeric dNSName is not an IP SAN
            check(client, "wrong_ip", host, REJECTED)
            check(client, "ip", host, b"ok\n")
        if socket.has_ipv6:
            check(client, "wrong_ip", "[::1]", REJECTED)
            check(client, "ip", "[::1]", b"ok\n")
            check(client, "ip", "[0:0:0:0:0:0:0:1]", b"ok\n")
        check(client, "dns", "localhost", b"ok\n")
        check(client, "dns", "localhost", b"ok\n", close=True)
        check(client, "dns", "localhost", b"HTTP receive failed\n", close=False)
    print("ok")
