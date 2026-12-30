#!/bin/sh
# tools/dist.py pins a release URL and the SHA-256 of each archive here.
# A piped installer never looks in the current directory for code to run.
set -eu
release_url=''
checksums=''

die() { printf 'Gale: %s\n' "$*" >&2; exit 1; }

platform() {
    case $(uname -s) in
        Darwin) os=macos ;;
        Linux) os=linux ;;
        MINGW*|MSYS*|CYGWIN*) die 'On Windows, run the install command in an Ubuntu terminal in WSL.' ;;
        *) die 'Gale runs on Mac, Linux and Windows through WSL.' ;;
    esac
    case $(uname -m) in
        arm64|aarch64) arch=arm64 ;;
        x86_64|amd64) arch=x64 ;;
        *) die 'Gale needs a 64-bit Intel, AMD or Arm processor.' ;;
    esac
    asset=gale-$os-$arch.tar.gz
    expected=
    while read -r hash file; do
        if [ "$file" = "$asset" ]; then expected=$hash; fi
    done <<EOF
$checksums
EOF
    [ -n "$expected" ] || die "No download for $os ($arch) in this release."
    if [ "$os" = linux ]; then
        # Older systems fail to start the CLI, before it can print a useful error.
        case $(getconf GNU_LIBC_VERSION 2>/dev/null || :) in
            'glibc 2.3'[4-9]|'glibc 2.'[4-9][0-9]|'glibc '[3-9].*) ;;
            *) die 'Use Ubuntu 22.04 or later, Debian 12 or later, or a similar Linux system. Alpine is not supported.' ;;
        esac
    fi
}

# Write only a literal HOME-relative path, never shell code derived from a
# user-supplied prefix. Don't source the user's startup files in the installer.
add_path() {
    if ! grep -Fqx "$line" "$1" 2>/dev/null; then
        printf '\n# Gale\n%s\n' "$line" >> "$1"
        printf 'Updated %s\n' "$1"
    fi
}

setup_path() {
    case ":$PATH:" in *":$bin:"*) return ;; esac
    if [ "$modify_path" = no ] || [ "$prefix" != "$HOME/.local" ]; then
        printf 'Add %s to your PATH to use %s.\n' "$bin" "$name"
        return
    fi
    line='case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) export PATH="$HOME/.local/bin:$PATH" ;; esac'
    case ${SHELL:-} in
        */zsh) add_path "${ZDOTDIR:-$HOME}/.zshrc" ;;
        */fish)
            dir=${XDG_CONFIG_HOME:-$HOME/.config}/fish
            mkdir -p "$dir"
            line='fish_add_path "$HOME/.local/bin"'
            add_path "$dir/config.fish" ;;
        *)
            add_path "$HOME/.bashrc"
            for login in .bash_profile .bash_login .profile; do
                if [ -f "$HOME/$login" ]; then break; fi
            done
            add_path "$HOME/$login" ;;
    esac
    printf 'Open a new terminal to use %s.\n' "$name"
}

