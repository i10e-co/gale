#!/bin/sh
# Prepares this folder for "zed: install dev extension".
#
# Zed loads a Tree-sitter grammar only from a commit in a git repository.
# This script generates the parser, copies the grammar into a local git
# repository at target/zed-grammar, commits it, and writes the repository
# location and the commit into extension.toml.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
grammar="$root/editors/tree-sitter"
repo="$root/target/zed-grammar"

echo "generating the parser"
(cd "$grammar" && npm install --silent && npx tree-sitter generate --abi 14)

echo "copying the grammar to $repo"
mkdir -p "$repo"
[ -d "$repo/.git" ] || git -C "$repo" init --quiet
rm -rf "$repo/src"
cp -R "$grammar/src" "$grammar/grammar.js" "$grammar/tree-sitter.json" "$repo/"
git -C "$repo" add -A
if ! git -C "$repo" diff --cached --quiet 2>/dev/null || ! git -C "$repo" rev-parse HEAD >/dev/null 2>&1; then
  git -C "$repo" -c user.name=gale -c user.email=gale@localhost commit --quiet -m "grammar snapshot"
fi
rev=$(git -C "$repo" rev-parse HEAD)

sed -i.bak \
  -e "s|^repository = \"file://.*\"|repository = \"file://$repo\"|" \
  -e "/^\[grammars.gale\]/,/^\[/ s|^rev = \".*\"|rev = \"$rev\"|" \
  "$here/extension.toml"
rm -f "$here/extension.toml.bak"

echo "grammar commit $rev"
echo "done. In Zed, run \"zed: install dev extension\" and pick $here"
