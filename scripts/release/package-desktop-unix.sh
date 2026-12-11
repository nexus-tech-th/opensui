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
extract_dir=""
cleanup() {
    if [[ -n "$stage_dir" && -d "$stage_dir" ]]; then
        rm -rf "$stage_dir"
    fi
    if [[ -n "$extract_dir" && -d "$extract_dir" ]]; then
        rm -rf "$extract_dir"
    fi
}
trap cleanup EXIT INT TERM

verify_linux_elf_x86_64() {
    local binary_path=$1
    local label=$2
    local header_hex

    [[ -f "$binary_path" && -x "$binary_path" && -s "$binary_path" ]] ||
        fail "expected Linux executable $label is missing or empty: $binary_path"
    command -v od >/dev/null 2>&1 || fail "required command 'od' is missing"
    header_hex=$(od -An -tx1 -N20 "$binary_path" | tr -d ' \n')
    [[ "$header_hex" == 7f454c460201* ]] ||
        fail "Linux executable $label is not a 64-bit little-endian ELF binary: $binary_path"
    [[ "${header_hex:36:4}" == "3e00" ]] ||
        fail "Linux executable $label is not an x86_64 ELF binary (machine=${header_hex:36:4}): $binary_path"
}

verify_linux_deb() {
    local deb_dir=$1
    local asset_name=$2

    command -v dpkg-deb >/dev/null 2>&1 || fail "required command 'dpkg-deb' is missing"
    shopt -s nullglob
    local matches=("$deb_dir"/*.deb)
    shopt -u nullglob
    if [[ ${#matches[@]} -ne 1 ]]; then
        fail "expected exactly one .deb artifact under $deb_dir (found ${#matches[@]})"
    fi
    local deb_path=${matches[0]}
    [[ -f "$deb_path" ]] || fail "Tauri .deb artifact is not a regular file: $deb_path"

    local listing
    listing=$(dpkg-deb -c "$deb_path") || fail "dpkg-deb -c failed for $deb_path"
    for required_path in usr/bin/opensui-desktop usr/bin/opensui; do
        if ! printf '%s\n' "$listing" | awk -v target="$required_path" '
            {
                mode = $1
                size = $3
                path = $NF
                sub(/^\.\//, "", path)
                if (path == target && substr(mode, 1, 1) == "-" && substr(mode, 2, 3) ~ /x/ && (size + 0) > 0) {
                    found = 1
                }
            }
            END { exit(found ? 0 : 1) }
        '; then
            fail ".deb payload is missing regular executable /$required_path: $deb_path"
        fi
    done

    copy_exactly_one "$deb_dir" deb "$asset_name"
}

verify_linux_appimage() {
    local appimage_dir=$1
    local asset_name=$2

    shopt -s nullglob
    local matches=("$appimage_dir"/*.AppImage)
    shopt -u nullglob
    if [[ ${#matches[@]} -ne 1 ]]; then
        fail "expected exactly one .AppImage artifact under $appimage_dir (found ${#matches[@]})"
    fi
    local appimage_path=${matches[0]}
    [[ -f "$appimage_path" && -x "$appimage_path" ]] ||
        fail "Tauri .AppImage artifact is missing or not executable: $appimage_path"

    local abs_appimage
    abs_appimage=$(cd "$(dirname "$appimage_path")" && pwd -P)/${appimage_path##*/}
    extract_dir=$(mktemp -d)
    (
        cd "$extract_dir"
        env -u APPIMAGE_EXTRACT_AND_RUN "$abs_appimage" --appimage-extract >/dev/null
    ) || fail "failed to extract AppImage payload for sidecar verification: $appimage_path"

    local extracted_root="$extract_dir/squashfs-root"
    [[ -d "$extracted_root" ]] || fail "AppImage extraction produced no squashfs-root directory: $appimage_path"
    verify_linux_elf_x86_64 "$extracted_root/usr/bin/opensui-desktop" "desktop host"
    verify_linux_elf_x86_64 "$extracted_root/usr/bin/opensui" "opensui sidecar"

    copy_exactly_one "$appimage_dir" AppImage "$asset_name"
}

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

    local sidecar_path="$app_path/Contents/MacOS/opensui"
    [[ -f "$sidecar_path" && -x "$sidecar_path" && -s "$sidecar_path" ]] ||
        fail "expected macOS opensui sidecar executable is missing or empty: $sidecar_path"
    local sidecar_archs
    sidecar_archs=$(lipo -archs "$sidecar_path")
    if [[ "$sidecar_archs" != "$expected_arch" ]]; then
        fail "macOS opensui sidecar architecture mismatch: expected '$expected_arch', got '$sidecar_archs'"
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
    printf 'package-desktop-unix: packaged %s (%s, sidecar=%s) as %s\n' "$app_path" "$actual_archs" "$sidecar_archs" "$out_path" >&2
}

case $target in
    aarch64-apple-darwin)
        package_macos_dmg "$bundle_root/macos" arm64 "opensui-desktop-v${version}-${target}.dmg"
        ;;
    x86_64-apple-darwin)
        package_macos_dmg "$bundle_root/macos" x86_64 "opensui-desktop-v${version}-${target}.dmg"
        ;;
    x86_64-unknown-linux-gnu)
        verify_linux_deb "$bundle_root/deb" "opensui-desktop-v${version}-${target}.deb"
        verify_linux_appimage "$bundle_root/appimage" "opensui-desktop-v${version}-${target}.AppImage"
        ;;
    *)
        fail "unsupported Unix desktop target triple: $target"
        ;;
esac
