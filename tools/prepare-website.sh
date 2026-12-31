#!/bin/sh
# Stage only the public site and the installer and handbook from the same
# tested release. Update the tag and both asset digests together on upgrades.
set -eu
release=https://github.com/i10e-co/gale/releases/download/v0.1.3
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
for asset in install.sh handbook.html; do
    curl -qfsSL --proto '=https' --retry 3 "$release/$asset" -o "$out/$asset"
done
(
    cd "$out"
    shasum -a 256 -c <<'HASHES'
b4fca1cdaebd189bfaa9f968b693e88b30ab21a4116806a5188a18fbf3763bed  install.sh
bfe45afcbc0af77c9c858af4ad3cc19726a33b3b1ca241fa758677843dd75fbe  handbook.html
HASHES
    sh -n install.sh
    grep -Fxq "release_url='$release'" install.sh
)
mkdir -p target/site/docs
cp website/index.html website/gale.svg website/site.css "$out/install.sh" target/site/
cp "$out/handbook.html" target/site/docs/index.html
