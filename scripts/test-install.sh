#!/usr/bin/env bash
# End-to-end tests for scripts/install.sh. The installer itself is exercised
# through POSIX `sh`; this harness may use bash for orchestration convenience.
set -euo pipefail

ROOT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
INSTALLER="$ROOT_DIR/scripts/install.sh"
TMPROOT=$(mktemp -d "${TMPDIR:-/tmp}/opensui-installer-tests.XXXXXX")
SERVER_PID=""
TESTS_PASSED=0

cleanup() {
    if [[ -n "$SERVER_PID" ]]; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    rm -rf "$TMPROOT"
}
trap cleanup EXIT INT TERM

fail() {
    printf 'not ok - %s\n' "$*" >&2
    exit 1
}

pass() {
    TESTS_PASSED=$((TESTS_PASSED + 1))
    printf 'ok %d - %s\n' "$TESTS_PASSED" "$*"
}

need_command() {
    command -v "$1" >/dev/null 2>&1 || fail "required test dependency '$1' is missing"
}

assert_grep() {
    local needle=$1
    local file=$2
    grep -q -- "$needle" "$file" || {
        printf '%s\n' "--- $file ---" >&2
        cat "$file" >&2 || true
        fail "expected '$needle' in $file"
    }
}

need_command python3
need_command tar
need_command sh

sh -n "$INSTALLER" || fail 'sh -n syntax check failed'
pass 'sh -n syntax check'
if command -v dash >/dev/null 2>&1; then
    dash -n "$INSTALLER" || fail 'dash -n syntax check failed'
    pass 'dash -n strict POSIX syntax check'
fi
if command -v shellcheck >/dev/null 2>&1; then
    shellcheck --shell=sh "$INSTALLER" || fail 'shellcheck failed'
    pass 'shellcheck static analysis'
else
    printf 'info - shellcheck not installed; skipping optional static analysis\n'
fi

TEST_PATH=/usr/local/bin:/usr/bin:/bin
TEST_HOME="$TMPROOT/home"
mkdir -p "$TEST_HOME"

# Detection: SSH without a display must resolve to a headless server.
DETECT_OUT="$TMPROOT/detect-headless.out"
env -i PATH="$TEST_PATH" HOME="$TEST_HOME" \
    DISPLAY= WAYLAND_DISPLAY= SSH_CONNECTION='10.0.0.2 22 10.0.0.1 443' \
    OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 \
    sh "$INSTALLER" --detect-only >"$DETECT_OUT"
assert_grep '^PROFILE=headless-server$' "$DETECT_OUT"
assert_grep '^MODE=server$' "$DETECT_OUT"
assert_grep '^IS_SSH=true$' "$DETECT_OUT"
pass 'detect-only resolves simulated SSH host as headless server'

# Detection: an explicit simulated container wins even when a display variable exists.
DETECT_OUT="$TMPROOT/detect-container.out"
env -i PATH="$TEST_PATH" HOME="$TEST_HOME" \
    DISPLAY=':0' WAYLAND_DISPLAY= SSH_CONNECTION= \
    OPENSUI_TEST_CONTAINER=1 OPENSUI_TEST_WSL=0 \
    sh "$INSTALLER" --detect-only >"$DETECT_OUT"
assert_grep '^PROFILE=container$' "$DETECT_OUT"
assert_grep '^MODE=server$' "$DETECT_OUT"
assert_grep '^IS_CONTAINER=true$' "$DETECT_OUT"
pass 'detect-only resolves simulated container profile'

# Detection: a local display without SSH/container/WSL is a desktop.
DETECT_OUT="$TMPROOT/detect-desktop.out"
env -i PATH="$TEST_PATH" HOME="$TEST_HOME" \
    DISPLAY=':0' WAYLAND_DISPLAY= SSH_CONNECTION= \
    OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 \
    sh "$INSTALLER" --detect-only >"$DETECT_OUT"
assert_grep '^PROFILE=desktop$' "$DETECT_OUT"
assert_grep '^MODE=desktop$' "$DETECT_OUT"
assert_grep '^HAS_DISPLAY=true$' "$DETECT_OUT"
pass 'detect-only resolves simulated GUI desktop'

# Detection: CI=true suppresses GUI auto-selection even when a display variable exists.
DETECT_OUT="$TMPROOT/detect-ci.out"
env -i PATH="$TEST_PATH" HOME="$TEST_HOME" \
    CI=true DISPLAY=':0' WAYLAND_DISPLAY= SSH_CONNECTION= \
    OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 \
    sh "$INSTALLER" --detect-only >"$DETECT_OUT"
