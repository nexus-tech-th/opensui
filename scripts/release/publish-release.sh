#!/usr/bin/env bash
# Draft-first GitHub Release publication. The release stays private until every
# asset is uploaded and the remote asset list exactly matches the canonical list.
set -euo pipefail

fail() {
    printf 'publish-release: error: %s\n' "$*" >&2
    exit 1
}

need_command() {
    command -v "$1" >/dev/null 2>&1 || fail "required command '$1' is missing"
}

if [[ $# -ne 1 ]]; then
    printf 'usage: %s <release-assets-dir>\n' "$0" >&2
    exit 2
fi

assets_dir=$1
[[ -d "$assets_dir" ]] || fail "release asset directory does not exist: $assets_dir"
[[ -n "${RELEASE_VERSION:-}" ]] || fail 'RELEASE_VERSION is required'
[[ -n "${RELEASE_TAG:-}" ]] || fail 'RELEASE_TAG is required'
[[ -n "${RELEASE_COMMIT:-}" ]] || fail 'RELEASE_COMMIT is required'
[[ -n "${GH_TOKEN:-}" ]] || fail 'GH_TOKEN is required'
need_command gh
need_command python3

notes_file="docs/releases/$RELEASE_TAG.md"
[[ -f "$notes_file" ]] || fail "release notes file is missing: $notes_file"

expected_file=$(mktemp)
actual_file=$(mktemp)
cleanup() {
    rm -f "$expected_file" "$actual_file"
}
trap cleanup EXIT INT TERM

validation_args=(
    --assets-dir "$assets_dir"
    --version "$RELEASE_VERSION"
    --write-asset-list "$expected_file"
)
case ${INCLUDE_DESKTOP:-false} in
    true) validation_args+=(--include-desktop) ;;
    false) ;;
    *) fail 'INCLUDE_DESKTOP must be exactly true or false when set' ;;
esac
case ${INCLUDE_UPDATER:-false} in
    true) validation_args+=(--include-updater) ;;
    false) ;;
    *) fail 'INCLUDE_UPDATER must be exactly true or false when set' ;;
esac
python3 scripts/release/validate_release_assets.py "${validation_args[@]}"

while IFS= read -r asset_name; do
    [[ -f "$assets_dir/$asset_name" ]] || fail "expected upload asset is missing: $assets_dir/$asset_name"
done <"$expected_file"

# The tag must still point at the commit this run built, and that commit must still be
# in main. Checked again right before the release becomes public.
scripts/release/verify-release-target.sh

# --verify-tag requires the already-pushed tag. The release is created as a draft;
# if any upload or comparison below fails, nothing public has been published.
gh release create "$RELEASE_TAG" \
    --draft \
    --verify-tag \
    --title "OpenSUI $RELEASE_TAG" \
    --notes-file "$notes_file"

while IFS= read -r asset_name; do
    gh release upload "$RELEASE_TAG" "$assets_dir/$asset_name"
done <"$expected_file"

gh release view "$RELEASE_TAG" --json assets >"$actual_file"
python3 scripts/release/check_uploaded_assets.py "$expected_file" "$actual_file"

if [[ $RELEASE_VERSION == *-* ]]; then
    release_kind=--prerelease
else
    release_kind=--latest
fi

scripts/release/verify-release-target.sh

# This is deliberately the final mutation: a partial or mismatched asset set can
# never become public because the draft flag is cleared only after exact verification.
gh release edit "$RELEASE_TAG" --draft=false "$release_kind"
printf 'publish-release: published OpenSUI %s with exact verified assets\n' "$RELEASE_TAG"
