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

stage_dir=""
cleanup() {
    if [[ -n "$stage_dir" && -d "$stage_dir" ]]; then
        rm -rf "$stage_dir"
    fi
}
trap cleanup EXIT INT TERM

package_macos_dmg() {
    local macos_dir=$1
    local expected_arch=$2
    local asset_name=$3

    [[ -d "$macos_dir" ]] || fail "Tauri macOS bundle directory does not exist: $macos_dir"
    shopt -s nullglob
    local matches=("$macos_dir"/*.app)
    shopt -u nullglob
    if [[ ${#matches[@]} -ne 1 ]]; then
        fail "expected exactly one .app bundle under $macos_dir (found ${#matches[@]})"
    fi
    local app_path=${matches[0]}
    [[ -d "$app_path" ]] || fail "Tauri .app bundle is not a directory: $app_path"

    command -v plutil >/dev/null 2>&1 || fail "required command 'plutil' is missing"
    command -v lipo >/dev/null 2>&1 || fail "required command 'lipo' is missing"
    command -v ditto >/dev/null 2>&1 || fail "required command 'ditto' is missing"
    command -v hdiutil >/dev/null 2>&1 || fail "required command 'hdiutil' is missing"

    local info_plist="$app_path/Contents/Info.plist"
    [[ -f "$info_plist" ]] || fail "expected Info.plist is missing: $info_plist"
    local bundle_exec
    bundle_exec=$(plutil -extract CFBundleExecutable raw "$info_plist")
    if [[ -z "$bundle_exec" || "$bundle_exec" == */* || "$bundle_exec" == "." || "$bundle_exec" == ".." ]]; then
        fail "invalid CFBundleExecutable in $info_plist: '$bundle_exec'"
    fi
    local bin_path="$app_path/Contents/MacOS/$bundle_exec"
    [[ -f "$bin_path" ]] || fail "expected macOS desktop binary is missing: $bin_path"

    local actual_archs
    actual_archs=$(lipo -archs "$bin_path")
    if [[ "$actual_archs" != "$expected_arch" ]]; then
        fail "macOS desktop binary architecture mismatch: expected '$expected_arch', got '$actual_archs'"
    fi

    # Build the compressed UDIF DMG directly from a staged directory via `hdiutil create
    # -srcfolder -format UDZO`. This avoids mounting a read-write disk image under /Volumes,
    # eliminating macOS CI Spotlight/Finder `hdiutil: couldn't eject ... Resource busy` flakes.
    stage_dir=$(mktemp -d)
    ditto "$app_path" "$stage_dir/OpenSUI.app"
    ln -s /Applications "$stage_dir/Applications"

    local out_path="$dist_dir/$asset_name"
    hdiutil create \
        -volname "OpenSUI" \
        -srcfolder "$stage_dir" \
        -ov \
        -format UDZO \
        "$out_path"

    [[ -s "$out_path" ]] || fail "packaged DMG is empty: $out_path"
    printf 'package-desktop-unix: packaged %s (%s) as %s\n' "$app_path" "$actual_archs" "$out_path" >&2
}

case $target in
    aarch64-apple-darwin)
        package_macos_dmg "$bundle_root/macos" arm64 "opensui-desktop-v${version}-${target}.dmg"
        ;;
    x86_64-apple-darwin)
        package_macos_dmg "$bundle_root/macos" x86_64 "opensui-desktop-v${version}-${target}.dmg"
        ;;
    x86_64-unknown-linux-gnu)
        copy_exactly_one "$bundle_root/deb" deb "opensui-desktop-v${version}-${target}.deb"
        copy_exactly_one "$bundle_root/appimage" AppImage "opensui-desktop-v${version}-${target}.AppImage"
        ;;
    *)
        fail "unsupported Unix desktop target triple: $target"
        ;;
esac