assert_grep '^IS_CI=true$' "$DETECT_OUT"
assert_grep '^HAS_DISPLAY=false$' "$DETECT_OUT"
assert_grep '^PROFILE=headless-server$' "$DETECT_OUT"
assert_grep '^MODE=server$' "$DETECT_OUT"
pass 'detect-only resolves CI=true as headless server'

# Detection: GitHub Actions sets GITHUB_ACTIONS=true even when CI is absent.
DETECT_OUT="$TMPROOT/detect-github-actions.out"
env -i PATH="$TEST_PATH" HOME="$TEST_HOME" \
    GITHUB_ACTIONS=true DISPLAY=':0' WAYLAND_DISPLAY= SSH_CONNECTION= \
    OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 \
    sh "$INSTALLER" --detect-only >"$DETECT_OUT"
assert_grep '^IS_CI=true$' "$DETECT_OUT"
assert_grep '^PROFILE=headless-server$' "$DETECT_OUT"
pass 'detect-only resolves GITHUB_ACTIONS=true as headless server'

# Dry-run in server mode must print a complete plan without creating the prefix.
DRY_BIN="$TMPROOT/dry-server-bin"
DRY_OUT="$TMPROOT/dry-server.out"
env -i PATH="$TEST_PATH" HOME="$TEST_HOME" OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 SSH_CONNECTION= DISPLAY= \
    sh "$INSTALLER" --dry-run --mode server --version v0.1.0 --prefix "$DRY_BIN" --no-modify-path >"$DRY_OUT"
assert_grep '^DRY_RUN=true$' "$DRY_OUT"
assert_grep '^MODE=server$' "$DRY_OUT"
assert_grep '^VERSION=v0.1.0$' "$DRY_OUT"
assert_grep "^INSTALL_DIR=$DRY_BIN\$" "$DRY_OUT"
assert_grep '^ARCHIVE_NAME=opensui-v0.1.0-.*\.tar\.gz$' "$DRY_OUT"
[[ ! -e "$DRY_BIN" ]] || fail 'server dry-run created its installation prefix'
pass 'dry-run prints server installation plan without mutation'

# A system service dry-run must disclose the dedicated unprivileged service user and exact CLI contract.
DRY_OUT="$TMPROOT/dry-system-service.out"
env -i PATH="$TEST_PATH" HOME="$TEST_HOME" OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 SSH_CONNECTION= DISPLAY= \
    sh "$INSTALLER" --dry-run --mode server --system --service --version v0.1.0 --no-modify-path >"$DRY_OUT"
assert_grep '^SYSTEM_INSTALL=true$' "$DRY_OUT"
assert_grep '^SERVICE_REQUEST=yes$' "$DRY_OUT"
assert_grep '^SYSTEM_SERVICE_USER=opensui$' "$DRY_OUT"
assert_grep 'service install --system --service-user opensui --start' "$DRY_OUT"
pass 'dry-run prints system service account and service-user contract'

# Dry-run in desktop mode likewise plans the CLI plus optional desktop artifact check.
DRY_BIN="$TMPROOT/dry-desktop-bin"
DRY_OUT="$TMPROOT/dry-desktop.out"
env -i PATH="$TEST_PATH" HOME="$TEST_HOME" OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 SSH_CONNECTION= DISPLAY=':0' \
    sh "$INSTALLER" --dry-run --mode desktop --version v0.1.0 --prefix "$DRY_BIN" --no-modify-path >"$DRY_OUT"
assert_grep '^DRY_RUN=true$' "$DRY_OUT"
assert_grep '^MODE=desktop$' "$DRY_OUT"
assert_grep '^DESKTOP_ASSET=' "$DRY_OUT"
assert_grep 'optional verified desktop artifact' "$DRY_OUT"
[[ ! -e "$DRY_BIN" ]] || fail 'desktop dry-run created its installation prefix'
pass 'dry-run prints desktop installation plan without mutation'

# Build a mock release whose layout and names exactly match the canonical contract.
OS_NAME=$(uname -s)
ARCH_NAME=$(uname -m)
case "$OS_NAME" in
    Linux) OS_PART=linux ;;
    Darwin) OS_PART=darwin ;;
    *) fail "unsupported test host OS $OS_NAME" ;;
esac
case "$ARCH_NAME" in
    x86_64|amd64) ARCH_PART=x86_64 ;;
    aarch64|arm64) ARCH_PART=aarch64 ;;
    *) fail "unsupported test host architecture $ARCH_NAME" ;;
esac
if [[ "$OS_PART" == linux ]]; then
    TARGET="$ARCH_PART-unknown-linux-gnu"
else
    TARGET="$ARCH_PART-apple-darwin"
