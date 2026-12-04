#!/usr/bin/env bash
# Pre-publish macOS arm64 installer proof: loopback download, checksum verification,
# version self-check, and a real loopback daemon health check. No browser is used.
set -euo pipefail

if [[ $# -ne 2 ]]; then
    printf 'usage: %s <release-assets-dir> <release-tag>\n' "$0" >&2
    exit 2
fi

assets_dir=$1
release_tag=$2
root_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
work_dir=''
server_pid=''

fail() {
    printf 'test-macos-installer: error: %s\n' "$*" >&2
    for log in server.log install.log version.log daemon-check.log; do
        if [[ -n "$work_dir" && -f "$work_dir/$log" ]]; then
            printf -- '--- %s/%s ---\n' "$work_dir" "$log" >&2
            tail -n 200 "$work_dir/$log" >&2 || true
        fi
    done
    exit 1
}

cleanup() {
    if [[ -n "$server_pid" ]]; then
        kill -TERM "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    if [[ -n "$work_dir" && -d "$work_dir" ]]; then
        rm -rf "$work_dir"
    fi
}
trap cleanup EXIT INT TERM

need_command() {
    command -v "$1" >/dev/null 2>&1 || fail "required command '$1' is missing"
}

[[ $(uname -s) == Darwin ]] || fail 'this installer proof must run on macOS'
case $(uname -m) in
    arm64|aarch64) ;;
    *) fail "this installer proof must run on arm64 macOS, got $(uname -m)" ;;
esac
[[ -d "$assets_dir" ]] || fail "release asset directory does not exist: $assets_dir"
[[ $release_tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)*$ ]] || fail "invalid release tag '$release_tag'"
archive_name="opensui-$release_tag-aarch64-apple-darwin.tar.gz"
[[ -f "$assets_dir/$archive_name" ]] || fail "missing macOS arm64 archive: $assets_dir/$archive_name"
[[ -f "$assets_dir/SHA256SUMS.txt" ]] || fail "missing SHA256SUMS.txt in $assets_dir"

need_command cmp
need_command curl
need_command env
need_command node
need_command sh
node_bin=$(command -v node)

temp_base=${RUNNER_TEMP:-${TMPDIR:-/tmp}}
work_dir=$(mktemp -d "$temp_base/opensui-macos-install.XXXXXX")
chmod 0700 "$work_dir"
serve_root="$work_dir/serve-root"
version_dir="$serve_root/download/$release_tag"
mkdir -p "$version_dir"
cp "$assets_dir"/* "$version_dir"/

"$node_bin" "$root_dir/scripts/release/serve-release.mjs" \
    --root "$serve_root" \
    --port-file "$work_dir/server.port" \
    >"$work_dir/server.log" 2>&1 &
server_pid=$!
server_port=''
for ((attempt = 0; attempt < 100; attempt++)); do
    if [[ -s "$work_dir/server.port" ]]; then
        server_port=$(tr -d '\r\n' <"$work_dir/server.port")
        break
    fi
    kill -0 "$server_pid" 2>/dev/null || fail 'loopback release server exited before reporting its port'
    sleep 0.1
done
[[ -n "$server_port" ]] || fail 'loopback release server did not report its port within 10 seconds'
base_url="http://127.0.0.1:$server_port"
curl -fsS --connect-timeout 2 --max-time 10 \
    "$base_url/download/$release_tag/SHA256SUMS.txt" \
    -o "$work_dir/served-SHA256SUMS.txt" || fail 'could not download SHA256SUMS.txt from loopback server'
cmp -s "$work_dir/served-SHA256SUMS.txt" "$assets_dir/SHA256SUMS.txt" ||
    fail 'loopback server returned a different SHA256SUMS.txt'

install_prefix="$work_dir/prefix"
data_dir="$work_dir/data"
home_dir="$work_dir/home"
tmp_dir="$work_dir/tmp"
mkdir -p "$home_dir" "$tmp_dir"
if ! env -i \
    PATH=/usr/local/bin:/usr/bin:/bin \
    HOME="$home_dir" \
    LANG=C.UTF-8 \
    TMPDIR="$tmp_dir" \
    OPENSUI_DATA_DIR="$data_dir" \
    OPENSUI_INSTALL_BASE_URL="$base_url" \
    sh "$root_dir/scripts/install.sh" \
    --version "$release_tag" \
    --mode cli \
    --prefix "$install_prefix" \
    --no-service \
    --no-modify-path \
    --yes \
    >"$work_dir/install.log" 2>&1; then
    fail 'install.sh failed against the loopback release server'
fi

grep -q 'SHA-256 checksum verified' "$work_dir/install.log" ||
    fail 'installer did not verify the archive SHA-256 checksum'
[[ -x "$install_prefix/opensui" ]] || fail 'installer did not produce an executable opensui binary'

if ! version_output=$(env -i \
    PATH=/usr/local/bin:/usr/bin:/bin \
    HOME="$home_dir" \
    LANG=C.UTF-8 \
    "$install_prefix/opensui" --version 2>&1); then
    printf '%s\n' "$version_output" >"$work_dir/version.log"
    fail 'installed opensui --version exited non-zero'
fi
printf '%s\n' "$version_output" >"$work_dir/version.log"
expected_version_output="opensui ${release_tag#v}"
[[ "$version_output" == "$expected_version_output" ]] ||
    fail "opensui --version printed '$version_output', expected '$expected_version_output'"

daemon_home="$work_dir/daemon-home"
mkdir -p "$daemon_home"
if ! "$node_bin" "$root_dir/scripts/release/check-daemon.mjs" \
    --binary "$install_prefix/opensui" \
    --data-dir "$data_dir" \
    --home "$daemon_home" \
    >"$work_dir/daemon-check.log" 2>&1; then
    fail 'installed daemon did not report the expected /health service identity'
fi

printf 'test-macos-installer: loopback install, checksum, version, and daemon health checks passed\n'
