#!/usr/bin/env bash
# Require the tagged commit to be an ancestor of the fetched main branch.
set -euo pipefail

fail() {
    printf 'verify-tag-in-main: error: %s\n' "$*" >&2
    exit 1
}

if [[ $# -ne 2 ]]; then
    printf 'usage: %s <tagged-commit-sha> <main-ref>\n' "$0" >&2
    exit 2
fi

tagged_commit=$1
main_ref=$2

[[ "$tagged_commit" =~ ^[0-9a-fA-F]{40,64}$ ]] || fail "tagged commit '$tagged_commit' is not a hexadecimal commit id"
git cat-file -e "$tagged_commit^{commit}" 2>/dev/null || fail "tagged commit object is not present locally: $tagged_commit"
git cat-file -e "$main_ref^{commit}" 2>/dev/null || fail "main branch ref is not present locally: $main_ref"

if ! git merge-base --is-ancestor "$tagged_commit" "$main_ref"; then
    fail "tagged commit $tagged_commit is not contained in $main_ref; refusing to publish"
fi

printf 'verify-tag-in-main: %s is contained in %s\n' "$tagged_commit" "$main_ref"
