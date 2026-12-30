#!/usr/bin/env bash
# Linux host gate. Requires stable Rust, LLVM 23.1, GNU cc/binutils, Python 3
# and OpenSSL (including development files). Run with bash tests/linux-llvm.sh.
# Optionally pass a trusted application directory to exercise its integration task.
set -euo pipefail
if (( $# > 1 )); then echo "usage: $0 [project-directory]" >&2; exit 2; fi
project=
if (( $# )); then project=$(realpath -e -- "$1/gale.toml"); fi
unset GLC GALEC GALE_QUERY GALE_BACKEND
cd "$(dirname "$0")/.."
[[ $(uname -s) == Linux ]] || { echo 'Requires a Linux host' >&2; exit 1; }
if [[ -z ${LLVM_SYS_231_PREFIX:-} ]]; then
  LLVM_SYS_231_PREFIX=$(llvm-config-23 --prefix)
fi
export LLVM_SYS_231_PREFIX
version=$("$LLVM_SYS_231_PREFIX/bin/llvm-config" --version)
[[ $version == 23.1.* ]] || { echo "Expected LLVM 23.1, got $version" >&2; exit 1; }
echo "Linux $(uname -m), LLVM $version, $(rustc --version)"

# Stage only the Gale runtime and its interop header. Neither a previous Cargo
# target nor a still-present Rust reference implementation can satisfy a link.
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/src/runtime" "$work/trace" "$work/tmp"
export TMPDIR="$work/tmp"
cp -R .cargo Cargo.toml Cargo.lock docs install.sh interop std tests toolchain tools "$work/src/"
cp runtime/*.gl runtime/gale.h "$work/src/runtime/"
cd "$work/src"
export CARGO_TARGET_DIR="$work/target"
./install.sh --prefix "$work/prefix"
pair="$work/prefix/libexec/gale/glc.tools"
galec="$pair/galec"
for tool in glc galec; do cmp "$pair/$tool" "$CARGO_TARGET_DIR/release/$tool"; done
# Snapshot the single archive before workspace tests build other feature sets.
# Cargo versions differ on whether the build hash gets its own directory.
shopt -s globstar
cp "$CARGO_TARGET_DIR"/**/out/llvm/libgale.a "$work/bootstrap.a"
sha256sum "$work/bootstrap.a"
# Exercise the standalone editor build used by extensions, without enabling
# any features via another workspace package.
cargo build --locked --release -p language-server
# Includes objects/C ABI, CLI/project tests and every tests/run and docs example.
cargo test --locked --workspace --release --features llvm

# Cargo packages two Gale executables. A working --version and clean dynamic
# dependencies alone won't catch a statically retained libstd panic handler.
for tool in "$pair/glc" "$CARGO_TARGET_DIR/release/gale-lsp"; do
  nm -C "$tool" > "$work/symbols"
  grep -Eq ' [Tt] gale_entry$' "$work/symbols"
  if grep -E 'rust_eh_personality|__rust|rust_begin_unwind|std::|core::|alloc::|_Unwind_' "$work/symbols"; then
    echo "unexpected Rust runtime code or unwinding imports in $tool" >&2
    exit 1
  fi
  readelf -d "$tool" > "$work/tool.dynamic"
  grep -F '(NEEDED)' "$work/tool.dynamic"
  if grep -E 'lib(gcc_s|stdc\+\+|LLVM|curl|ssl|crypto)\.' "$work/tool.dynamic"; then
    echo "unexpected dependency in $tool" >&2
    exit 1
  fi
  echo "PASS ${tool##*/}: Gale entry point, no Rust runtime symbols"
done

# The installed pair must work without any of its original build paths.
mv "$CARGO_TARGET_DIR" "$work/finished-build"
unset CARGO_TARGET_DIR
export PATH="$work/prefix/bin:/usr/bin:/bin"
[[ $(realpath "$(command -v glc)") == "$pair/glc" ]]
# Inspect the actual compiler link, including the transient embedded archive.
# Dynamic dependencies alone would miss a statically linked Rust runtime.
cat > "$work/trace/cc" <<'SH'
#!/bin/sh
set -eu
for arg do
  case "$arg" in
    */libgale.a) cmp "$arg" "$BOOTSTRAP_ARCHIVE"; ar t "$arg" > "$LINK_MAP.members" ;;
    */module.o) ;;
    *.rlib|*.a|*.o) echo "unexpected link input: $arg" >&2; exit 1 ;;
  esac
done
exec /usr/bin/cc "-Wl,-Map=$LINK_MAP" "$@"
SH
chmod +x "$work/trace/cc"
probe() {
  local exe="$work/$1"
  shift
  LINK_MAP="$exe.map" BOOTSTRAP_ARCHIVE="$work/bootstrap.a" PATH="$work/trace:$PATH" \
    "$@" --release -o "$exe"
  grep -Fxq linux.o "$exe.map.members"
  grep -F 'libgale.a(core.o)' "$exe.map" > /dev/null
  while read -r member; do
    [[ $member == *.o && -f runtime/${member%.o}.gl ]] || { echo "unexpected member: $member" >&2; exit 1; }
  done < "$exe.map.members"
  readelf -d "$exe" > "$exe.dynamic"
  if grep -E 'libglrs_runtime|\.rlib|__rust_alloc|rust_eh_personality|libcurl' "$exe.map" "$exe.dynamic"; then
    exit 1
  fi
  echo "PASS ${exe##*/}: installed compiler linked the exact bootstrap archive"
}
probe hello "$galec" build docs/examples/01_hello.gl --backend llvm
if grep -E 'libssl|libcrypto|libgale\.a\((http|net|terminal|pty|command)\.o\)' "$work/hello.map"; then exit 1; fi
GALE_LEAKCHECK=1 "$work/hello" 2> "$work/leaks"
grep -Fx 'live allocations: 0' "$work/leaks"
probe tls "$galec" build tests/http_tls.gl --backend llvm
grep -F 'libssl.so' "$work/tls.dynamic"
python3 tests/http_tls.py "$work/tls"
probe secure "$galec" build tests/http_stream_secure.gl --backend llvm
python3 tests/http_stream_secure.py "$work/secure"
python3 tests/rpc.py "$galec" --backend llvm
python3 tests/dev.py "$pair/glc" --backend llvm
python3 tests/pty.py "$pair/glc" --backend llvm

# Expect one report per test program plus one from the installed glc process.
suite() {
  GALE_LEAKCHECK=1 glc test "$@" 2>&1 | tee "$work/suite.log"
  local passed
  passed=$(grep -c '^PASS tests/' "$work/suite.log")
  if [[ $(grep -Fxc 'live allocations: 0' "$work/suite.log") != $((passed + 1)) ]] ||
     grep -Eq '^live allocations: -?[1-9]' "$work/suite.log"; then
    echo 'Missing or nonzero allocation report' >&2
    exit 1
  fi
}
# Use the installed name via PATH, not an absolute argv[0]. A project file
# named glc must not redirect sibling compiler discovery into the workspace.
suite --backend llvm --manifest-path tools/glc/gale.toml
suite --backend llvm --manifest-path tools/lsp/gale.toml
glc run --manifest-path tools/glc/gale.toml integration
if [[ -n $project ]]; then
  glc check --manifest-path "$project"
  probe consumer glc build --manifest-path "$project"
  grep -F '(NEEDED)' "$work/consumer.dynamic"
  suite --release --manifest-path "$project"
  glc run --manifest-path "$project" integration
fi
"$galec" run docs/examples/01_hello.gl
cd "$work"
glc init demo
cd demo
touch glc
glc check
suite
glc build --release
[[ $(.gale/release/demo) == 'Hello, Gale!' ]]
[[ $(glc run -- 'Ada B') == 'Hello, Ada B!' ]]
echo 'PASS Linux bootstrap, installation and default-backend project workflow'
