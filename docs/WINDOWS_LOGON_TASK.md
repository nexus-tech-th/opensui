# Run OpenSUI at Windows sign-in

**The Windows v0.3.0 release lacks logon task support.** Running the
installer from `main` still downloads a release by default. For v0.3.0,
omit `-Service` and run `opensui serve` in a terminal as described in the
[installation guide](INSTALL.md#first-browser-sign-in).

On Windows, `opensui service` manages a **per-user Task Scheduler logon task**.
It runs in your existing signed-in session with your user profile, provider
logins, vault and daemon token. OpenSUI does not install a machine-wide
Service Control Manager service, store your Windows password or request elevation.
Expect the daemon to be available only while you are signed in. Locking the
desktop keeps the session alive. Signing out ends it, and Windows can end the
process without waiting for a graceful shutdown. There is no start at boot
before sign-in and no automatic retry after a crash or failed start. Run
`opensui service start` to try again or wait until your next sign-in.

The task starts once at sign-in, skips duplicate launches and can run on
battery power without a time limit. It does not wake a sleeping computer.

The task uses a [user-specific logon trigger](https://learn.microsoft.com/en-us/windows/win32/taskschd/taskschedulerschema-logontrigger-triggergroup-element)
and the [interactive token and least-privilege run level](https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks).
Use a normal user account with UAC enabled. Windows may ignore the run level
for the built-in Administrator account or when UAC is disabled.

## Install explicitly

Use an ordinary PowerShell session. Stop any foreground daemon using the
same data directory first. If the desktop app also runs, set
`OPENSUI_AUTOSTART_DAEMON=false` for the app so it attaches to this daemon.

To build from this checkout, install and start the task, run
`& .\scripts\install.ps1 -FromSource -Service`. For a release that includes
logon task support, use `& .\scripts\install.ps1 -Service`. Add `-DryRun` to
preview either plan offline without building, downloading or checking a binary.

With `-Service`, the installer checks the verified download or local build
using `service install --print-unit` and discards the private output. If the
binary cannot render the task, the installer stops before replacing the
installed executable, changing PATH, initializing data or registering a task.
It never switches to a source build automatically. Without `-Service`, including
with `-NoService`, the installer skips the check and leaves tasks alone.
`-Service` cannot be combined with `-NoService` or `-System`.

If you already have a compatible `opensui.exe` in a stable, trusted location,
you can register the task directly.

```powershell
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
- The CLI rejects `--system`, `--service-user` and `--service-group` on Windows.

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
- OpenSUI creates a new task disabled and verifies it before enabling it.
  If verification fails, OpenSUI only removes an inactive task it can still
  match to that install attempt. If it cannot confirm cleanup, use
  `opensui service logs` to locate the task in Task Scheduler. Check the
  owner, action and installation path. Only remove the task manually if
  you recognize it and it is stopped. Then retry the install.
- If registration is denied by policy, the CLI reports it. For interactive use
  you can run `opensui serve` yourself. If `--start` fails after verification,
  the valid registration stays in place. Inspect the status and use
  `opensui service uninstall` to remove it.
- The CLI checks the account, action context, trigger, launch settings,
  executable, arguments and ownership marker. It also checks that
  your account owns the task and only your account and SYSTEM have full
  access, with inheritance disabled. It refuses to manage a modified task,
  including one with a disabled trigger. Inspect the named task in Task
  Scheduler and confirm its origin before making manual changes.
- `opensui update` restarts a verified running task after replacing the binary
  unless you pass `--no-restart`. It leaves a stopped task stopped. Full
  `opensui uninstall` also removes the executable after confirmation and
  retains data unless you explicitly pass `--purge-data`. The CLI checks
  removal permissions, availability of Windows PowerShell for fallback
  cleanup and any requested purge before unregistering the task.
  A task cleanup error stops full uninstall before binary removal or data
  purge. If Windows locks the running executable, the CLI renames it and
  uses Windows PowerShell to retry deleting that one file for up
  to 20 seconds. The Unicode path is passed as literal data. If the lock
  persists, a temporary file can remain in the installation directory.

## Native verification

`cargo test --workspace` covers rendering and validation on every platform.
Windows also checks the token ACL, linked-file refusal, print-only CLI,
installer opt-in plans and unsupported switches. Hosted Windows CI runs the
real Task Scheduler lifecycle with a temporary executable and data directory,
a loopback port, Tailscale off and cleanup scoped to that exact test
registration. A separate disposable task checks rollback on failed verification
and refusal to delete a replacement. The lifecycle test verifies daemon health,
restart, shutdown, full uninstall from a Unicode path, preserved credentials
and refusal to manage registrations with altered settings or permissions.
On an isolated signed-in Windows test machine, opt in explicitly to these
mutating tests with the following command sequence.

```powershell
$env:OPENSUI_TEST_WINDOWS_LOGON_TASK = '1'
try {
    cargo test -p opensui-cli --lib --locked real_scheduler_rolls_back_only_the_failed_create
    cargo test -p opensui-cli --test windows_logon_task --locked
} finally {
    Remove-Item Env:\OPENSUI_TEST_WINDOWS_LOGON_TASK
}
```
