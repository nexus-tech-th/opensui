# Run OpenSUI at Windows sign-in

On Windows, `opensui service` manages a **per-user Task Scheduler logon task**.
It runs in your existing signed-in session with your user profile, provider
logins, vault and daemon token. OpenSUI does not install a machine-wide
Service Control Manager service, store your Windows password or request elevation.
Expect the daemon to be available only while you are signed in. Locking the
desktop keeps the session alive. Signing out ends it.

The task uses a [user-specific logon trigger](https://learn.microsoft.com/en-us/windows/win32/taskschd/taskschedulerschema-logontrigger-triggergroup-element)
and the [interactive token and least-privilege run level](https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks).
Use a normal user account with UAC enabled. Windows may ignore the run level
for the built-in Administrator account or when UAC is disabled.

## Install explicitly

Run these commands in an ordinary PowerShell session from a stable, trusted
installation of `opensui.exe`. Stop any foreground daemon using the same data
directory first. If the desktop app also runs, set
`OPENSUI_AUTOSTART_DAEMON=false` for the app so it attaches to this daemon.

```powershell
opensui service install --print-unit
opensui service install --start
opensui service status
opensui link
```

- `--print-unit` and `--dry-run` print the task XML. Even with `--start`, they
  make no registration, create no data and launch no daemon. Treat the XML as
  private because it contains your SID, paths and launch settings.
- Omit `--start` to register the task for the next sign-in without starting it
  now. Installing the same options again reuses the registration. To change
  options, run `opensui service uninstall` and then install again.
- The Windows installer registers and starts a task only with an explicit
  `-Service`. Preview it with `& .\scripts\install.ps1 -Service -DryRun`.
  Without `-Service`, including with `-NoService`, it leaves tasks alone.
  `-Service` cannot be combined with `-NoService` or `-System`. The CLI rejects
  `--system`, `--service-user` and `--service-group` on Windows.

The default bind is `127.0.0.1:4310` and the normal automatic Tailscale discovery
applies. For a fixed alternate port, a private data directory and no automatic
Tailscale listener, use this example.

```powershell
$env:OPENSUI_DATA_DIR = Join-Path $env:USERPROFILE 'My OpenSUI'
$env:OPENSUI_DAEMON_URL = 'http://127.0.0.1:4761'
opensui service install --bind 127.0.0.1:4761 --tailscale off --start
opensui status
```

Keep those environment settings for client commands in other shells. The task
stores the absolute data path and daemon options, so it is independent of the
installing shell's current directory. Use an account-private directory on a
[fixed local NTFS volume](VAULT_DURABILITY.md). OpenSUI protects `daemon.token`
with an access list restricted to the process user before writing it and
rejects reparse points and hard-linked token files. It does not rewrite the
permissions of the whole data directory. Keep the vault, keys and database
out of shared locations.

The task starts the executable directly with separate command and argument
fields. Paths must be absolute local drive paths shorter than 260 UTF-16 units.
Avoid device names, quotes, traversal, control characters, percent signs and
`$(...)` substitutions. Use a fixed nonzero port. Off-loopback binds require
`--allow-remote`. Use `--allowed-host` only for exact hostnames or host and port
pairs. Supply a public `ws://` or `wss://` endpoint with `--relay-url` only if
needed. Credentials, queries and fragments are rejected. Never put secrets
in a task command line, including a URL path.

## Manage, diagnose and remove

```powershell
opensui service start
opensui service restart
opensui service stop
opensui service logs
opensui service uninstall
```

- Start waits up to 30 seconds for the daemon's own readiness signal. Stop
  asks the daemon to drain and waits up to 20 seconds. A timeout is reported
  without killing arbitrary processes. Stopping leaves the sign-in trigger
  in place. Uninstall stops the task and removes that registration, preserving
  the executable, credentials, vault, database and other user data.
- `opensui service status` and `opensui doctor` show the scheduler state and
  last result. Use `opensui status` to check the authenticated daemon. The
  task name is `OpenSUI Logon` followed by a digest of the user SID and
  executable path. Use the same installed executable to manage it. Uninstall
  the registration before moving the executable.
- `opensui service logs` points to Task Scheduler Library → the named task →
  History and Event Viewer → Applications and Services Logs → Microsoft →
  Windows → TaskScheduler → Operational. History can be disabled. Windows does
  not capture the daemon's console output there and `--lines` has no effect.
  For application diagnostics, stop the task and run `opensui serve` in a
  terminal with the same data directory and daemon options.
- If registration is denied by policy, the CLI reports it. For interactive use
  you can run `opensui serve` yourself. A failed `--start` can leave a valid
  registration. Inspect the status and use `opensui service uninstall` to
  remove it. If the task's account, trigger, action or ownership marker has
  changed, the CLI refuses to manage it. Inspect the named task in Task
  Scheduler and confirm its origin before making manual changes.
- `opensui update` restarts a verified running task after replacing the binary
  unless you pass `--no-restart`. It leaves a stopped task stopped. Full
  `opensui uninstall` also removes the executable after confirmation and
  retains data unless you explicitly pass `--purge-data`. A task cleanup
  error stops full uninstall before binary removal or data purge.

## Native verification

`cargo test --workspace` covers rendering and validation on every platform.
Windows also checks the token ACL, linked-file refusal, print-only CLI and
unsupported switches. Hosted Windows CI runs the real Task Scheduler lifecycle
with a temporary executable and data directory, a loopback port, Tailscale off
and cleanup scoped to that exact test registration. The test verifies daemon
health, restart, shutdown, preserved credentials and refusal to manage a
same-name foreign task. On an isolated signed-in Windows test machine, opt in
explicitly to that mutating test with the following command sequence.

```powershell
$env:OPENSUI_TEST_WINDOWS_LOGON_TASK = '1'
try {
    cargo test -p opensui-cli --test windows_logon_task --locked
} finally {
    Remove-Item Env:\OPENSUI_TEST_WINDOWS_LOGON_TASK
}
```