fi
VERSION=v0.1.0
ARCHIVE_NAME="opensui-$VERSION-$TARGET.tar.gz"
RELEASE_ROOT="$TMPROOT/mock-release"
RELEASE_DIR="$RELEASE_ROOT/download/$VERSION"
STAGING_DIR="$TMPROOT/mock-staging"
mkdir -p "$RELEASE_DIR" "$STAGING_DIR"

cat >"$STAGING_DIR/opensui" <<'FAKEBIN'
#!/bin/sh
if [ -n "${OPENSUI_FAKE_ARGV_LOG:-}" ]; then
    printf '%s\n' "$*" >>"$OPENSUI_FAKE_ARGV_LOG"
fi
if [ "${1:-}" = "init" ]; then
    if [ -n "${OPENSUI_FAKE_INIT_LOG:-}" ]; then
        printf 'fake init executed\n' >>"$OPENSUI_FAKE_INIT_LOG"
    fi
    exit 0
fi
if [ "${1:-}" = "service" ] || [ "${1:-}" = "link" ] || [ "${1:-}" = "open" ]; then
    exit 0
fi
printf 'fake opensui executable\n'
exit 0
FAKEBIN
chmod 0755 "$STAGING_DIR/opensui"
tar -czf "$RELEASE_DIR/$ARCHIVE_NAME" -C "$STAGING_DIR" opensui
python3 - "$RELEASE_DIR/$ARCHIVE_NAME" "$RELEASE_DIR/SHA256SUMS.txt" <<'PY'
import hashlib
import pathlib
import sys

archive = pathlib.Path(sys.argv[1])
manifest = pathlib.Path(sys.argv[2])
digest = hashlib.sha256(archive.read_bytes()).hexdigest()
manifest.write_text(f"{digest}  {archive.name}\n", encoding="utf-8")
PY

SERVER_SCRIPT="$TMPROOT/mock_server.py"
PORT_FILE="$TMPROOT/mock-server.port"
cat >"$SERVER_SCRIPT" <<'PY'
import functools
import http.server
import pathlib
import socketserver
import sys

root = sys.argv[1]
port_file = pathlib.Path(sys.argv[2])
handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=root)

class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

with Server(("127.0.0.1", 0), handler) as httpd:
    port_file.write_text(str(httpd.server_address[1]), encoding="utf-8")
    httpd.serve_forever()
PY
python3 "$SERVER_SCRIPT" "$RELEASE_ROOT" "$PORT_FILE" >"$TMPROOT/mock-server.log" 2>&1 &
SERVER_PID=$!
for _ in $(seq 1 100); do
    [[ -s "$PORT_FILE" ]] && break
    sleep 0.05
done
[[ -s "$PORT_FILE" ]] || fail 'mock release server did not start'
PORT=$(cat "$PORT_FILE")
BASE_URL="http://127.0.0.1:$PORT"
pass 'loopback mock release server started'

GOOD_PREFIX="$TMPROOT/good-bin"
GOOD_OUT="$TMPROOT/good-install.out"
GOOD_ERR="$TMPROOT/good-install.err"
INIT_LOG="$TMPROOT/fake-init.log"
if ! env -i PATH="$TEST_PATH" HOME="$TEST_HOME" \
    OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 SSH_CONNECTION= DISPLAY= WAYLAND_DISPLAY= \
    OPENSUI_INSTALL_BASE_URL="$BASE_URL" OPENSUI_FAKE_INIT_LOG="$INIT_LOG" \
    sh "$INSTALLER" --prefix "$GOOD_PREFIX" --no-modify-path --mode server --version "$VERSION" --no-service \
    >"$GOOD_OUT" 2>"$GOOD_ERR"; then
    cat "$GOOD_OUT" >&2 || true
    cat "$GOOD_ERR" >&2 || true
    fail 'mock release installation exited non-zero'
fi
assert_grep 'SHA-256 checksum verified' "$GOOD_OUT"
[[ -x "$GOOD_PREFIX/opensui" ]] || fail 'installed opensui is not executable'
[[ -f "$INIT_LOG" ]] || fail 'installed binary init command was not executed'
assert_grep 'fake init executed' "$INIT_LOG"
[[ $("$GOOD_PREFIX/opensui") == 'fake opensui executable' ]] || fail 'installed binary does not execute correctly'
if compgen -G "$GOOD_PREFIX/.opensui-install.*" >/dev/null; then
    fail 'temporary atomic-install files were left behind'
fi
pass 'loopback release downloads, verifies, atomically installs, initializes, and executes'

