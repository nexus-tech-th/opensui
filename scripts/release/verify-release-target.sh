#!/usr/bin/env bash
# Re-check, right before publishing, that the release tag still points at the commit
# this run built and tested, and that this commit is still contained in main. A long
# release run gives a tag (or main) time to move; `gh release create --verify-tag`
# only proves that a tag with this name exists.
set -euo pipefail

fail() {
    printf 'verify-release-target: error: %s\n' "$*" >&2
    exit 1
}

[[ -n "${RELEASE_TAG:-}" ]] || fail 'RELEASE_TAG is required'
[[ "$RELEASE_TAG" =~ ^v[0-9A-Za-z.+-]+$ ]] || fail "RELEASE_TAG has unexpected characters: '$RELEASE_TAG'"
[[ "${RELEASE_COMMIT:-}" =~ ^[0-9a-f]{40}([0-9a-f]{24})?$ ]] ||
    fail "RELEASE_COMMIT is not a full commit id: '${RELEASE_COMMIT:-}'"

script_dir=$(cd "$(dirname "$0")" && pwd)

# 1. The built commit must still be contained in main.
"$script_dir/fetch-main.sh"
"$script_dir/verify-tag-in-main.sh" "$RELEASE_COMMIT" refs/remotes/origin/main

# 2. The tag on origin must still resolve to the built commit. For an annotated tag
#    the peeled entry (^{}) names the commit; for a lightweight tag the plain one does.
listing=$(GIT_TERMINAL_PROMPT=0 git -c credential.helper= ls-remote origin \
    "refs/tags/$RELEASE_TAG" "refs/tags/$RELEASE_TAG^{}") ||
    fail "could not list refs/tags/$RELEASE_TAG on origin"
plain=$(awk -v ref="refs/tags/$RELEASE_TAG" '$2 == ref { print $1 }' <<<"$listing")
peeled=$(awk -v ref="refs/tags/$RELEASE_TAG^{}" '$2 == ref { print $1 }' <<<"$listing")
remote_commit=${peeled:-$plain}
[[ -n "$remote_commit" ]] || fail "tag $RELEASE_TAG does not exist on origin"
if [[ "$remote_commit" != "$RELEASE_COMMIT" ]]; then
    fail "tag $RELEASE_TAG now points at $remote_commit, but this run built $RELEASE_COMMIT; refusing to publish"
fi

printf 'verify-release-target: %s still points at %s, which is contained in main\n' "$RELEASE_TAG" "$RELEASE_COMMIT"
