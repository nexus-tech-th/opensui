#!/bin/sh
# OpenSUI controlled stdio MCP provisioning wrapper. Strict POSIX sh.
set -eu

SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
NODE_BIN=${OPENSUI_NODE_BIN:-}
if [ -z "$NODE_BIN" ]; then
    if command -v node >/dev/null 2>&1; then
        NODE_BIN=$(command -v node)
    else
        for candidate in /usr/local/bin/node /usr/bin/node /bin/node; do
            if [ -x "$candidate" ]; then
                NODE_BIN=$candidate
                break
            fi
        done
    fi
fi
if [ -z "$NODE_BIN" ] || [ ! -x "$NODE_BIN" ]; then
    printf '%s\n' 'error: Node.js 22 or newer is required for controlled MCP provisioning; install a system node interpreter first' >&2
    exit 1
fi
exec "$NODE_BIN" "$SCRIPT_DIR/provision-mcp-stdio.mjs" "$@"
