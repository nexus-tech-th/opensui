#!/usr/bin/env bash
# Stage and verify the OpenSUI CLI sidecar binary for Tauri desktop bundling.
set -euo pipefail

fail() {
    printf 'stage-desktop-sidecar: error: %s\n' "$*" >&2
    exit 1
}

if [[ $# -lt 2 || $# -gt 3 ]]; then
    printf 'usage: %s <cli-archive-path> <target-triple> [dest-dir]\n' "$0" >&2
    exit 2
fi

archive_path=$1
target=$2
script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
root_dir=$(cd "$script_dir/../.." && pwd -P)
dest_dir=${3:-"$root_dir/apps/desktop/src-tauri/binaries"}

command -v python3 >/dev/null 2>&1 || fail "required command 'python3' is missing"

python3 "$script_dir/stage_desktop_sidecar.py" \
    --archive "$archive_path" \
    --target "$target" \
    --dest-dir "$dest_dir"

if [[ $target == *-pc-windows-msvc ]]; then
    staged_path="$dest_dir/opensui-${target}.exe"
else
    staged_path="$dest_dir/opensui-${target}"
fi

[[ -f "$staged_path" && -s "$staged_path" ]] || fail "staged sidecar is missing or empty: $staged_path"
if [[ $target != *-pc-windows-msvc ]]; then
    [[ -x "$staged_path" ]] || fail "staged Unix sidecar is not executable: $staged_path"
fi

if [[ $(uname -s) == Darwin && $target == *-apple-darwin ]]; then
    command -v lipo >/dev/null 2>&1 || fail "required command 'lipo' is missing"
    case $target in
        aarch64-apple-darwin) expected_arch=arm64 ;;
        x86_64-apple-darwin) expected_arch=x86_64 ;;
        *) fail "unsupported macOS target: $target" ;;
    esac
    actual_archs=$(lipo -archs "$staged_path")
    if [[ "$actual_archs" != "$expected_arch" ]]; then
        fail "macOS sidecar architecture mismatch: expected '$expected_arch', got '$actual_archs'"
    fi
fi
