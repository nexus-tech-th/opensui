#!/usr/bin/env bash
# Resolve and validate release metadata for a tag publish or a workflow-dispatch dry run.
set -euo pipefail

fail() {
    printf 'resolve-release: error: %s\n' "$*" >&2
    exit 1
}

if [[ $# -ne 4 ]]; then
    printf 'usage: %s <event-name> <git-ref> <git-ref-name> <repository-root>\n' "$0" >&2
    exit 2
fi

event_name=$1
git_ref=$2
git_ref_name=$3
repo_root=$4

workspace_version=$(awk '
    /^\[workspace\.package\]/ { in_package = 1; next }
    /^\[/ { in_package = 0 }
    in_package && /^version = / {
        gsub(/"/, "", $3)
        print $3
        exit
    }
' "$repo_root/Cargo.toml")
[[ -n "$workspace_version" ]] || fail 'could not resolve [workspace.package].version from Cargo.toml'

case $event_name in
    push)
        case $git_ref in
            refs/tags/v*) ;;
            *) fail "push event ref '$git_ref' is not a version tag" ;;
        esac
        tag=$git_ref_name
        version=${tag#v}
        mode=publish
        ;;
    workflow_dispatch)
        version=$workspace_version
        tag="v$version"
        mode=dry-run
        ;;
    *)
        fail "unsupported release workflow event '$event_name'"
        ;;
esac

# Require OCI/Docker-tag-safe semver (no '+' build metadata, since OCI tags allow only [A-Za-z0-9_.-]).
semver_regex='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$'
if [[ ! "$version" =~ $semver_regex ]]; then
    fail "invalid release version '$version'; use semver without '+' build metadata such as 0.1.0 or 0.1.0-rc.1"
fi

if [[ $event_name == push && $tag != "v$version" ]]; then
    fail "release tag '$tag' is not exactly v$version"
fi

if [[ "$version" != "$workspace_version" ]]; then
    fail "release version '$version' does not match [workspace.package].version '$workspace_version' in Cargo.toml; refusing to publish divergent artifacts"
fi

# Check the release checkout before emitting metadata for any channel, even
# during rehearsals and when npm publication is disabled.
RELEASE_TAG="$tag" node "$(dirname "$0")/npm_packages.mjs" verify-launcher "$repo_root/packages/cli/package.json"

notes_file="$repo_root/docs/releases/$tag.md"
if [[ ! -f "$notes_file" ]]; then
    if [[ $mode == publish ]]; then
        fail "release notes file is missing: docs/releases/$tag.md"
    fi
    printf '::warning::dry run only: release notes file is missing: docs/releases/%s.md\n' "$tag" >&2
fi

prerelease=false
if [[ $version == *-* ]]; then
    prerelease=true
fi

emit() {
    if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
        printf '%s=%s\n' "$1" "$2" >>"$GITHUB_OUTPUT"
    else
        printf '%s=%s\n' "$1" "$2"
    fi
}

emit version "$version"
emit tag "$tag"
emit mode "$mode"
emit prerelease "$prerelease"
printf 'resolve-release: mode=%s version=%s tag=%s\n' "$mode" "$version" "$tag" >&2
