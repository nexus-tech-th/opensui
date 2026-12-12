# Local stdio MCP on macOS

**In v0.3.0, local stdio MCP requires a Linux daemon.** To use Seatbelt on macOS, [build OpenSUI from `main`](INSTALL.md#7-from-source) and run that build of `opensui serve` as a non-root user. Check which daemon is running if the desktop app connects to an existing service.

The macOS daemon can run a **custom, single-process, read-only** MCP server. The [Tier 1 Seatbelt sandbox](SPEC.md#08--security-tiered-sandboxing-tier-03-brokered-secret-vault--extensibility-ecosystem) applies to both connection probes and tool calls. It does not change HTTP MCP or the sandbox for other agent commands.

## Choosing a server

Use a reviewed standalone Mach-O executable or a small executable script with exactly `#!/bin/sh` or `#!/bin/bash` on its first line. In **Apps**, choose **Custom app → Local stdio** and enter the absolute path in **Command**. Keep the server and its parent directories under trusted control. OpenSUI checks the file type and modes and resolves the path on each launch. It does not pin a code signature or file hash.

- The file must be regular and executable, without setuid, setgid, group-write or other-write bits. Final symlinks, package caches, PATH lookup, arbitrary shebangs and interpreter chains are refused.
- Shell scripts use the system Bash with startup files disabled, in POSIX mode for `#!/bin/sh`. Use builtins only. Child processes, helper programs, package downloads, separate configuration files and writable working directories are unavailable. Passing a filename as an argument grants no access to that file.
- The Playwright, PostgreSQL, Discord and Brave Search npm catalog entries and their pinned `npx` aliases still require [provisioning on Linux](../packaging/mcp-stdio/README.md). OpenSUI will not run npm to repair them. Windows and other unsupported daemon platforms refuse local stdio launches.

## What the sandbox enforces

The launcher is the fixed, root-owned `/usr/bin/sandbox-exec`. Its [Seatbelt profile](../crates/opensui-acp/src/mcp_stdio_sandbox/seatbelt.sb) denies operations by default. The server path enters through a literal profile parameter. Read access covers the selected image, the fixed Bash bootstrap, the root directory itself, selected system runtime directories and a few device nodes. The profile grants no ordinary file writes. The only device write grant is for `/dev/null`. The working directory is `/`. Both `HOME` and `TMPDIR` point to `/private/var/empty`, without a read or write grant there.

Network access defaults to off. Enabling `allow_stdio_network` adds outbound TCP, including connections to loopback and private networks on any port. Enable it only for a server trusted to send data to those destinations. The profile grants no listeners, UDP, Unix socket access or arbitrary Mach services.

Even with TCP enabled, system DNS resolution, TLS certificate trust evaluation, unified logging and user or group identity lookups may fail. **Test and discover** can succeed while a tool call that depends on these macOS services fails. Before granting a Droplet access, try a harmless call through the operator API (`POST /api/applications/{id}/call`) that exercises the services you need. Keep TLS verification enabled.

The daemon clears its environment and marks extra descriptors close-on-exec. A fixed bootstrap must fail to open the normally readable launcher before the daemon sends any credentials. The daemon then sends validated, declared credentials as single-line records on the input pipe. The bootstrap exports them as literal values and replaces itself with the server. Credentials stay out of launcher arguments, the profile, the launcher environment and temporary files. The server receives its own credentials in its environment and can use them. The client redacts recognized secret values from MCP responses and discards stderr for credentialed macOS sessions.

Use uppercase credential names such as `SERVICE_API_KEY` or `APP_TOKEN`. The last underscore-separated word must be `TOKEN`, `KEY`, `SECRET`, `PASSWORD`, `CREDENTIAL`, `CREDENTIALS`, `DSN` or `URL`. The common stdio key restrictions and vault length rules still apply. Bash variables, multiline values and transfers over 64 KiB are refused.

The profile denies child process creation. Soft and hard resource limits cap open descriptors at 256, CPU at 15 seconds, processes at one, core dumps and regular file size at zero. The 15-second wall-clock deadline includes planning and the bootstrap. The supervisor kills the process group on shutdown, timeout or cancellation and reaps the server. Missing or untrusted system tools, rejected profiles, failed limit setup and malformed handshakes stop the launch. There is no unsandboxed retry.

## Limits and verification

[Apple has deprecated sandbox-exec](https://manp.gs/mac/1/sandbox-exec). Seatbelt policy and system runtime needs can change across macOS versions. The startup check exercises one denied read. It cannot establish complete read or network isolation. This backend provides no dedicated memory quota, network namespace, destination allowlist, or guaranteed teardown after daemon or machine failure. Use an isolated container or VM for untrusted software.

Run the following on a macOS 15 host with the Xcode command line tools as a non-root user.

```sh
cargo test --locked -p opensui-acp --lib mcp_stdio_sandbox
cargo test --locked -p opensui-acp --lib mcp_app_client
cargo test --locked -p opensui-acp --test mcp_app_client
```

The native tests build and run a server in the system temporary directory and in a private throwaway directory under the test user's home. They use synthetic data and loopback. Each server must reopen its own executable, fail to read or change adjacent test data, fail to create a child with `fork` or `posix_spawn`, and connect over TCP only with consent.

The suite also checks the credential bootstrap, script discovery, tool calls, redaction, input bounds and teardown. Missing Seatbelt causes the native positive tests to fail. Cross-compiling these tests alone cannot validate the operating system policy.
