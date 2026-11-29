# Provisioned stdio MCP runtimes

OpenSUI's four built-in local stdio directory entries — Playwright, PostgreSQL, Discord, and Brave Search — run from immutable, versioned npm trees under `/usr/local/lib/opensui/mcp/<slug>/<version>/`. The daemon never runs `npx -y`, contacts npm, or resolves transitive dependencies during MCP probes or tool calls.

Provision them on the **Linux machine that runs `opensui serve`**, not necessarily on the browser/phone client:

```bash
sudo sh scripts/provision-mcp-stdio.sh          # all four entries
sudo sh scripts/provision-mcp-stdio.sh --app playwright
sudo sh scripts/provision-mcp-stdio.sh --check
```

Prerequisites on that daemon host:

- Linux with unprivileged user namespaces usable by Bubblewrap
- The system executables `/usr/bin/bwrap` and `/usr/bin/prlimit`, plus util-linux's `/usr/bin/flock` for provisioning
- Node.js **22 or newer** installed as a system interpreter, plus npm for the one-time provisioning step
- Write access to `/usr/local/lib/opensui/mcp` (normally via `sudo`)
- Registry network access only while provisioning; runtime probe/call is offline with respect to npm

To repair an installation, pass `--force --app <slug>`. Provisioning validates the replacement first, then switches the version link to the completed tree. Previously published trees remain on disk.

The provisioning command uses the committed `package-lock.json` files, exact package versions, verified npm bin names/paths, `npm ci --ignore-scripts --engine-strict`, a scrubbed npm environment, and npm's lockfile integrity checking. Package lifecycle scripts are not executed and application secrets are never exposed to package resolution. Each installed tree contains an `opensui-provisioning.json` marker and is mounted read-only by the existing Bubblewrap runtime through the system `/usr` mount.

Already saved canonical catalog wiring such as `npx -y @brave/brave-search-mcp-server@2.2.0` is recognized in memory and launched from the same provisioned executable. It is not rewritten in the database, preserving existing tool-grant wiring hashes. If the executable is absent, probing fails closed with the provisioning command; arbitrary custom `npx` wiring is unchanged.

Playwright note: because package scripts are intentionally disabled, provisioning does not download browser binaries. Install an operating-system browser on the daemon host and configure the installed application's extra arguments/environment according to the upstream Playwright MCP documentation before using browser automation.

Custom stdio MCP entries are outside this built-in catalog contract and remain operator-controlled. Verify fixture behavior without vendor execution using:

```bash
scripts/test-provision-mcp-stdio.sh
```
