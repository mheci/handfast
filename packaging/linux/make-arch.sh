#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
    echo "usage: $0 <version> <out-dir>" >&2
    exit 2
fi

version=$1
out=$2

script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd "$script_dir/../.." && pwd)
template="$repo_root/packaging/arch/PKGBUILD"

if [ ! -f "$repo_root/target/release/handfast" ]; then
    echo "error: missing $repo_root/target/release/handfast; run 'cargo run -p xtask -- build' first" >&2
    exit 1
fi

grep -qx 'pkgver=__VERSION__' "$template" || {
    echo "error: $template must carry pkgver=__VERSION__" >&2
    exit 1
}

pkgver=$(printf '%s' "$version" | tr '-' '_')
stage=$(mktemp -d /tmp/handfast-arch-XXXXXX)
trap 'rm -rf "$stage"' EXIT

chmod 0755 "$stage"
cp -f "$repo_root/target/release/handfast" "$stage/"
cp -f "$repo_root/README.md" "$repo_root/LICENSE-MIT" "$repo_root/THIRD-PARTY-NOTICES.md" "$stage/"
cp -f "$repo_root/packaging/linux/handfast.service" \
    "$repo_root/packaging/linux/handfast.desktop" \
    "$repo_root/packaging/linux/handfast.svg" \
    "$stage/"
sed "s/__VERSION__/${pkgver}/" "$template" > "$stage/PKGBUILD"

if [ "$(id -u)" -eq 0 ]; then
    if ! id -u builder >/dev/null 2>&1; then
        useradd -m builder
    fi
    chown -R builder:builder "$stage"
    su builder -c "cd '$stage' && COMPRESSZST=(zstd -c -T0 -19 -) PKGEXT='.pkg.tar.zst' makepkg -f --noconfirm"
else
    (
        cd "$stage"
        COMPRESSZST=(zstd -c -T0 -19 -) PKGEXT='.pkg.tar.zst' makepkg -f --noconfirm
    )
fi

mkdir -p "$out"
shopt -s nullglob
built_pkgs=("$stage"/handfast-bin-[0-9]*.pkg.tar.*)
shopt -u nullglob

if [ "${#built_pkgs[@]}" -eq 0 ]; then
    echo "error: makepkg produced no handfast-bin-*.pkg.tar.* artifacts" >&2
    exit 1
fi

cp -f "${built_pkgs[@]}" "$out/"