# PATH profile updates must escape shell substitution metacharacters in installation directories.
WEIRD_PREFIX="$TMPROOT/weird-\`-\$-\\-\"-bin"
WEIRD_OUT="$TMPROOT/weird-install.out"
WEIRD_ERR="$TMPROOT/weird-install.err"
if ! env -i PATH="$TEST_PATH" HOME="$TEST_HOME" \
    OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 SSH_CONNECTION= DISPLAY= WAYLAND_DISPLAY= \
    OPENSUI_INSTALL_BASE_URL="$BASE_URL" \
    sh "$INSTALLER" --prefix "$WEIRD_PREFIX" --mode server --version "$VERSION" --no-service \
    >"$WEIRD_OUT" 2>"$WEIRD_ERR"; then
    cat "$WEIRD_OUT" >&2 || true
    cat "$WEIRD_ERR" >&2 || true
    fail 'mock release installation with metacharacter prefix exited non-zero'
fi
python3 - "$WEIRD_PREFIX" "$TEST_HOME/.profile" <<'PY'
import pathlib
import sys

prefix = sys.argv[1]
profile = pathlib.Path(sys.argv[2])
escaped = (
    prefix.replace("\\", "\\\\")
    .replace('"', '\\"')
    .replace("$", "\\$")
    .replace("`", "\\`")
)
expected = f'export PATH="{escaped}:$PATH"'
lines = profile.read_text(encoding="utf-8").splitlines()
if expected not in lines:
    print(f"missing expected PATH line: {expected!r}", file=sys.stderr)
    print(f"profile lines: {lines!r}", file=sys.stderr)
    sys.exit(1)
PY
pass 'shell profile PATH escaping covers backticks, dollars, quotes, and backslashes'

# Tamper the archive after the valid manifest has been written. The installer
# must reject it before extraction and must not install anything.
python3 - "$RELEASE_DIR/$ARCHIVE_NAME" <<'PY'
import pathlib
import sys

archive = pathlib.Path(sys.argv[1])
data = bytearray(archive.read_bytes())
data[min(20, len(data) - 1)] ^= 0x01
archive.write_bytes(data)
PY
BAD_PREFIX="$TMPROOT/bad-bin"
BAD_OUT="$TMPROOT/bad-install.out"
BAD_ERR="$TMPROOT/bad-install.err"
if env -i PATH="$TEST_PATH" HOME="$TEST_HOME" \
    OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 SSH_CONNECTION= DISPLAY= WAYLAND_DISPLAY= \
    OPENSUI_INSTALL_BASE_URL="$BASE_URL" \
    sh "$INSTALLER" --prefix "$BAD_PREFIX" --no-modify-path --mode server --version "$VERSION" --no-service \
    >"$BAD_OUT" 2>"$BAD_ERR"; then
    cat "$BAD_OUT" >&2 || true
    fail 'tampered archive unexpectedly installed successfully'
fi
assert_grep 'checksum mismatch' "$BAD_ERR"
[[ ! -e "$BAD_PREFIX/opensui" ]] || fail 'tampered binary was installed'
pass 'tampered archive fails closed and is not installed'

# A checksum-valid but unsafe archive must also fail before extraction. This
# proves archive validation is independent of transport/archive integrity.
rm -f "$STAGING_DIR/opensui"
ln -s /etc/passwd "$STAGING_DIR/opensui"
rm -f "$RELEASE_DIR/$ARCHIVE_NAME"
tar -czf "$RELEASE_DIR/$ARCHIVE_NAME" -C "$STAGING_DIR" opensui
python3 - "$RELEASE_DIR/$ARCHIVE_NAME" "$RELEASE_DIR/SHA256SUMS.txt" <<'PY'
import hashlib
import pathlib
import sys

archive = pathlib.Path(sys.argv[1])
manifest = pathlib.Path(sys.argv[2])
digest = hashlib.sha256(archive.read_bytes()).hexdigest()
manifest.write_text(f"{digest}  {archive.name}\n", encoding="utf-8")
PY
LINK_PREFIX="$TMPROOT/link-bin"
LINK_OUT="$TMPROOT/link-install.out"
LINK_ERR="$TMPROOT/link-install.err"
if env -i PATH="$TEST_PATH" HOME="$TEST_HOME" \
    OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 SSH_CONNECTION= DISPLAY= WAYLAND_DISPLAY= \
    OPENSUI_INSTALL_BASE_URL="$BASE_URL" \
    sh "$INSTALLER" --prefix "$LINK_PREFIX" --no-service --no-modify-path --mode server --version "$VERSION" \
    >"$LINK_OUT" 2>"$LINK_ERR"; then
    cat "$LINK_OUT" >&2 || true
    fail 'symlink archive unexpectedly installed successfully'
