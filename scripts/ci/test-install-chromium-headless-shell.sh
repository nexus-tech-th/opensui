#!/usr/bin/env bash
# Run after the frozen Web UI install. Neither PATH below contains real APT or sudo.
set -euo pipefail

tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export TMPDIR=$tmp
installer=$PWD/scripts/ci/install-chromium-headless-shell.sh
node=$(command -v node)
mkdir -p "$tmp/playwright" "$tmp/scripts/ci"

# Capture Playwright's simulation arguments for comparison only.
cat > "$tmp/playwright/apt-get" <<'EOF'
#!/bin/bash
set -euo pipefail
[[ $1 == install && $2 == -s && $3 == --no-install-recommends ]]
shift 3
printf '%s\n' "$@" >> "$TMPDIR/expected"
EOF
cat > "$tmp/scripts/ci/install-ubuntu-packages.sh" <<'EOF'
#!/bin/bash
printf '%s\n' "$@" >> "$TMPDIR/actual"
exit "${APT_STATUS:-0}"
EOF
cat > "$tmp/pnpm" <<'EOF'
#!/bin/bash
[[ -s $TMPDIR/actual ]] || exit 1
printf '%s\n' "$@" >> "$TMPDIR/browser"
exit "${BROWSER_STATUS:-0}"
EOF
cat > "$tmp/lsb_release" <<'EOF'
#!/bin/bash
echo "$SUITE"
EOF
chmod +x "$tmp/playwright/apt-get" "$tmp/scripts/ci/install-ubuntu-packages.sh" "$tmp/pnpm" "$tmp/lsb_release"

run_install() (
    rm -f "$tmp/actual" "$tmp/browser"
    cd "$tmp" || exit 1
    SUITE=$1 PATH=$tmp /bin/bash "$installer"
)

check_suite() {
    local suite=$1 platform=$2 status=0
    echo "Checking Chromium dependencies for $suite against Playwright ($platform)"
    rm -f "$tmp/expected"
    PLAYWRIGHT_HOST_PLATFORM_OVERRIDE=$platform PATH=$tmp/playwright \
        "$node" apps/web-ui/node_modules/playwright-core/cli.js install-deps --dry-run chromium-headless-shell \
        > "$tmp/dry-run.log" 2>&1 || { cat "$tmp/dry-run.log" >&2; return 1; }
    run_install "$suite"
    sort -o "$tmp/expected" "$tmp/expected"
    sort -o "$tmp/actual" "$tmp/actual"
    diff -u "$tmp/expected" "$tmp/actual"
    printf '%s\n' --dir apps/web-ui exec playwright-core install chromium-headless-shell | diff -u - "$tmp/browser"

    APT_STATUS=100 run_install "$suite" || status=$?
    [[ $status == 100 && ! -e $tmp/browser ]]
    status=0
    BROWSER_STATUS=42 run_install "$suite" || status=$?
    [[ $status == 42 ]]
}

check_suite jammy ubuntu22.04-x64
check_suite noble ubuntu24.04-x64
status=0
run_install unsupported 2>"$tmp/error" || status=$?
[[ $status == 1 && ! -e $tmp/actual && ! -e $tmp/browser ]]
grep -q 'Unsupported Ubuntu suite' "$tmp/error"
