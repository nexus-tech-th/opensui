#!/usr/bin/env bash
# Offline fixture tests for controlled stdio MCP provisioning. No vendor MCP code is executed.
set -euo pipefail

ROOT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
TMPROOT=$(mktemp -d "${TMPDIR:-/tmp}/opensui-mcp-provision-test.XXXXXX")
TESTS_PASSED=0
cleanup() { rm -rf "$TMPROOT"; }
trap cleanup EXIT INT TERM

pass() {
  TESTS_PASSED=$((TESTS_PASSED + 1))
  printf 'ok %d - %s\n' "$TESTS_PASSED" "$*"
}
fail() {
  printf 'not ok - %s\n' "$*" >&2
  exit 1
}
assert_grep() {
  grep -q -- "$1" "$2" || { cat "$2" >&2 || true; fail "expected '$1' in $2"; }
}

sh -n "$ROOT_DIR/scripts/provision-mcp-stdio.sh"
node --check "$ROOT_DIR/scripts/provision-mcp-stdio.mjs" >/dev/null
NODE_BIN_DIR=$(dirname "$(command -v node)")
pass 'POSIX wrapper and Node provisioning script parse'

node "$ROOT_DIR/scripts/provision-mcp-stdio.mjs" --validate-sources >"$TMPROOT/validate.out"
assert_grep 'ok playwright' "$TMPROOT/validate.out"
assert_grep 'ok postgresql' "$TMPROOT/validate.out"
assert_grep 'ok discord' "$TMPROOT/validate.out"
assert_grep 'ok brave-search' "$TMPROOT/validate.out"
pass 'committed manifests lock exact npm bins and transitive integrity metadata'

DRY_ROOT="$TMPROOT/dry-root"
node "$ROOT_DIR/scripts/provision-mcp-stdio.mjs" --root "$DRY_ROOT" --app playwright --dry-run >"$TMPROOT/dry.out"
assert_grep 'plan playwright' "$TMPROOT/dry.out"
assert_grep '@playwright/mcp@0.0.86' "$TMPROOT/dry.out"
[[ ! -e "$DRY_ROOT" ]] || fail 'dry-run created installation root'
pass 'dry-run prints exact plan without mutation'

FIXTURE_SOURCE="$TMPROOT/source"
mkdir -p "$FIXTURE_SOURCE/fixture"
cat >"$FIXTURE_SOURCE/apps.json" <<'JSON'
{
  "schemaVersion": 1,
  "minimumNodeVersion": "22.0.0",
  "installRoot": "/usr/local/lib/opensui/mcp",
  "applications": [
    {
      "slug": "fixture",
      "npmPackage": "@fixture/mcp",
      "version": "1.0.0",
      "binName": "fixture-mcp",
      "binPath": "bin/mcp.js"
    }
  ]
}
JSON
cat >"$FIXTURE_SOURCE/fixture/package.json" <<'JSON'
{
  "name": "opensui-mcp-stdio-fixture",
  "version": "0.0.0",
  "private": true,
  "engines": { "node": ">=22" },
  "dependencies": { "@fixture/mcp": "1.0.0" }
}
JSON
cat >"$FIXTURE_SOURCE/fixture/package-lock.json" <<'JSON'
{
  "name": "opensui-mcp-stdio-fixture",
  "version": "0.0.0",
  "lockfileVersion": 3,
  "requires": true,
  "packages": {
    "": {
      "name": "opensui-mcp-stdio-fixture",
      "version": "0.0.0",
      "dependencies": { "@fixture/mcp": "1.0.0" },
      "engines": { "node": ">=22" }
    },
    "node_modules/@fixture/mcp": {
      "version": "1.0.0",
      "resolved": "https://registry.npmjs.org/@fixture/mcp/-/mcp-1.0.0.tgz",
      "integrity": "sha512-fixture",
      "bin": { "fixture-mcp": "bin/mcp.js" },
      "engines": { "node": ">=22" }
    }
  }
}
JSON

mkdir -p "$TMPROOT/bin"
cat >"$TMPROOT/bin/npm" <<'FAKE_NPM'
#!/bin/sh
printf 'ci\n' >>"__CALLS_FILE__"
while [ -f "__CALLS_FILE__.hold" ]; do sleep 0.02; done
printf '%s\n' "$@" >"__ARGS_FILE__"
env | sort >"__ENV_FILE__"
mkdir -p node_modules/@fixture/mcp/bin
cat >node_modules/@fixture/mcp/package.json <<'JSON'
{"name":"@fixture/mcp","version":"1.0.0","bin":{"fixture-mcp":"bin/mcp.js"}}
JSON
cat >node_modules/@fixture/mcp/bin/mcp.js <<'JS'
#!/usr/bin/env node
// benign fixture target; tests never execute it
JS
chmod 0755 node_modules/@fixture/mcp/bin/mcp.js
FAKE_NPM
sed -i "s|__CALLS_FILE__|$TMPROOT/npm.calls|g; s|__ARGS_FILE__|$TMPROOT/npm.args|g; s|__ENV_FILE__|$TMPROOT/npm.env|g" "$TMPROOT/bin/npm"
chmod 0755 "$TMPROOT/bin/npm"

