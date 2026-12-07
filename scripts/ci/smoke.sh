#!/usr/bin/env bash
# End-to-end installer and first-run smoke test for the Linux x86_64 OpenSUI binary.
#
# Local run from the repository root:
#   pnpm --dir apps/web-ui install --frozen-lockfile
#   pnpm --dir apps/web-ui build
#   cargo build --release --locked --bin opensui --features embed-web-ui
#   CHROMIUM_PATH="$HOME/.cache/ms-playwright/chromium_headless_shell-1248/chrome-headless-shell-linux64/chrome-headless-shell" \
#     scripts/ci/smoke.sh
# In CI, install the matching Chromium headless shell with playwright-core and leave CHROMIUM_PATH unset.
# Scratch data stays under ${CARGO_TARGET_DIR:-target}/ci-scratch/smoke unless OPENSUI_SMOKE_SCRATCH_ROOT overrides it.
set -euo pipefail

ROOT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
cd "$ROOT_DIR"

TARGET_DIR=${CARGO_TARGET_DIR:-$ROOT_DIR/target}
SCRATCH_ROOT=${OPENSUI_SMOKE_SCRATCH_ROOT:-$TARGET_DIR/ci-scratch/smoke}
ARTIFACTS_DIR=${OPENSUI_SMOKE_ARTIFACTS_DIR:-$SCRATCH_ROOT/artifacts}
BINARY=${OPENSUI_SMOKE_BINARY:-$TARGET_DIR/release/opensui}
PREBUILT_ARCHIVE=${OPENSUI_SMOKE_ARCHIVE:-}
TARGET_TRIPLE=x86_64-unknown-linux-gnu
HTTP_PID=""
DAEMON_PID=""
RUN_SCRATCH=""

fail() {
    printf 'smoke: error: %s\n' "$*" >&2
    exit 1
}

need_command() {
    command -v "$1" >/dev/null 2>&1 || fail "required command '$1' is missing"
}

free_port() {
    python3 - <<'PY'
import socket

with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    print(sock.getsockname()[1])
PY
}

# Every network call and child command below is time-bounded, so a stalled daemon, server,
# installer or browser fails this script in minutes instead of burning the CI job timeout.
CURL_LIMITS=(--connect-timeout 5 --max-time 20)

