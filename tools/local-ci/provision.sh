#!/usr/bin/env bash
# Only run inside a dedicated Ubuntu 22.04 Lima guest.
set -euo pipefail
if ! command -v cc >/dev/null || ! dpkg-query -W libssl-dev libzstd-dev >/dev/null 2>&1; then
    sudo apt-get update
    sudo env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends build-essential libssl-dev libzstd-dev curl ca-certificates python3
fi
if [[ ! -x $HOME/.cargo/bin/rustup ]]; then
    curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
fi
export PATH="$HOME/.cargo/bin:$PATH"
rustup toolchain install 1.100.1 --profile minimal --no-self-update
# Jammy's Node version predates node:test. Keep Node private to this CI user.
version=v22.16.0
case $(uname -m) in aarch64) cpu=arm64;; x86_64) cpu=x64;; *) exit 1;; esac
name=node-$version-linux-$cpu
if [[ ! -x $HOME/$name/bin/node ]]; then
    cd "$HOME"
    curl -fsSLO "https://nodejs.org/dist/$version/$name.tar.gz"
    curl -fsSL "https://nodejs.org/dist/$version/SHASUMS256.txt" | grep "  $name.tar.gz$" | sha256sum -c -
    tar xzf "$name.tar.gz"
    rm "$name.tar.gz"
fi
ln -sfn "$HOME/$name" "$HOME/ci-node"
