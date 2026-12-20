#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
    echo "usage: $0 <version> <label> <out-dir>" >&2
    exit 2
fi

version=$1
label=$2
out=$3

script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd "$script_dir/../.." && pwd)

if [ ! -f "$repo_root/target/release/handfast" ]; then
    echo "error: missing $repo_root/target/release/handfast; run 'cargo run -p xtask -- build' first" >&2
    exit 1
fi

rpm_version=$(printf '%s' "$version" | tr '-' '~')
clean_label=$(printf '%s' "$label" | tr -cd 'A-Za-z0-9._')
if [ -n "$clean_label" ]; then
    pkg_release="1.${clean_label}"
else
    pkg_release="1"
fi

topdir=$(mktemp -d)
trap 'rm -rf "$topdir"' EXIT

mkdir -p \
    "$topdir/BUILD" \
    "$topdir/BUILDROOT" \
    "$topdir/RPMS" \
    "$topdir/SOURCES" \
    "$topdir/SPECS" \
    "$topdir/SRPMS"

rpmbuild -bb \
    --define "_topdir $topdir" \
    --define "pkg_version $rpm_version" \
    --define "pkg_release $pkg_release" \
    --define "repo_root $repo_root" \
    "$repo_root/packaging/fedora/handfast.spec"

mkdir -p "$out"
shopt -s nullglob
built_rpms=("$topdir"/RPMS/*/*.rpm)
shopt -u nullglob

if [ "${#built_rpms[@]}" -eq 0 ]; then
    echo "error: rpmbuild produced no .rpm artifacts" >&2
    exit 1
fi

cp -f "${built_rpms[@]}" "$out/"