# True while the process exists and is not a zombie. Linux-only, like the rest of this script.
process_running() {
    local stat
    stat=$(cat "/proc/$1/stat" 2>/dev/null) || return 1
    stat=${stat##*) }
    [[ "${stat%% *}" != Z ]]
}

# SIGTERM, a bounded grace period, then SIGKILL. `wait` runs only once the child has exited,
# so stopping a process that ignores SIGTERM can never block cleanup.
stop_pid() {
    local pid=$1
    local attempt
    [[ -n "$pid" ]] || return 0
    kill -TERM "$pid" 2>/dev/null || true
    for ((attempt = 0; attempt < 100; attempt++)); do
        process_running "$pid" || break
        sleep 0.1
    done
    if process_running "$pid"; then
        printf 'smoke: pid %s ignored SIGTERM for 10s; sending SIGKILL\n' "$pid" >&2
        kill -KILL "$pid" 2>/dev/null || true
        for ((attempt = 0; attempt < 50; attempt++)); do
            process_running "$pid" || break
            sleep 0.1
        done
    fi
    if ! process_running "$pid"; then
        wait "$pid" 2>/dev/null || true
    fi
}

# Polls url until it answers. Returns 0 when ready (body saved to $3), 1 if the process
# exited first, 2 after about 15 seconds without an answer.
probe_until_ready() {
    local url=$1
    local pid=$2
    local body_file=$3
    local attempt
    for ((attempt = 0; attempt < 150; attempt++)); do
        process_running "$pid" || return 1
        if curl -fsS --connect-timeout 1 --max-time 2 "$url" -o "$body_file" 2>/dev/null; then
            return 0
        fi
        sleep 0.1
    done
    return 2
}

assert_grep() {
    local needle=$1
    local file=$2
    grep -q -- "$needle" "$file" || fail "expected '$needle' in $file"
}

cleanup() {
    stop_pid "$DAEMON_PID"
    stop_pid "$HTTP_PID"
    if [[ -n "$RUN_SCRATCH" && -d "$RUN_SCRATCH" ]]; then
        rm -rf "$RUN_SCRATCH"
    fi
}
trap cleanup EXIT INT TERM

need_command awk
need_command cmp
need_command curl
need_command grep
need_command node
NODE_BIN=$(command -v node)
need_command python3
need_command sed
need_command sha256sum
need_command tar
need_command timeout

[[ "$(uname -s)" == Linux ]] || fail 'this smoke test packages the Linux x86_64 archive and must run on Linux'
[[ "$(uname -m)" == x86_64 ]] || fail 'this smoke test installs the x86_64 archive and must run on x86_64'
if [[ -n "$PREBUILT_ARCHIVE" ]]; then
    [[ -f "$PREBUILT_ARCHIVE" ]] || fail "prebuilt release archive is missing: $PREBUILT_ARCHIVE"
else
    [[ -x "$BINARY" ]] || fail "release binary is missing or not executable: $BINARY (build it first)"
fi

mkdir -p "$SCRATCH_ROOT" "$ARTIFACTS_DIR"
RUN_SCRATCH=$(mktemp -d "$SCRATCH_ROOT/run.XXXXXX")
chmod 0700 "$RUN_SCRATCH"
: >"$ARTIFACTS_DIR/http-server.log"
: >"$ARTIFACTS_DIR/daemon.log"
: >"$ARTIFACTS_DIR/install-version.log"
: >"$ARTIFACTS_DIR/install-latest.log"
: >"$ARTIFACTS_DIR/status.log"
: >"$ARTIFACTS_DIR/doctor.log"
: >"$ARTIFACTS_DIR/browser.log"
rm -f \
    "$ARTIFACTS_DIR/01-locked.png" \
    "$ARTIFACTS_DIR/02-unlocked.png" \
    "$ARTIFACTS_DIR/03-reloaded.png" \
    "$ARTIFACTS_DIR/04-signed-in-by-link.png" \
    "$ARTIFACTS_DIR/05-link-spent.png" \
    "$ARTIFACTS_DIR/99-failure.png" \
    "$ARTIFACTS_DIR/link.log"

VERSION=$(awk '
    /^\[workspace\.package\]/ { in_package = 1; next }
    /^\[/ { in_package = 0 }
    in_package && /^version = / {
        gsub(/"/, "", $3)
        print $3
        exit
    }
' Cargo.toml)
[[ -n "$VERSION" ]] || fail 'could not resolve [workspace.package].version from Cargo.toml'
VERSION_TAG="v$VERSION"
ARCHIVE_NAME="opensui-$VERSION_TAG-$TARGET_TRIPLE.tar.gz"

if [[ -n "$PREBUILT_ARCHIVE" ]]; then
    printf 'smoke: using prebuilt archive %s\n' "$PREBUILT_ARCHIVE"
else
    printf 'smoke: packaging %s from %s\n' "$ARCHIVE_NAME" "$BINARY"
fi
RELEASE_ROOT="$RUN_SCRATCH/release"
VERSION_DIR="$RELEASE_ROOT/download/$VERSION_TAG"
LATEST_DIR="$RELEASE_ROOT/latest/download"
STAGE_DIR="$RUN_SCRATCH/stage"
mkdir -p "$VERSION_DIR" "$LATEST_DIR" "$STAGE_DIR"
if [[ -n "$PREBUILT_ARCHIVE" ]]; then
    [[ $(basename "$PREBUILT_ARCHIVE") == "$ARCHIVE_NAME" ]] ||
        fail "prebuilt archive must be named $ARCHIVE_NAME, got $(basename "$PREBUILT_ARCHIVE")"
    cp "$PREBUILT_ARCHIVE" "$VERSION_DIR/$ARCHIVE_NAME"
else
    cp "$BINARY" "$STAGE_DIR/opensui"
    chmod 0755 "$STAGE_DIR/opensui"
    tar -czf "$VERSION_DIR/$ARCHIVE_NAME" -C "$STAGE_DIR" opensui
fi
[[ $(tar -tzf "$VERSION_DIR/$ARCHIVE_NAME") == opensui ]] || fail 'archive entries are not exactly [opensui]'
(
    cd "$VERSION_DIR"
    sha256sum "$ARCHIVE_NAME" >SHA256SUMS.txt
    sha256sum --check SHA256SUMS.txt >/dev/null
)
cp "$VERSION_DIR/$ARCHIVE_NAME" "$VERSION_DIR/SHA256SUMS.txt" "$LATEST_DIR/"
printf 'smoke: verified canonical archive and SHA256SUMS.txt layout\n'

# Port 0 lets the kernel pick the port atomically; the unbuffered server reports it, so no
# other process can claim the port between choosing and binding it.
python3 -u -m http.server --bind 127.0.0.1 0 --directory "$RELEASE_ROOT" \
    >"$ARTIFACTS_DIR/http-server.log" 2>&1 &
HTTP_PID=$!
HTTP_PORT=""
for ((attempt = 0; attempt < 100; attempt++)); do
    HTTP_PORT=$(sed -n -E 's/^Serving HTTP on [^ ]+ port ([0-9]+) .*/\1/p' "$ARTIFACTS_DIR/http-server.log" | head -n 1)
    [[ -n "$HTTP_PORT" ]] && break
    process_running "$HTTP_PID" || fail 'release HTTP server exited before reporting its port'
    sleep 0.1
done
[[ -n "$HTTP_PORT" ]] || fail 'release HTTP server did not report its port within 10 seconds'
BASE_URL="http://127.0.0.1:$HTTP_PORT"
if ! probe_until_ready "$BASE_URL/download/$VERSION_TAG/SHA256SUMS.txt" "$HTTP_PID" "$RUN_SCRATCH/served-sums.txt"; then
    fail "release HTTP server did not become ready at $BASE_URL"
fi
cmp -s "$RUN_SCRATCH/served-sums.txt" "$VERSION_DIR/SHA256SUMS.txt" ||
    fail 'the loopback port answered with a different SHA256SUMS.txt than this run served'
printf 'smoke: serving release layout at loopback port %s\n' "$HTTP_PORT"

run_installer() {
    local prefix=$1
    local data_dir=$2
    local home_dir=$3
    local tmp_dir=$4
    local log_file=$5
    shift 5
    mkdir -p "$home_dir" "$tmp_dir"
    timeout --kill-after=10s 300 env -i \
        PATH=/usr/local/bin:/usr/bin:/bin \
        HOME="$home_dir" \
        LANG=C.UTF-8 \
        TMPDIR="$tmp_dir" \
        OPENSUI_DATA_DIR="$data_dir" \
        OPENSUI_INSTALL_BASE_URL="$BASE_URL" \
        sh scripts/install.sh "$@" --prefix "$prefix" --no-modify-path --no-service \
        >"$log_file" 2>&1
}

VERSION_PREFIX="$RUN_SCRATCH/version-bin"
VERSION_DATA="$RUN_SCRATCH/version-data"
VERSION_HOME="$RUN_SCRATCH/version-home"
VERSION_TMP="$RUN_SCRATCH/version-tmp"
if ! run_installer "$VERSION_PREFIX" "$VERSION_DATA" "$VERSION_HOME" "$VERSION_TMP" \
    "$ARTIFACTS_DIR/install-version.log" --version "$VERSION_TAG"; then
    fail 'versioned installer run failed or timed out; see install-version.log artifact'
fi
assert_grep 'SHA-256 checksum verified' "$ARTIFACTS_DIR/install-version.log"
assert_grep 'Initializing OpenSUI data directory' "$ARTIFACTS_DIR/install-version.log"
[[ -x "$VERSION_PREFIX/opensui" ]] || fail 'versioned install did not produce an executable binary'
[[ -s "$VERSION_DATA/state.sqlite" ]] || fail 'versioned install did not initialize SQLite state'
[[ -s "$VERSION_DATA/daemon.token" ]] || fail 'versioned install did not initialize the daemon token'
printf 'smoke: versioned installer path passed\n'

LATEST_PREFIX="$RUN_SCRATCH/latest-bin"
LATEST_DATA="$RUN_SCRATCH/latest-data"
LATEST_HOME="$RUN_SCRATCH/latest-home"
LATEST_TMP="$RUN_SCRATCH/latest-tmp"
if ! run_installer "$LATEST_PREFIX" "$LATEST_DATA" "$LATEST_HOME" "$LATEST_TMP" \
    "$ARTIFACTS_DIR/install-latest.log"; then
    fail 'latest installer run failed or timed out; see install-latest.log artifact'
fi
assert_grep "Resolved latest release: $VERSION_TAG" "$ARTIFACTS_DIR/install-latest.log"
assert_grep 'SHA-256 checksum verified' "$ARTIFACTS_DIR/install-latest.log"
[[ -x "$LATEST_PREFIX/opensui" ]] || fail 'latest install did not produce an executable binary'
[[ -s "$LATEST_DATA/state.sqlite" ]] || fail 'latest install did not initialize SQLite state'
[[ -s "$LATEST_DATA/daemon.token" ]] || fail 'latest install did not initialize the daemon token'
printf 'smoke: latest installer path passed\n'

DAEMON_HOME="$RUN_SCRATCH/daemon-home"
mkdir -p "$DAEMON_HOME"
# `opensui serve` does not report an OS-assigned port, so pick a free one and retry if another
# process takes it before the daemon binds. The /health identity check plus the liveness check
# below make sure every later request reaches this run's daemon, not some other listener.
DAEMON_PORT=""
DAEMON_URL=""
for ((attempt = 1; attempt <= 5; attempt++)); do
    candidate_port=$(free_port)
    printf '=== daemon start attempt %s on loopback port %s\n' "$attempt" "$candidate_port" >>"$ARTIFACTS_DIR/daemon.log"
    env -i \
        PATH=/usr/local/bin:/usr/bin:/bin \
        HOME="$DAEMON_HOME" \
        LANG=C.UTF-8 \
        OPENSUI_DATA_DIR="$VERSION_DATA" \
        "$VERSION_PREFIX/opensui" serve --bind "127.0.0.1:$candidate_port" \
        >>"$ARTIFACTS_DIR/daemon.log" 2>&1 &
    DAEMON_PID=$!
    probe_status=0
    probe_until_ready "http://127.0.0.1:$candidate_port/health" "$DAEMON_PID" "$RUN_SCRATCH/health.json" ||
        probe_status=$?
    if [[ "$probe_status" -eq 0 ]]; then
        DAEMON_PORT=$candidate_port
        DAEMON_URL="http://127.0.0.1:$DAEMON_PORT"
        break
    fi
    if [[ "$probe_status" -eq 1 ]] && grep -qiE 'address already in use|os error 98' "$ARTIFACTS_DIR/daemon.log"; then
        stop_pid "$DAEMON_PID"
        DAEMON_PID=""
        printf 'smoke: loopback port %s was taken before the daemon bound it; retrying\n' "$candidate_port"
        continue
    fi
    fail 'OpenSUI daemon exited or did not become ready; see daemon.log artifact'
done
[[ -n "$DAEMON_URL" ]] || fail 'could not start the OpenSUI daemon on a free loopback port after 5 attempts'
grep -q '"service":"opensui-server"' "$RUN_SCRATCH/health.json" ||
    fail "the process answering $DAEMON_URL/health is not an OpenSUI daemon"
process_running "$DAEMON_PID" || fail 'the OpenSUI daemon exited right after becoming healthy'
printf 'smoke: daemon is healthy at loopback port %s\n' "$DAEMON_PORT"

curl -fsS "${CURL_LIMITS[@]}" "$DAEMON_URL/" -o "$RUN_SCRATCH/root.html" || fail 'GET / failed or timed out'
grep -qi '<html' "$RUN_SCRATCH/root.html" || fail 'GET / did not return HTML'

UNAUTHORIZED_CODE=$(curl -sS "${CURL_LIMITS[@]}" -o "$RUN_SCRATCH/agents-unauthorized.json" -w '%{http_code}' "$DAEMON_URL/api/agents") ||
    fail 'unauthenticated /api/agents request failed or timed out'
[[ "$UNAUTHORIZED_CODE" == 401 ]] || fail "unauthenticated /api/agents returned $UNAUTHORIZED_CODE, expected 401"

PREVIOUS_UMASK=$(umask)
umask 077
AUTH_HEADER_FILE="$RUN_SCRATCH/daemon-auth-header"
TOKEN_VALUE=$(tr -d '\r\n' <"$VERSION_DATA/daemon.token")
printf 'Authorization: Bearer %s\n' "$TOKEN_VALUE" >"$AUTH_HEADER_FILE"
chmod 0600 "$AUTH_HEADER_FILE"
unset TOKEN_VALUE
umask "$PREVIOUS_UMASK"
[[ $(stat -c '%a' "$AUTH_HEADER_FILE") == 600 ]] || fail 'daemon Authorization header file is not mode 0600'
AUTHORIZED_CODE=$(curl -sS "${CURL_LIMITS[@]}" -H @"$AUTH_HEADER_FILE" -o "$RUN_SCRATCH/agents-authorized.json" -w '%{http_code}' "$DAEMON_URL/api/agents") ||
    fail 'authenticated /api/agents request failed or timed out'
[[ "$AUTHORIZED_CODE" == 200 ]] || fail "authenticated /api/agents returned $AUTHORIZED_CODE, expected 200"
printf 'smoke: daemon bearer authorization boundary passed\n'

if ! timeout --kill-after=10s 120 env -i \
    PATH=/usr/local/bin:/usr/bin:/bin \
    HOME="$DAEMON_HOME" \
    LANG=C.UTF-8 \
    OPENSUI_DATA_DIR="$VERSION_DATA" \
    OPENSUI_DAEMON_URL="$DAEMON_URL" \
    "$VERSION_PREFIX/opensui" status >"$ARTIFACTS_DIR/status.log" 2>&1; then
    fail 'opensui status failed or timed out; see status.log artifact'
fi
if ! timeout --kill-after=10s 120 env -i \
    PATH=/usr/local/bin:/usr/bin:/bin \
    HOME="$DAEMON_HOME" \
    LANG=C.UTF-8 \
    OPENSUI_DATA_DIR="$VERSION_DATA" \
    OPENSUI_DAEMON_URL="$DAEMON_URL" \
    "$VERSION_PREFIX/opensui" doctor >"$ARTIFACTS_DIR/doctor.log" 2>&1; then
    fail 'opensui doctor failed or timed out; see doctor.log artifact'
fi
printf 'smoke: opensui status and doctor passed\n'

# One-click sign-in: mint links with the installed CLI (it reads the daemon token from the data
# dir) and hand only the local link to the browser through an owner-only file. The single-use
# code never reaches the logs or the uploaded artifacts.
SIGNIN_URL_FILE="$RUN_SCRATCH/signin-url"
LINKS_JSON="$RUN_SCRATCH/sign-in-links.json"
PREVIOUS_UMASK=$(umask)
umask 077
link_status=0
timeout --kill-after=10s 120 env -i \
    PATH=/usr/local/bin:/usr/bin:/bin \
    HOME="$DAEMON_HOME" \
    LANG=C.UTF-8 \
    OPENSUI_DATA_DIR="$VERSION_DATA" \
    OPENSUI_DAEMON_URL="$DAEMON_URL" \
    "$VERSION_PREFIX/opensui" link --json >"$LINKS_JSON" 2>"$RUN_SCRATCH/link.stderr" || link_status=$?
if [[ "$link_status" -ne 0 ]]; then
    umask "$PREVIOUS_UMASK"
    # The raw stderr stays in the private run scratch: a broken daemon could echo sign-in
    # credentials in a shape no scrubber reliably recognises. The uploaded artifact is a fixed
    # note plus the exit status and any HTTP status code, nothing else.
    http_status=$(grep -oE 'HTTP [0-9]{3}' "$RUN_SCRATCH/link.stderr" 2>/dev/null | head -n 1 || :)
    printf 'opensui link --json failed (exit %s%s). Raw output is withheld because it may contain sign-in credentials.\n' \
        "$link_status" "${http_status:+, $http_status}" >"$ARTIFACTS_DIR/link.log"
    fail 'opensui link --json failed or timed out; see link.log artifact'
fi
rm -f "$RUN_SCRATCH/link.stderr"
if ! python3 - "$LINKS_JSON" "$SIGNIN_URL_FILE" "$DAEMON_URL" <<'PY'
import json
import os
import sys

links_path, out_path, base = sys.argv[1], sys.argv[2], sys.argv[3]
with open(links_path, encoding="utf-8") as handle:
    data = json.load(handle)
local = [link["url"] for link in data.get("links", []) if link.get("kind") == "local"]
if len(local) != 1 or not local[0].startswith(base + "/#signin="):
    sys.exit("opensui link did not return exactly one local sign-in link for this daemon")
if data.get("ttl_seconds") != 900:
    sys.exit("sign-in links must expire after 15 minutes")
state = data.get("remote_access", {}).get("tailscale", {}).get("state")
if state not in {"ready", "off", "not_installed", "not_connected", "error"}:
    sys.exit("remote_access.tailscale.state is missing or unknown")
fd = os.open(out_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
with os.fdopen(fd, "w", encoding="utf-8") as handle:
    handle.write(local[0])
PY
then
    umask "$PREVIOUS_UMASK"
    fail 'opensui link --json returned an unexpected shape'
fi
rm -f "$LINKS_JSON"
umask "$PREVIOUS_UMASK"
[[ $(stat -c '%a' "$SIGNIN_URL_FILE") == 600 ]] || fail 'sign-in link file is not mode 0600'
printf 'smoke: opensui link minted a one-click sign-in link\n'

BROWSER_HOME="$RUN_SCRATCH/browser-home"
BROWSER_TMP="$RUN_SCRATCH/browser-tmp"
BROWSER_CACHE="$RUN_SCRATCH/browser-cache"
mkdir -p "$BROWSER_HOME" "$BROWSER_TMP" "$BROWSER_CACHE"
browser_env=(
    env -i
    "PATH=/usr/local/bin:/usr/bin:/bin"
    "HOME=$BROWSER_HOME"
    "LANG=C.UTF-8"
    "TMPDIR=$BROWSER_TMP"
    "XDG_CACHE_HOME=$BROWSER_CACHE"
    "OPENSUI_SMOKE_URL=$DAEMON_URL"
    "OPENSUI_TOKEN_FILE=$VERSION_DATA/daemon.token"
    "OPENSUI_SIGNIN_URL_FILE=$SIGNIN_URL_FILE"
    "OPENSUI_SMOKE_ARTIFACTS_DIR=$ARTIFACTS_DIR"
)
if [[ -n "${CHROMIUM_PATH:-}" ]]; then
    browser_env+=("CHROMIUM_PATH=$CHROMIUM_PATH")
fi
if [[ -n "${PLAYWRIGHT_BROWSERS_PATH:-}" ]]; then
    browser_env+=("PLAYWRIGHT_BROWSERS_PATH=$PLAYWRIGHT_BROWSERS_PATH")
elif [[ -z "${CHROMIUM_PATH:-}" && -n "${HOME:-}" ]]; then
    # CI installs the headless shell into the runner's standard Playwright cache before
    # invoking this script. The daemon itself still uses only the isolated HOME above.
    browser_env+=("PLAYWRIGHT_BROWSERS_PATH=$HOME/.cache/ms-playwright")
fi
if ! timeout --kill-after=15s 300 "${browser_env[@]}" "$NODE_BIN" scripts/ci/smoke-browser.mjs >"$ARTIFACTS_DIR/browser.log" 2>&1; then
    fail 'headless browser smoke failed or timed out; see browser.log and screenshot artifacts'
fi
for screenshot in 01-locked.png 02-unlocked.png 03-reloaded.png 04-signed-in-by-link.png 05-link-spent.png; do
    [[ -s "$ARTIFACTS_DIR/$screenshot" ]] || fail "browser smoke did not save $screenshot"
done
rm -f "$SIGNIN_URL_FILE"
printf 'smoke: headless browser sign-in link and token unlock checks passed\n'
printf 'smoke: all checks passed; artifacts are in %s\n' "$ARTIFACTS_DIR"
