#!/usr/bin/env bash
# Package one Unix OpenSUI binary in the canonical release tar.gz layout.
set -euo pipefail

fail() {
    printf 'package-unix-archive: error: %s\n' "$*" >&2
    exit 1
}

if [[ $# -ne 4 ]]; then
    printf 'usage: %s <binary-path> <target-triple> <bare-version> <dist-dir>\n' "$0" >&2
    exit 2
fi

binary_path=$1
target=$2
version=$3
dist_dir=$4

[[ -f "$binary_path" ]] || fail "binary does not exist: $binary_path"
[[ -x "$binary_path" ]] || fail "binary is not executable: $binary_path"
[[ -n "$target" ]] || fail 'target triple is empty'
[[ -n "$version" ]] || fail 'version is empty'

archive="opensui-v${version}-${target}.tar.gz"
mkdir -p "$dist_dir"
stage_dir=$(mktemp -d)
tmp_archive="$dist_dir/.${archive}.tmp"
cleanup() {
    rm -rf "$stage_dir"
    rm -f "$tmp_archive"
}
trap cleanup EXIT INT TERM

cp "$binary_path" "$stage_dir/opensui"
chmod 0755 "$stage_dir/opensui"
tar -czf "$tmp_archive" -C "$stage_dir" opensui
entries=$(tar -tzf "$tmp_archive")
[[ "$entries" == opensui ]] || fail "archive entries are not exactly [opensui]: $entries"
mv "$tmp_archive" "$dist_dir/$archive"
printf 'package-unix-archive: wrote %s\n' "$dist_dir/$archive"
