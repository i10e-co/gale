#!/usr/bin/env bash
# Same release gates as .github/workflows/release.yml, in a disposable source tree.
set -euo pipefail
case $(uname -s) in
    Darwin) os=macos ;;
    Linux) os=linux; export PATH="$HOME/ci-node/bin:$HOME/.cargo/bin:$PATH" ;;
    *) exit 1 ;;
esac
case $(uname -m) in
    arm64|aarch64) cpu=arm64 ;;
    x86_64) cpu=x64 ;;
    *) exit 1 ;;
esac
[[ $os-$cpu == "$1" ]] || { echo "Expected $1, got $os-$cpu" >&2; exit 1; }
export RUSTUP_TOOLCHAIN=1.100.1
if [[ $os == macos ]]; then
    export RUSTUP_TOOLCHAIN=1.100.1-$(uname -m | sed s/arm64/aarch64/)-apple-darwin
    rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --force-non-host --no-self-update
    # Don't pick up a standalone Homebrew Rust or an ARM-only Python under Rosetta.
    export PATH="$(dirname "$(rustup which rustc)"):/usr/bin:$PATH"
fi
unset GALE_QUERY GALE_BACKEND GLC CARGO_BUILD_TARGET
python3 -c 'import platform,sys; assert platform.machine() == sys.argv[1], platform.machine()' "$(uname -m)"
rustc -vV
python3 tools/dist.py
bash tests/install.sh
npm ci --prefix editors/vscode --ignore-scripts --no-audit --no-fund
mkdir target/server
tar -xzf "target/dist/gale-lsp-$1.tar.gz" -C target/server
node tools/lsp/tests/editor.mjs "$PWD/target/server/gale-lsp"
