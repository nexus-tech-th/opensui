#!/usr/bin/env bash
# Extract a canonical Unix release archive and prove that its binary runs.
# Linux builds additionally print and validate their shared-library boundary.
set -euo pipefail

fail() {
    printf 'check-binary: error: %s\n' "$*" >&2
    exit 1
}

need_command() {
    command -v "$1" >/dev/null 2>&1 || fail "required command '$1' is missing"
}

if [[ $# -ne 3 ]]; then
    printf 'usage: %s <archive-path> <bare-version> <target-triple>\n' "$0" >&2
    exit 2
fi

archive_path=$1
version=$2
target=$3

[[ -f "$archive_path" ]] || fail "archive does not exist: $archive_path"
[[ -n "$version" ]] || fail 'version is empty'
[[ -n "$target" ]] || fail 'target triple is empty'
need_command tar

case $archive_path in
    *.tar.gz) ;;
    *) fail "Unix binary checks expect a .tar.gz archive: $archive_path" ;;
esac

tmp_dir=$(mktemp -d)
cleanup() {
    rm -rf "$tmp_dir"
}
trap cleanup EXIT INT TERM

tar -xzf "$archive_path" -C "$tmp_dir"
binary="$tmp_dir/opensui"
[[ -f "$binary" && -x "$binary" ]] || fail 'archive did not extract an executable top-level opensui binary'

if ! version_output=$("$binary" --version 2>&1); then
    printf '%s\n' "$version_output" >&2
    fail 'opensui --version exited non-zero'
fi
expected_version_output="opensui $version"
if [[ "$version_output" != "$expected_version_output" ]]; then
    fail "opensui --version printed '$version_output', expected '$expected_version_output'"
fi
printf 'check-binary: version self-check passed: %s\n' "$version_output"

if [[ $target == *-unknown-linux-gnu ]]; then
    need_command ldd
    need_command objdump
    need_command sort

    if ! ldd_output=$(ldd "$binary" 2>&1); then
        printf '%s\n' "$ldd_output" >&2
        fail 'ldd failed for the Linux release binary'
    fi
    printf 'check-binary: ldd output for %s:\n%s\n' "$target" "$ldd_output"

    unexpected_libraries=''
    while IFS= read -r line; do
        [[ -n "$line" ]] || continue
        read -r library_path _ <<<"$line"
        library_name=${library_path##*/}
        case $library_name in
            linux-vdso.so.*|libc.so.*|libm.so.*|libpthread.so.*|libdl.so.*|librt.so.*|libgcc_s.so.*|ld-linux-x86-64.so.*|ld-linux-aarch64.so.*|ld-linux.so.*) ;;
            *) unexpected_libraries+="${line}"$'\n' ;;
        esac
    done <<<"$ldd_output"

    if [[ -n "$unexpected_libraries" ]]; then
        printf 'check-binary: unexpected shared libraries outside the glibc/libgcc family:\n%s' "$unexpected_libraries" >&2
        fail 'Linux release binary is not limited to the approved shared-library set'
    fi

    if ! objdump_output=$(objdump -T "$binary" 2>&1); then
        printf '%s\n' "$objdump_output" >&2
        fail 'objdump -T failed for the Linux release binary'
    fi
    highest_glibc=$(printf '%s\n' "$objdump_output" | awk '
        {
            for (i = 1; i <= NF; i++) {
                if ($i ~ /^\(GLIBC_[0-9]+\.[0-9]+/) {
                    gsub(/[()]/, "", $i)
                    print $i
                }
            }
        }
    ' | sort -Vu | tail -n 1)
    [[ -n "$highest_glibc" ]] || fail 'could not determine the highest GLIBC symbol version required by the binary'
    printf 'check-binary: highest required GLIBC symbol version: %s\n' "$highest_glibc"
    printf 'check-binary: Linux shared-library boundary passed\n'
fi
