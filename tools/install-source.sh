#!/bin/sh
# Install the project CLI from this checkout, without modifying shell startup files.
set -eu

usage() {
    printf '%s\n' 'Usage: ./install.sh [--dev] [--gust-only] [--prefix DIR] [--name NAME]' \
        '  --dev         Link to the checkout’s debug build instead of copying a release' \
        '  --gust-only   Build without LLVM (Apple silicon macOS only)' \
        '  --prefix DIR  Install in DIR/bin (default: $PREFIX or ~/.local)' \
        '  --name NAME   Command name (default: glc; try glc-dev for a second installation)'
}

die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }

profile=release
llvm=yes
prefix=${PREFIX:-"$HOME/.local"}
name=glc
while [ "$#" -gt 0 ]; do
    case $1 in
        --dev) profile=debug ;;
        --llvm) llvm=yes ;; # compatibility with older install instructions
        --gust-only) llvm=no ;;
        --prefix) [ -n "${2:-}" ] || die '--prefix requires a directory'; prefix=$2; shift ;;
        --name) [ -n "${2:-}" ] || die '--name requires a command name'; name=$2; shift ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; die "unknown argument: $1" ;;
    esac
    shift
done
case $name in -*|*[!a-zA-Z0-9_-]*) die "invalid command name: $name" ;; esac
command -v cargo >/dev/null 2>&1 || die 'Cargo is required. Install stable Rust from https://rustup.rs/'
repo=$(CDPATH= cd -P "$(dirname "$0")/.." && pwd)
case $prefix in /*) ;; *) prefix=$PWD/$prefix ;; esac
target=${CARGO_TARGET_DIR:-"$repo/target"}
case $target in /*) ;; *) target=$PWD/$target ;; esac
bin=$prefix/bin
cmd=$bin/$name
dev=$target/debug/glc
legacy=$prefix/libexec/gale/$name
# Keep separately named installations independent (e.g. native and LLVM).
bundle=$legacy.tools
release=$bundle/glc

# Only switch links made for this checkout or our own installed release.
current=
if [ -L "$cmd" ]; then
    current=$(readlink "$cmd")
    [ "$current" = "$dev" ] || [ "$current" = "$release" ] || [ "$current" = "$legacy" ] || die "refusing to replace $cmd; choose --name or --prefix"
elif [ -e "$cmd" ]; then
    die "refusing to replace $cmd; choose --name or --prefix"
elif [ "$prefix" = "$HOME/.local" ]; then
    case $(command -v "$name" || :) in
        ''|"$dev"|"$target/release/glc") ;;
        *) die "$name is already on PATH; choose another name with --name" ;;
    esac
fi
if [ "$profile" = release ]; then
    [ ! -L "$bundle" ] || die "refusing to install through $bundle"
    for file in "$release" "$bundle/galec"; do
        if [ -L "$file" ] || [ -d "$file" ]; then die "expected a regular file at $file"; fi
    done
fi

if [ "$llvm" = no ]; then
    [ "$(uname -s)-$(uname -m)" = Darwin-arm64 ] || die '--gust-only requires Apple silicon macOS'
elif [ -z "${LLVM_SYS_231_PREFIX:-}" ]; then
    if config=$(command -v llvm-config-23 || command -v llvm-config); then
        LLVM_SYS_231_PREFIX=$("$config" --prefix)
        export LLVM_SYS_231_PREFIX
    fi
fi
set -- build --locked -p galec --bins --target-dir "$target"
if [ "$profile" = release ]; then set -- "$@" --release; fi
if [ "$llvm" = no ]; then set -- "$@" --no-default-features; fi
(CDPATH= cd "$repo" && cargo "$@")
"$target/$profile/glc" --version

mkdir -p "$bin"
tmp=$(mktemp -d "$bin/.gale-install.XXXXXXXX")
trap 'rm -f "$tmp/glc" "$tmp/galec" "$tmp/link"; rmdir "$tmp"' EXIT
if [ "$profile" = release ]; then
    # glc discovers galec beside its canonical executable, not via PATH.
    mkdir -p "$bundle"
    install -m 755 "$target/release/glc" "$tmp/glc"
    install -m 755 "$target/release/galec" "$tmp/galec"
    mv -f "$tmp/galec" "$bundle/galec"
    mv -f "$tmp/glc" "$release"
    source=$release
else
    source=$dev
fi
if [ -z "$current" ]; then
    ln -s "$source" "$cmd"
elif [ "$current" != "$source" ]; then
    [ "$(readlink "$cmd")" = "$current" ] || die "$cmd changed during the build"
    ln -s "$source" "$tmp/link"
    mv -f "$tmp/link" "$cmd"
fi
printf 'Installed %s -> %s\n' "$cmd" "$source"
if [ "$(command -v "$name" || :)" != "$cmd" ]; then
    printf 'To use this command in your shell, put %s first on PATH.\n' "$bin"
fi
