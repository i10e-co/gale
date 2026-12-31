#!/usr/bin/env bash
# Local release matrix for Apple silicon. Copies sources, never mounts the host in a VM.
set -euo pipefail
cd "$(dirname "$0")/.."
usage='Usage: tools/ci-local.sh [macos-arm64|macos-x64|linux-arm64|linux-x64 ...]'
if [[ ${1:-} == --help ]]; then echo "$usage"; exit 0; fi
if [[ $(uname -sm) != 'Darwin arm64' ]]; then
    echo 'Run the local release matrix from an Apple silicon Mac.' >&2
    exit 2
fi
if (( $# == 0 )); then set -- macos-arm64 linux-arm64 linux-x64 macos-x64; fi
for target in "$@"; do
    case $target in macos-arm64|macos-x64|linux-arm64|linux-x64) ;; *) echo "$usage" >&2; exit 2;; esac
done
out=$PWD/target/local-ci
mkdir -p "$out"
work=$(mktemp -d "$out/run.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
# Include working-tree edits to tracked files. Stage new files first.
git ls-files -z | COPYFILE_DISABLE=1 tar -cf "$work/source.tar" --null -T -
mac() {
    local cpu=arm64
    if [[ $1 == macos-x64 ]]; then
        cpu=x86_64
        if ! arch -x86_64 /usr/bin/true 2>/dev/null; then
            echo 'Rosetta is required. Run softwareupdate --install-rosetta and review the license.' >&2
            return 1
        fi
    fi
    local src
    src=$(mktemp -d "$work/$1.XXXXXXXX")
    tar -xf "$work/source.tar" -C "$src"
    cd "$src"
    export CARGO_TARGET_DIR="$out/$1/cargo"
    arch -"$cpu" /bin/bash tools/local-ci/check.sh "$1"
}
linux() {
    local cpu=aarch64 driver=vz
    if [[ $1 == linux-x64 ]]; then cpu=x86_64; driver=qemu; fi
    local vm=gale-ci-$cpu state
    state=$(limactl list --format '{{.Name}} {{.Status}} {{.Config.Plain}}' |
        awk -v name="$vm" '$1==name {print ($3=="true" ? $2 : "unsafe")}')
    if [[ $state == unsafe ]]; then echo "Refusing non-plain Lima instance $vm" >&2; exit 1; fi
    if [[ $state != Running ]]; then
        if [[ -z $state ]]; then
            limactl start -y --plain --name="$vm" --arch="$cpu" --vm-type="$driver" --cpus=4 --memory=5 --disk=30 template:ubuntu-22.04
        else
            limactl start -y "$vm"
        fi
        trap "limactl stop $vm" EXIT
    fi
    limactl shell --workdir / "$vm" bash -c '
        set -euo pipefail
        src=$(mktemp -d)
        trap '\''rm -rf "$src"'\'' EXIT
        cd "$src"
        tar -xf -
        bash tools/local-ci/provision.sh
        export CARGO_TARGET_DIR="$HOME/gale-ci-target"
        bash tools/local-ci/check.sh "$1"
    ' bash "$1" < "$work/source.tar"
}
failed=0
for target in "$@"; do
    echo "Testing $target (log: $out/$target.log)"
    # A conditional function call disables errexit in Bash, so collect the subshell status explicitly.
    set +e
    (set -e; case $target in macos-*) mac "$target";; linux-*) linux "$target";; esac) >"$out/$target.log" 2>&1
    status=$?
    set -e
    if (( status )); then
        tail -n 12 "$out/$target.log" >&2
        echo "FAIL $target" >&2
        failed=1
    else
        echo "PASS $target"
    fi
done
exit "$failed"
