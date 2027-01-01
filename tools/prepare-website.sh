#!/bin/sh
# Update the installer tag and digest together.
set -eu
tag=v0.1.5
release=https://github.com/i10e-co/gale/releases/download/$tag
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
curl -qfsSL --proto '=https' --retry 3 "$release/install.sh" -o "$out/install.sh"
(
    cd "$out"
    shasum -a 256 -c <<'HASHES'
7968fed505e3e675711c88a8669971654babbe9b0823120969c266dfd8c470a8  install.sh
HASHES
    sh -n install.sh
    grep -Fxq "release_url='$release'" install.sh
)
# Use the same verified release for both installation methods and the agent guide.
python3 docs/build-handbook.py --pages i10e-co/gale --release-tag "$tag"
mkdir -p target/site/brand
cp brand/web/* target/site/brand/
cp brand/web/favicon-adaptive.svg target/site/gale.svg
cp website/index.html website/site.css "$out/install.sh" target/site/
