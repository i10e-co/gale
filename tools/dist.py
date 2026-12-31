#!/usr/bin/env python3
"""Build one host kit. With --release-url, combine all four kits into a release installer."""

import argparse
import hashlib
import os
from pathlib import Path
import platform
import re
import runpy
import shutil
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
ASSETS = {f"gale-{os_name}-{cpu}.tar.gz" for os_name in ("macos", "linux") for cpu in ("arm64", "x64")}


def output(*args):
    return subprocess.check_output(args, text=True).strip()


def sha256(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def zig_import(path, dest, checksum):
    # Open-source import names, not a copy of the Apple SDK. Cache only on
    # the packaging host; an installed compiler never downloads anything.
    cache = ROOT / "target/zig-0.15.2" / dest.name
    cache.parent.mkdir(parents=True, exist_ok=True)
    if not cache.exists():
        subprocess.run(
            [
                "curl",
                "-qfsSL",
                "--proto",
                "=https",
                "--retry",
                "2",
                f"https://raw.githubusercontent.com/ziglang/zig/0.15.2/{path}",
                "-o",
                cache,
            ],
            check=True,
        )
    if sha256(cache) != checksum:
        raise SystemExit(f"Bad checksum: {cache}")
    shutil.copyfile(cache, dest)


def darwin_imports(lib, notices):
    zig_import(
        "lib/libc/darwin/libSystem.tbd",
        lib / "libSystem.tbd",
        "4f96f1402e1950b1764ac6accd0d2b9c1ca197b7783caae5e838fd0a4b474028",
    )
    zig_import("LICENSE", notices / "zig.txt", "5c537d6853e005298a285d508cff9ac7192cea23576c840d485b2b586a7ff177")
    source = (ROOT / "std/durable/adapters/sqlite.gl").read_text()
    symbols = re.findall(r"^  function (sqlite3_\w+)\(", source, re.M)
    (lib / "sqlite3.tbd").write_text(
        "--- !tapi-tbd\ntbd-version: 4\ntargets: [ arm64-macos, x86_64-macos ]\n"
        "install-name: '/usr/lib/libsqlite3.dylib'\n"
        "exports:\n  - targets: [ arm64-macos, x86_64-macos ]\n"
        f"    symbols: [ {', '.join('_' + symbol for symbol in symbols)} ]\n...\n"
    )
    source = (ROOT / "runtime/http_stream.gl").read_text()
    for framework, prefix in (("Security", "SSL|Sec"), ("CoreFoundation", "CF")):
        symbols = re.findall(rf"^  function ((?:{prefix})\w+)\(", source, re.M)
        (lib / f"{framework}.tbd").write_text(
            "--- !tapi-tbd\ntbd-version: 4\ntargets: [ arm64-macos, x86_64-macos ]\n"
            f"install-name: '/System/Library/Frameworks/{framework}.framework/Versions/A/{framework}'\n"
            "exports:\n  - targets: [ arm64-macos, x86_64-macos ]\n"
            f"    symbols: [ {', '.join('_' + symbol for symbol in symbols)} ]\n...\n"
        )


def build(directory):
    system = {"Darwin": "macos", "Linux": "linux"}[platform.system()]
    arch = {"arm64": "arm64", "aarch64": "arm64", "x86_64": "x64"}[platform.machine()]
    rust = Path(output("rustc", "--print", "sysroot"))
    host = re.search(r"^host: (\S+)", output("rustc", "-vV"), re.M)[1]
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target/portable")).resolve()
    # Only the Cargo build scripts need the builder's loader path. The final
    # glc finds the shipped library relative to its own executable.
    env = os.environ.copy()
    loader = "DYLD_FALLBACK_LIBRARY_PATH" if system == "macos" else "LD_LIBRARY_PATH"
    env[loader] = str(rust / "lib")
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "--release",
            "-p",
            "glc",
            "-p",
            "language-server",
            "--bins",
            "--features",
            "glc/portable,language-server/llvm",
            "--target-dir",
            target,
        ],
        cwd=ROOT,
        env=env,
        check=True,
    )
    archive = directory / f"gale-{system}-{arch}.tar.gz"
    with tempfile.TemporaryDirectory(dir=directory) as tmp:
        kit = Path(tmp) / "kit"
        lib = kit / "lib"
        # LLD's own loader looks for its library three levels above bin/.
        linker = lib / "rustlib/host/bin/rust-lld"
        linker.parent.mkdir(parents=True)
        shutil.copy(rust / f"lib/rustlib/{host}/bin/rust-lld", linker)
        shutil.copy(target / "release/glc", kit / "glc")
        shutil.copy(ROOT / "LICENSE", kit)
        notices = kit / "licenses"
        doc = rust / "share/doc/rust"
        shutil.copytree(doc / "licenses", notices)
        shutil.copy(doc / "COPYRIGHT.html", kit)
        if system == "macos":
            shutil.copy(rust / "lib/libLLVM.dylib", lib)
            darwin_imports(lib, notices)
        else:
            (llvm,) = (rust / "lib").glob("libLLVM.so.23.1-rust-*")
            shutil.copy(llvm, lib)
            for name in ("Scrt1.o", "libc_nonshared.a", "libssl.a", "libcrypto.a"):
                shutil.copy(output("cc", f"-print-file-name={name}"), lib)
            if arch == "arm64":
                shutil.copy(output("cc", "-print-libgcc-file-name"), lib)
                shutil.copy("/usr/share/doc/libgcc-s1/copyright", notices / "gcc.txt")
            imports = subprocess.check_output(["nm", "-u", lib / "libcrypto.a"], stderr=subprocess.DEVNULL)
            if b" ZSTD_" in imports:
                shutil.copy(output("cc", "-print-file-name=libzstd.a"), lib)
                shutil.copy("/usr/share/doc/libzstd-dev/copyright", notices / "zstd.txt")
            shutil.copy("/usr/share/doc/libssl-dev/copyright", notices / "openssl.txt")
            shutil.copy("/usr/share/doc/libc6-dev/copyright", notices / "glibc.txt")
            shutil.copy("/usr/share/common-licenses/LGPL-2.1", notices)
        with tarfile.open(Path(tmp) / archive.name, "w:gz", compresslevel=5) as tar:
            for item in sorted(kit.iterdir()):
                tar.add(item, arcname=item.name)
        (Path(tmp) / archive.name).replace(archive)
    with tarfile.open(directory / f"gale-lsp-{system}-{arch}.tar.gz", "w:gz") as tar:
        for name in ("gale-lsp", "gale-query"):
            tar.add(target / "release" / name, arcname=name)
    return archive