fi
assert_grep 'non-regular member' "$LINK_ERR"
[[ ! -e "$LINK_PREFIX/opensui" ]] || fail 'symlink archive member was installed'
pass 'checksum-valid symlink archive fails closed before extraction'

# A checksum-valid archive with more than 16 entries is rejected before extraction.
python3 - "$RELEASE_DIR/$ARCHIVE_NAME" "$RELEASE_DIR/SHA256SUMS.txt" <<'PY'
import hashlib
import io
import pathlib
import sys
import tarfile

archive = pathlib.Path(sys.argv[1])
manifest = pathlib.Path(sys.argv[2])
with tarfile.open(archive, "w:gz") as output:
    for index in range(17):
        name = "opensui" if index == 0 else f"filler-{index:02d}"
        data = b"fake\n"
        info = tarfile.TarInfo(name)
        info.size = len(data)
        info.mode = 0o755 if index == 0 else 0o644
        output.addfile(info, io.BytesIO(data))
digest = hashlib.sha256(archive.read_bytes()).hexdigest()
manifest.write_text(f"{digest}  {archive.name}\n", encoding="utf-8")
PY
COUNT_PREFIX="$TMPROOT/count-bin"
COUNT_OUT="$TMPROOT/count-install.out"
COUNT_ERR="$TMPROOT/count-install.err"
if env -i PATH="$TEST_PATH" HOME="$TEST_HOME" \
    OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 SSH_CONNECTION= DISPLAY= WAYLAND_DISPLAY= \
    OPENSUI_INSTALL_BASE_URL="$BASE_URL" \
    sh "$INSTALLER" --prefix "$COUNT_PREFIX" --no-modify-path --mode server --version "$VERSION" --no-service \
    >"$COUNT_OUT" 2>"$COUNT_ERR"; then
    cat "$COUNT_OUT" >&2 || true
    fail 'overpopulated archive unexpectedly installed successfully'
fi
assert_grep 'exceeding the 16-entry safety cap' "$COUNT_ERR"
[[ ! -e "$COUNT_PREFIX/opensui" ]] || fail 'overpopulated archive member was installed'
pass 'checksum-valid overpopulated archive fails closed before extraction'

# Restore the checksum-valid fake release after the archive hardening cases.
rm -f "$STAGING_DIR/opensui"
cp "$GOOD_PREFIX/opensui" "$STAGING_DIR/opensui"
chmod 0755 "$STAGING_DIR/opensui"
rm -f "$RELEASE_DIR/$ARCHIVE_NAME"
tar -czf "$RELEASE_DIR/$ARCHIVE_NAME" -C "$STAGING_DIR" opensui
printf '%s  %s
' "$(sha256sum "$RELEASE_DIR/$ARCHIVE_NAME" | awk '{print $1}')" "$ARCHIVE_NAME" >"$RELEASE_DIR/SHA256SUMS.txt"

# The automatic service path uses only the fake binary and records exact argv order.
SERVICE_PREFIX="$TMPROOT/service-bin"
SERVICE_OUT="$TMPROOT/service-install.out"
SERVICE_ERR="$TMPROOT/service-install.err"
ARGV_LOG="$TMPROOT/service-argv.log"
if ! env -i PATH="$TEST_PATH" HOME="$TEST_HOME"     OPENSUI_TEST_CONTAINER=0 OPENSUI_TEST_WSL=0 SSH_CONNECTION= DISPLAY= WAYLAND_DISPLAY=     OPENSUI_INSTALL_BASE_URL="$BASE_URL" OPENSUI_FAKE_ARGV_LOG="$ARGV_LOG"     sh "$INSTALLER" --prefix "$SERVICE_PREFIX" --no-modify-path --mode server --version "$VERSION"     >"$SERVICE_OUT" 2>"$SERVICE_ERR"; then
    cat "$SERVICE_OUT" >&2 || true
    cat "$SERVICE_ERR" >&2 || true
    fail 'automatic service-path installation exited non-zero'
fi
python3 - "$ARGV_LOG" <<'PYCHECK'
import pathlib
import sys
lines = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()
expected = ["init --no-next-steps", "service install --start", "link --wait 30"]
if lines[:3] != expected:
    print(f"unexpected fake argv order: {lines!r}", file=sys.stderr)
    sys.exit(1)
PYCHECK
if grep -q 'ssh -N -L\|pair start' "$SERVICE_OUT"; then
    fail 'installer next steps still contain ssh tunnel or pair start'
fi
pass 'automatic service path invokes init, service install, and link through the fake binary'

printf '\nAll %d installer end-to-end tests passed.\n' "$TESTS_PASSED"
