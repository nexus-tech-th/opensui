#!/usr/bin/env bash
# Fetch origin/main using the workflow token through a process-local askpass helper.
# The token is never written to the repository, git configuration, stdout, or stderr.
set -euo pipefail

fail() {
    printf 'fetch-main: error: %s\n' "$*" >&2
    exit 1
}

command -v git >/dev/null 2>&1 || fail 'git is not installed'
[[ -n "${GH_TOKEN:-}" ]] || fail 'GH_TOKEN is required'

temp_base=${RUNNER_TEMP:-${TMPDIR:-/tmp}}
[[ -d "$temp_base" ]] || fail "temporary directory does not exist: $temp_base"
askpass=$(mktemp "$temp_base/opensui-git-askpass.XXXXXX")
cleanup() {
    rm -f "$askpass"
}
trap cleanup EXIT INT TERM

cat >"$askpass" <<'EOF'
#!/bin/sh
case ${1:-} in
    *sername*) printf '%s\n' 'x-access-token' ;;
    *) printf '%s\n' "${GH_TOKEN:-}" ;;
esac
EOF
chmod 0700 "$askpass"

GIT_TERMINAL_PROMPT=0 git \
    -c credential.helper= \
    -c core.askPass="$askpass" \
    fetch --no-tags --no-write-fetch-head \
    origin '+refs/heads/main:refs/remotes/origin/main' ||
    fail 'could not fetch origin/main with the workflow read-only token'

printf 'fetch-main: fetched refs/remotes/origin/main without persisting credentials\n'