install_release() {
    prefix=${PREFIX:-"$HOME/.local"}
    name=glc
    modify_path=yes
    while [ "$#" -gt 0 ]; do
        case $1 in
            --prefix) [ -n "${2:-}" ] || die '--prefix needs a directory'; prefix=$2; shift ;;
            --name) [ -n "${2:-}" ] || die '--name needs a command name'; name=$2; shift ;;
            --no-modify-path) modify_path=no ;;
            -h|--help) echo 'Usage: bash install.sh [--prefix DIR] [--name NAME] [--no-modify-path]'; return ;;
            *) die "Unknown option: $1. Try --help." ;;
        esac
        shift
    done
    case $name in -*|*[!a-zA-Z0-9_-]*) die "Invalid command name: $name" ;; esac
    case $prefix in /*) ;; *) prefix=$PWD/$prefix ;; esac
    platform
    bin=$prefix/bin
    cmd=$bin/$name
    store=$prefix/libexec/gale/$name.tools
    bundle=$store/$expected
    old=
    conflict="Won't replace $cmd. Choose another --name or --prefix."
    if [ -L "$cmd" ]; then
        old=$(readlink "$cmd")
        case $old in
            "$store/glc"|"$store"/*/glc) ;;
            *) die "$conflict" ;;
        esac
    elif [ -e "$cmd" ]; then
        die "$conflict"
    elif [ "$prefix" = "$HOME/.local" ] && command -v "$name" >/dev/null 2>&1; then
        die "$name already exists on PATH. Choose another --name or --prefix."
    fi
    [ ! -L "$store" ] && [ ! -L "$bundle" ] || die "Won't install through a link in $store."
    mkdir -p "$bin" "$store"
    tmp=$(mktemp -d "$store/.install.XXXXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM
    if [ ! -e "$bundle" ]; then
        # A copied release folder works offline, even after it moves. A piped
        # installer must never look for an archive in the current directory.
        case $0 in
            */install.sh) neighbor=${0%/*}/$asset ;;
            install.sh) neighbor=./$asset ;;
            *) neighbor= ;;
        esac
        if [ -n "$neighbor" ] && [ -f "$neighbor" ]; then
            printf 'Installing Gale for %s (%s) from this folder...\n' "$os" "$arch"
            cp "$neighbor" "$tmp/kit.tar.gz"
        else
            printf 'Downloading Gale for %s (%s)...\n' "$os" "$arch"
            curl -qfsSL --proto '=https,file' --proto-redir '=https' --retry 2 \
                "$release_url/$asset" -o "$tmp/kit.tar.gz" || die 'Download failed. Check your connection and try again.'
        fi
        if command -v sha256sum >/dev/null 2>&1; then
            actual=$(sha256sum < "$tmp/kit.tar.gz")
        else
            actual=$(shasum -a 256 < "$tmp/kit.tar.gz")
        fi
        [ "${actual%% *}" = "$expected" ] || die 'Download did not match this release. Nothing was installed.'
        mkdir "$tmp/kit"
        tar -xzf "$tmp/kit.tar.gz" -C "$tmp/kit"
        candidate=$tmp/kit
    else
        candidate=$bundle
    fi
    # Verify the entire compile, link and run path *before* switching versions.
    # Never run a project from the directory in which the user pasted the command.
    unset GLC GALEC GALE_BACKEND GALE_SANITIZE
    [ -x "$candidate/galec" ] && [ -x "$candidate/lib/rustlib/host/bin/rust-lld" ] || die 'Incomplete installation.'
    (cd "$tmp" && "$candidate/glc" init hello >/dev/null && cd hello &&
        [ "$("$candidate/glc" run -- Ada)" = 'Hello, Ada!' ]) ||
        die 'Gale could not run a test program on this computer. The previous command has not changed.'
    if [ "$candidate" != "$bundle" ]; then mv "$candidate" "$bundle"; fi
    if [ -z "$old" ]; then
        ln -s "$bundle/glc" "$cmd"
    elif [ "$old" != "$bundle/glc" ]; then
        [ "$(readlink "$cmd")" = "$old" ] || die "$cmd changed during installation."
        ln -s "$bundle/glc" "$tmp/link"
        mv -f "$tmp/link" "$cmd"
    fi
    printf 'Installed %s at %s.\n' "$("$cmd" --version)" "$cmd"
    setup_path
    printf 'Try: %s init hello && cd hello && %s run -- Ada\n' "$name" "$name"
}

# Keep the checkout entry point for compiler contributors. Release scripts
# always take the first branch, even when run from inside a source checkout.
main() {
    if [ -n "$release_url" ]; then
        install_release "$@"
    else
        case $0 in
            */install.sh|install.sh) exec sh "$(dirname "$0")/tools/install-source.sh" "$@" ;;
            *) die 'Use the install.sh from a Gale release, not the raw source file.' ;;
        esac
    fi
}

main "$@"
