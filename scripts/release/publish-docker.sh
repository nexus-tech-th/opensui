#!/usr/bin/env bash
# Publish the preverified OCI index unchanged. Only the tag-push job logs into GHCR.
set -euo pipefail

fail() {
    printf 'publish-docker: %s\n' "$*" >&2
    exit 1
}

[[ ${GITHUB_EVENT_NAME:-} == push && ${GITHUB_REF:-} == "refs/tags/${RELEASE_TAG:?}" &&
    "$RELEASE_TAG" == "v${RELEASE_VERSION:?}" ]] || fail "expected the release tag push"
[[ "$RELEASE_TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9a-zA-Z.-]+)?$ && ${#RELEASE_TAG} -le 128 ]] ||
    fail "invalid OCI release tag"
for digest in "${INDEX_DIGEST:?}" "${AMD64_DIGEST:?}" "${ARM64_DIGEST:?}"; do
    [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || fail "missing or invalid SHA-256 digest"
done

image="ghcr.io/${GITHUB_REPOSITORY,,}"
source_ref="oci:${1:?expected a verified image layout}:release"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export REGISTRY_AUTH_FILE="${DOCKER_CONFIG:-$HOME/.docker}/config.json"

# Hash the original bytes, never a pretty-printed or host-platform selection.
verify_digest() {
    local ref=$1 expected=$2 actual
    skopeo inspect --raw "$ref" > "$scratch/manifest"
    actual=$(sha256sum "$scratch/manifest")
    [[ "sha256:${actual%% *}" == "$expected" ]] || fail "digest mismatch for $ref"
}

verify_digest "$source_ref" "$INDEX_DIGEST"
jq -e --arg amd64 "$AMD64_DIGEST" --arg arm64 "$ARM64_DIGEST" '
    .mediaType == "application/vnd.oci.image.index.v1+json" and
    [.manifests[] | [.platform.os, .platform.architecture, .digest]] ==
        [["linux","amd64",$amd64], ["linux","arm64",$arm64]]
' "$scratch/manifest" >/dev/null || fail "index does not match tested platforms"

tags=("$RELEASE_TAG" "$RELEASE_VERSION")
if [[ "$RELEASE_VERSION" != *-* ]]; then
    tags+=(latest)
fi
for tag in "${tags[@]}"; do
    dest="docker://$image:$tag"
    skopeo copy --all --preserve-digests --digestfile "$scratch/$tag" "$source_ref" "$dest"
    [[ "$(<"$scratch/$tag")" == "$INDEX_DIGEST" ]] || fail "copy changed the digest for $tag"
    verify_digest "$dest" "$INDEX_DIGEST"
    if [[ "$tag" == "$RELEASE_TAG" ]]; then
        verify_digest "docker://$image@$AMD64_DIGEST" "$AMD64_DIGEST"
        verify_digest "docker://$image@$ARM64_DIGEST" "$ARM64_DIGEST"
    fi
done
echo "image=$image" >> "${GITHUB_OUTPUT:?}"
