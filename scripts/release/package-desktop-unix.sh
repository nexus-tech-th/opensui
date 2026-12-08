#!/usr/bin/env bash
# Copy Tauri-produced macOS/Linux desktop bundles into canonical release asset names.
set -euo pipefail

fail() {
    printf 'package-desktop-unix: error: %s\n' "$*" >&2
    exit 1
}

if [[ $# -ne 4 ]]; then
    printf 'usage: %s <bundle-root> <target-triple> <bare-version> <dist-dir>\n' "$0" >&2
    exit 2
fi

bundle_root=$1
target=$2
version=$3
dist_dir=$4

[[ -d "$bundle_root" ]] || fail "Tauri bundle root does not exist: $bundle_root"
[[ -n "$version" ]] || fail 'version is empty'
mkdir -p "$dist_dir"

copy_exactly_one() {
    local source_dir=$1
    local extension=$2
    local asset_name=$3

    [[ -d "$source_dir" ]] || fail "Tauri bundle directory does not exist: $source_dir"
    shopt -s nullglob
    local matches=("$source_dir"/*."$extension")
    shopt -u nullglob
    if [[ ${#matches[@]} -ne 1 ]]; then
        fail "expected exactly one .$extension artifact under $source_dir (found ${#matches[@]})"
    fi
    [[ -f "${matches[0]}" ]] || fail "Tauri artifact is not a regular file: ${matches[0]}"

    cp "${matches[0]}" "$dist_dir/$asset_name"
    [[ -s "$dist_dir/$asset_name" ]] || fail "packaged desktop artifact is empty: $dist_dir/$asset_name"
    printf 'package-desktop-unix: packaged %s as %s\n' "${matches[0]}" "$dist_dir/$asset_name" >&2
}

case $target in
    aarch64-apple-darwin|x86_64-apple-darwin)
        copy_exactly_one "$bundle_root/dmg" dmg "opensui-desktop-v${version}-${target}.dmg"
        ;;
    x86_64-unknown-linux-gnu)
        copy_exactly_one "$bundle_root/deb" deb "opensui-desktop-v${version}-${target}.deb"
        copy_exactly_one "$bundle_root/appimage" AppImage "opensui-desktop-v${version}-${target}.AppImage"
        ;;
    *)
        fail "unsupported Unix desktop target triple: $target"
        ;;
esac
