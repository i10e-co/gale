#!/usr/bin/env bash
# Test the generated installer and the actual host archive, not an installer
# backed by a developer checkout or PATH full of build tools.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
dist=$(cd "${1:-$root/target/dist}" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin" "$work/home with spaces"
for tool in bash curl uname getconf mktemp mkdir rm mv cp ln readlink grep tar gzip shasum sha256sum; do
    if path=$(command -v "$tool"); then ln -s "$path" "$work/bin/$tool"; fi
done
export HOME="$work/home with spaces" SHELL=/bin/bash
unset PREFIX GLC GALE_BACKEND GALE_SANITIZE LD_LIBRARY_PATH DYLD_LIBRARY_PATH BASH_ENV
export DEVELOPER_DIR=/no/developer/tools
cd "$work"
# The generated script must fail before extraction on a mismatched archive.
sed -E 's/[0-9a-f]{64}  gale-/0000000000000000000000000000000000000000000000000000000000000000  gale-/' \
    "$dist/install.sh" > bad.sh
(
    export PATH="$work/bin"
    if bash bad.sh >log 2>&1; then exit 1; fi
    grep -F 'did not match' log
    [[ ! -e $HOME/.bashrc && ! -e $HOME/.local/bin/glc ]]
    # Pipe from outside the project with no Rust, C compiler, SDK or linker.
    curl -fsSL "file://${dist// /%20}/install.sh" | bash
    source "$HOME/.bashrc"
    [[ $(command -v glc) = "$HOME/.local/bin/glc" ]]
    glc --version
    glc init hello
    cd hello
    glc check
    glc test | grep -F 'PASS tests/greet.gl'
    result=$(glc run -- Ada)
    echo "$result"
    [[ $result = 'Hello, Ada!' ]]
    printf '\n[tasks]\nsample = "glc run -- Ada"\n' >> gale.toml
    [[ $(glc run sample) = "$result" ]]
    glc build --release
    [[ $(.gale/release/hello) = 'Hello, Gale!' ]]
    cmd=$(readlink "$(command -v glc)")
    [[ ! -e ${cmd%/*}/galec ]]
    [[ $(glc run src/main.gl -- Ada) = "$result" ]]
    [[ $(<"${cmd%/*}/LICENSE") = "$(<"$root/LICENSE")" ]]
    # The matching archive can travel with the saved script. This must
    # actually install, not reuse the first copy or fetch a remote archive.
    mkdir "$work/offline kit"
    cp "$dist/install.sh" "$work/offline kit/"
    for archive in "$dist"/gale-*.tar.gz; do
        ln -s "$archive" "$work/offline kit/${archive##*/}"
    done
    mv "$work/bin/curl" "$work/curl"
    bash "$work/offline kit/install.sh" --name gale-test --prefix "$work/new location" --no-modify-path
    [[ $("$work/new location/bin/gale-test" run -- Ada) = 'Hello, Ada!' ]]
    # The toolchain index, examples and diagnostics must work without project tooling or curl.
    offline="$work/new location/bin/gale-test"
    "$offline" doc std/io.readFile --format json | grep -Fq 'std/io:function::readFile'
    "$offline" doc --search 'read a file' --format json > search.json
    grep -Fq 'std/io:function::readFile' search.json
    "$offline" doc --test
    printf 'import { readFile } from "std/io"\nexport function main(): void { readFile(1) }\n' > invalid.gl
    if "$offline" check invalid.gl --format json > error.json; then exit 1; fi
    grep -Fq 'gale.compiler.error' error.json
    rm invalid.gl
    "$offline" run "$root/tests/run/logging.gl"
    "$offline" run "$root/tests/run/validation.gl"
    "$offline" build "$root/tests/trace/scopes.gl" -o scopes
    "$offline" trace run -- ./scopes > trace.json
    grep -Fq '"exitCode":0' trace.json
    mv "$work/curl" "$work/bin/curl"
    # Verify that the kit includes the adapter and can link without an SDK.
    glc run "$root/tests/durable_adapter.gl"
    glc build "$root/docs/examples/durable.gl" -o welcome
    [[ $(./welcome) = $'Looking up profile\nsleeping' ]]
    glc run "$root/tests/run/fs.gl"
    glc run "$root/tests/run/http_loopback.gl"
    glc run "$root/tests/standalone/hello.gl" --no-std --no-runtime
    bash "$dist/install.sh"
    [[ $(grep -c '^# Gale$' "$HOME/.bashrc") = 1 ]]
    [[ $(readlink "$(command -v glc)") = "$cmd" ]]
    # Protect unrelated commands and leave a working version in place.
    echo other > "$HOME/.local/bin/other"
    if bash "$dist/install.sh" --name other >log 2>&1; then exit 1; fi
    grep -F "Won't replace" log
    [[ $(<"$HOME/.local/bin/other") = other ]]
    if bash ../bad.sh >log 2>&1; then exit 1; fi
    grep -F 'did not match' log
    [[ $(glc run) = 'Hello, Gale!' ]]
)
echo "PASS $(uname -sm): piped and offline installs, project, filesystem, HTTP, standalone, reinstall, failed upgrade and collision"
