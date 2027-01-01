#!/bin/sh
# Update the tag and both digests together. Render the pinned lessons with
# the current handbook design without modifying the downloadable release.
set -eu
tag=v0.1.5
release=https://github.com/i10e-co/gale/releases/download/$tag
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
curl -qfsSL --proto '=https' --retry 3 "$release/install.sh" -o "$out/install.sh"
curl -qfsSL --proto '=https' --retry 3 "https://raw.githubusercontent.com/i10e-co/gale/$tag/docs/handbook.md" -o "$out/handbook.md"
(
    cd "$out"
    shasum -a 256 -c <<'HASHES'
7968fed505e3e675711c88a8669971654babbe9b0823120969c266dfd8c470a8  install.sh
e5fa465c00239e0e47d1de7eda95c3b356be9491dcfcfff9bfeb93e87049826f  handbook.md
HASHES
    sh -n install.sh
    grep -Fxq "release_url='$release'" install.sh
)
# Use the same verified release for both installation methods and the agent guide.
python3 docs/build-handbook.py --pages i10e-co/gale --release-tag "$tag"
mkdir -p target/site/handbook
mv target/site/index.html target/site/handbook/index.html
# Modern handbooks include tables and guides from the same pinned checkout.
lessons="$out/handbook.md"
if [ "$tag" != v0.1.5 ]; then
    lessons=target/pinned-release/docs/handbook.md
    cmp "$out/handbook.md" "$lessons"
fi
python3 docs/build-handbook.py --release-docs "$lessons" --release-tag "$tag"
mkdir -p target/site/brand
cp brand/web/* target/site/brand/
cp brand/web/favicon-adaptive.svg target/site/gale.svg
cp website/index.html website/site.css "$out/install.sh" target/site/
