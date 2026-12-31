#!/bin/sh
# Update the tag and both digests together. Render the pinned lessons with
# the current handbook design without modifying the downloadable release.
set -eu
tag=v0.1.3
release=https://github.com/i10e-co/gale/releases/download/$tag
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
curl -qfsSL --proto '=https' --retry 3 "$release/install.sh" -o "$out/install.sh"
curl -qfsSL --proto '=https' --retry 3 "https://raw.githubusercontent.com/i10e-co/gale/$tag/docs/handbook.md" -o "$out/handbook.md"
(
    cd "$out"
    shasum -a 256 -c <<'HASHES'
b4fca1cdaebd189bfaa9f968b693e88b30ab21a4116806a5188a18fbf3763bed  install.sh
42b5fdb835a911f3f4c5f7c7eeb2b2d65ba69ffac0f143e1691a113c910fa959  handbook.md
HASHES
    sh -n install.sh
    grep -Fxq "release_url='$release'" install.sh
)
python3 docs/build-handbook.py --release-docs "$out/handbook.md" --release-tag "$tag"
mkdir -p target/site/brand
cp brand/web/* target/site/brand/
cp brand/web/favicon-adaptive.svg target/site/gale.svg
cp website/index.html website/site.css "$out/install.sh" target/site/
