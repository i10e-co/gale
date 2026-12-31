#!/bin/sh
# Stage only the public site and the installer and handbook from the same
# tested release. Update the tag and both asset digests together on upgrades.
set -eu
release=https://github.com/i10e-co/gale/releases/download/v0.1.2
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
for asset in install.sh handbook.html; do
    curl -qfsSL --proto '=https' --retry 3 "$release/$asset" -o "$out/$asset"
done
(
    cd "$out"
    shasum -a 256 -c <<'HASHES'
b80416daf1689fc22535ffb4db55b4dc635c87e5fe2bd968792ee5d10a70ef15  install.sh
722f82bdee2c671f58acb90987d02034c5fe9ec0f46d874f635a56bbaf0da88b  handbook.html
HASHES
    sh -n install.sh
    grep -Fxq "release_url='$release'" install.sh
)
mkdir -p target/site/docs
cp website/index.html website/gale.svg website/site.css "$out/install.sh" target/site/
cp "$out/handbook.html" target/site/docs/index.html