def installer(directory, url, assets):
    checksums = "\n".join(f"{sha256(path)}  {path.name}" for path in assets)
    script = (ROOT / "install.sh").read_text()
    script = script.replace("release_url=''", f"release_url='{url}'").replace(
        "checksums=''", f"checksums='{checksums}'"
    )
    (directory / "SHA256SUMS").write_text(checksums + "\n")
    path = directory / "install.sh"
    path.write_text(script)
    path.chmod(0o755)
    command = f"curl -fsSL {url}/install.sh | bash"
    build_book = runpy.run_path(str(ROOT / "docs/build-handbook.py"))["build"]
    (directory / "handbook.html").write_text(build_book(False, install_command=command))
    print(checksums)
    print(command)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT / "target/dist")
    parser.add_argument("--combine", action="store_true", help="test all four staged archives together locally")
    parser.add_argument("--release-url", help="immutable HTTPS directory containing the release assets")
    args = parser.parse_args()
    directory = args.out.resolve()
    directory.mkdir(parents=True, exist_ok=True)
    url = directory.as_uri()
    if args.release_url:
        url = args.release_url.rstrip("/")
        if not re.fullmatch(r"https://[A-Za-z0-9._:/+-]+", url):
            parser.error("expected an HTTPS release directory")
    if args.release_url or args.combine:
        assets = [directory / name for name in sorted(ASSETS)]
        for path in assets:
            if not path.is_file():
                parser.error(f"missing release kit: {path.name}")
    else:
        assets = [build(directory)]
    installer(directory, url, assets + sorted(directory.glob("gale-lsp-*.tar.gz")))


if __name__ == "__main__":
    main()