export FAKE_NPM_ARGS="$TMPROOT/npm.args" FAKE_NPM_ENV="$TMPROOT/npm.env"
TARGET_ROOT="$TMPROOT/target"
PATH="$TMPROOT/bin:$NODE_BIN_DIR:/usr/local/bin:/usr/bin:/bin" \
OPENSUI_MCP_PROVISION_SOURCE_ROOT="$FIXTURE_SOURCE" \
NPM_CONFIG_TOKEN=fixture-should-not-propagate npm_config_token=fixture-should-not-propagate \
node "$ROOT_DIR/scripts/provision-mcp-stdio.mjs" --root "$TARGET_ROOT" --app fixture >"$TMPROOT/install.out"
assert_grep 'ok fixture: provisioned @fixture/mcp@1.0.0' "$TMPROOT/install.out"
BIN="$TARGET_ROOT/fixture/1.0.0/node_modules/@fixture/mcp/bin/mcp.js"
[[ -x "$BIN" ]] || fail 'fixture npm bin is not executable'
[[ -f "$TARGET_ROOT/fixture/1.0.0/opensui-provisioning.json" ]] || fail 'provisioning marker missing'
assert_grep '^--ignore-scripts$' "$FAKE_NPM_ARGS"
assert_grep '^--engine-strict=true$' "$FAKE_NPM_ARGS"
assert_grep '^--omit=dev$' "$FAKE_NPM_ARGS"
if grep -Ei 'token|password|secret' "$FAKE_NPM_ENV" >/dev/null; then
  cat "$FAKE_NPM_ENV" >&2
  fail 'secret-shaped npm environment reached package resolution'
fi
pass 'offline fixture installs with ignore-scripts engine-strict and a scrubbed npm environment'

PATH="$TMPROOT/bin:$NODE_BIN_DIR:/usr/local/bin:/usr/bin:/bin" \
OPENSUI_MCP_PROVISION_SOURCE_ROOT="$FIXTURE_SOURCE" \
node "$ROOT_DIR/scripts/provision-mcp-stdio.mjs" --root "$TARGET_ROOT" --app fixture >"$TMPROOT/reuse.out"
assert_grep 'already provisioned' "$TMPROOT/reuse.out"
pass 'existing valid versioned runtime is reused without reinstalling'

provision_fixture() {
  PATH="$TMPROOT/bin:$NODE_BIN_DIR:/usr/local/bin:/usr/bin:/bin" OPENSUI_MCP_PROVISION_SOURCE_ROOT="$FIXTURE_SOURCE" \
    node "$ROOT_DIR/scripts/provision-mcp-stdio.mjs" --root "$1" --app fixture "${@:2}"
}

initial_tree=$(readlink -f "$TARGET_ROOT/fixture/1.0.0")
cp "$TMPROOT/bin/npm" "$TMPROOT/bin/fixture-npm-ok"
sed -i 's/"version":"1.0.0"/"version":"0.0.1"/' "$TMPROOT/bin/npm"
if provision_fixture "$TARGET_ROOT" --force >"$TMPROOT/error.out" 2>&1; then fail 'invalid replacement published'; fi
assert_grep 'staged tree failed validation' "$TMPROOT/error.out"
[[ $(readlink -f "$TARGET_ROOT/fixture/1.0.0") == "$initial_tree" && -x "$BIN" ]] || fail 'previous runtime lost'
[[ -z $(find "$TARGET_ROOT" -name '.provision-work-*' -print -quit) ]] || fail 'failed provisioning left staging data'
mv "$TMPROOT/bin/fixture-npm-ok" "$TMPROOT/bin/npm"
provision_fixture "$TARGET_ROOT" --force >"$TMPROOT/refresh.out"
[[ $(readlink -f "$TARGET_ROOT/fixture/1.0.0") != "$initial_tree" && -x "$BIN" ]] || fail 'replacement not published'
pass 'a failed replacement preserves the active runtime and a successful one switches versions'

version_path="$TARGET_ROOT/fixture/1.0.0"
[[ -L "$version_path" ]] || fail 'fixture version must be a link'
unlink "$version_path"
mv "$initial_tree" "$version_path.previous"
provision_fixture "$TARGET_ROOT" >"$TMPROOT/recover.out"
[[ ! -L "$version_path" && -x "$BIN" ]] || fail 'interrupted legacy publication did not recover'
provision_fixture "$TARGET_ROOT" --force >"$TMPROOT/convert.out"
[[ -L "$version_path" && -x "$BIN" ]] || fail 'legacy directory was not converted'
pass 'an interrupted directory-format upgrade recovers before the next installation'

printf '{' >"$version_path/opensui-provisioning.json"
provision_fixture "$TARGET_ROOT" --force >"$TMPROOT/repair.out"
provision_fixture "$TARGET_ROOT" >"$TMPROOT/recheck.out"
assert_grep 'already provisioned' "$TMPROOT/recheck.out"
pass 'force repairs a runtime with unreadable provisioning metadata'

: >"$TMPROOT/npm.calls"
: >"$TMPROOT/npm.calls.hold"
provision_fixture "$TMPROOT/concurrent" >"$TMPROOT/concurrent-a.out" & first_pid=$!
for _ in {1..300}; do
  [[ -s "$TMPROOT/npm.calls" ]] && break
  sleep 0.02
done
[[ -s "$TMPROOT/npm.calls" ]] || fail 'first provision did not reach npm'
if /usr/bin/flock --nonblock "$TMPROOT/concurrent/fixture" true; then
  fail 'provisioning released the directory lock before installation finished'
fi
provision_fixture "$TMPROOT/concurrent" >"$TMPROOT/concurrent-b.out" & second_pid=$!
rm "$TMPROOT/npm.calls.hold"
wait "$first_pid"
wait "$second_pid"
[[ $(wc -l <"$TMPROOT/npm.calls") -eq 1 ]] || fail 'concurrent provisions ran npm more than once'
pass 'concurrent installs of the same version converge on one complete runtime'

printf 'passed %d provisioning fixture tests\n' "$TESTS_PASSED"
