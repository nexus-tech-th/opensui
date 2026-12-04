#!/usr/bin/env bash
# Copy the single Tauri-produced DMG into the canonical release asset layout.
set -euo pipefail

fail() {
    printf 'package-desktop-dmg: error: %s\n' "$*" >&2
    exit 1
}

if [[ $# -ne 3 ]]; then
    printf 'usage: %s <dmg-bundle-dir> <bare-version> <dist-dir>\n' "$0" >&2
    exit 2
fi

bundle_dir=$1
version=$2
dist_dir=$3

case $(uname -m) in
    arm64|aarch64) desktop_arch=aarch64 ;;
    x86_64|amd64) desktop_arch=x86_64 ;;
    *) fail "unsupported macOS runner architecture: $(uname -m)" ;;
esac

[[ -d "$bundle_dir" ]] || fail "Tauri build did not create DMG bundle directory $bundle_dir"
dmg_count=$(find "$bundle_dir" -maxdepth 1 -type f -name '*.dmg' | wc -l | tr -d '[:space:]')
if [[ "$dmg_count" != "1" ]]; then
    fail "Tauri build must produce exactly one DMG under $bundle_dir (found $dmg_count)"
fi
dmg_path=$(find "$bundle_dir" -maxdepth 1 -type f -name '*.dmg' | sort | head -n 1)
asset="opensui-desktop-v${version}-${desktop_arch}-apple-darwin.dmg"
mkdir -p "$dist_dir"
cp "$dmg_path" "$dist_dir/$asset"
[[ -s "$dist_dir/$asset" ]] || fail "packaged DMG is empty: $dist_dir/$asset"

if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    printf 'asset=%s\n' "$asset" >>"$GITHUB_OUTPUT"
else
    printf 'asset=%s\n' "$asset"
fi
printf 'package-desktop-dmg: packaged %s as %s\n' "$dmg_path" "$dist_dir/$asset" >&2
