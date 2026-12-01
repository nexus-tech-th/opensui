import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  CheckCircle2,
  Copy,
  ExternalLink,
  KeyRound,
  Network,
  Plus,
  RefreshCw,
  Server,
  ShieldAlert,
  ShieldCheck,
  Square,
  Terminal,
  X,
} from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import {
  installOpensuiOverSsh,
  isTauriRuntime,
  listSshHosts,
  listSshTunnels,
  openExternalUrl,
  probeSshHost,
  startSshTunnel,
  stopSshTunnel,
  TAURI_EVENT_SSH_INSTALL_LOG,
  useTauriEvent,
  type SshHostEntry,
  type SshHostProbeResult,
  type SshInstallLogEvent,
  type SshTunnelInfo,
} from '../../lib/tauri';
import { cx } from '../../lib/utils';

export const SSH_SERVER_INSTALL_COMMAND = 'curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh | sh -s -- --mode server --service';

const MAX_INSTALL_LOG_LINES = 200;

interface InstallOptions {
  installService: boolean;
  dryRun: boolean;
  fromSource: boolean;
}

const DEFAULT_INSTALL_OPTIONS: InstallOptions = {
  installService: true,
  dryRun: false,
  fromSource: false,
};

type InstallOptionKey = keyof InstallOptions;

interface InstallLogLine {
  stream: 'stdout' | 'stderr';
  line: string;
}

interface InstallUiState {
  open: boolean;
  status: 'idle' | 'running' | 'success' | 'error';
  lines: InstallLogLine[];
  message?: string | null;
  exitCode?: number | null;
  serviceEnabled?: boolean;
}

const IDLE_INSTALL_STATE: InstallUiState = {
  open: false,
  status: 'idle',
  lines: [],
};

type ProbeUiState =
  | { status: 'idle' }
  | { status: 'loading' }
  | { status: 'done'; result: SshHostProbeResult }
  | { status: 'error'; message: string };

interface RemoteHostRow {
  key: string;
  target: string;
  alias: string;
  user?: string | null;
  hostname?: string | null;
  port?: number | null;
  identityFile?: string | null;
  proxyJump?: string | null;
  source: 'ssh-config' | 'custom';
}

export type CustomSshTargetValidation =
  | { ok: true; target: string }
  | { ok: false; error: string };

export function validateCustomSshTarget(rawValue: string): CustomSshTargetValidation {
  const target = rawValue.trim();
  if (!target) return { ok: false, error: 'Enter a host like user@example.com.' };
  if (target.startsWith('-')) return { ok: false, error: "Targets cannot start with '-' because SSH would read them as options." };
  if (/\s/.test(target)) return { ok: false, error: 'Spaces are not supported in SSH targets. Use a host alias or user@hostname.' };
  if (target.length > 253) return { ok: false, error: 'SSH targets must be 253 characters or fewer.' };
  if (!/^[A-Za-z0-9._:@\[\]-]+$/.test(target)) {
    return { ok: false, error: "Use only letters, digits, '.', '_', ':', '@', brackets, and '-' in SSH targets." };
  }
  return { ok: true, target };
}

function errorMessage(error: unknown, fallback: string): string {
  if (error instanceof Error && error.message) return error.message;
  if (typeof error === 'string' && error) return error;
  return fallback;
}

async function copyText(value: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(value);
      return true;
    }
  } catch {
    // Some desktop webviews only expose the older selection-based path.
  }
  try {
    const scratch = document.createElement('textarea');
    scratch.value = value;
    scratch.style.position = 'fixed';
    scratch.style.inset = '0 auto auto 0';
    scratch.style.opacity = '0';
    document.body.appendChild(scratch);
    scratch.select();
    const copied = document.execCommand('copy');
    scratch.remove();
    return copied;
  } catch {
    return false;
  }
}

function isSshInstallLogEvent(payload: unknown): payload is SshInstallLogEvent {
  if (!payload || typeof payload !== 'object') return false;
  const event = payload as Partial<SshInstallLogEvent>;
  return typeof event.target === 'string'
    && (event.stream === 'stdout' || event.stream === 'stderr')
    && typeof event.line === 'string';
}

function rowFromConfigHost(host: SshHostEntry): RemoteHostRow {
  return {
    key: `config:${host.alias}`,
    target: host.alias,
    alias: host.alias,
    user: host.user,
    hostname: host.hostname,
    port: host.port,
    identityFile: host.identity_file,
    proxyJump: host.proxy_jump,
    source: 'ssh-config',
  };
}

function rowFromCustomTarget(target: string): RemoteHostRow {
  return {
    key: `custom:${target}`,
    target,
    alias: target,
    source: 'custom',
  };
}

function hostAddress(row: RemoteHostRow): string {
  if (row.source === 'custom') return row.target;
  const hostname = row.hostname?.trim() || row.alias;
  const user = row.user?.trim() ? `${row.user.trim()}@` : '';
  const port = row.port ? `:${row.port}` : '';
  return `${user}${hostname}${port}`;
}

function identityFileName(path: string): string {
  const normalized = path.replaceAll('\\', '/');
  return normalized.split('/').filter(Boolean).pop() ?? path;
}

function normalizedOsName(os: string): string {
  const lower = os.toLowerCase();
  if (lower === 'linux') return 'Linux';
  if (lower === 'darwin' || lower === 'macos') return 'macOS';
  return os;
}

export function sshProbeSystemLabel(result: SshHostProbeResult): string {
  const os = result.os?.trim();
  const arch = result.arch?.trim();
  const system = `${os ? normalizedOsName(os) : 'OS unknown'}${arch ? ` ${arch}` : ''}`;
  return [system, result.has_systemd ? 'systemd' : 'no systemd'].join(' • ');
}

export function sshProbeInstallLabel(result: SshHostProbeResult): string {
  if (!result.opensui_installed) return 'not installed yet';
  const rawVersion = result.opensui_version?.trim();
  const version = rawVersion ? (rawVersion.startsWith('v') ? rawVersion : `v${rawVersion}`) : '';
  return `installed${version ? ` ${version}` : ''} (${result.daemon_running ? 'running' : 'not running'})`;
}

function CopyButton({ value, label, copiedLabel, className }: { value: string; label: string; copiedLabel: string; className?: string }) {
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1300);
    return () => window.clearTimeout(timer);
  }, [copied]);

  return (
    <button
      type="button"
      onClick={() => {
        void copyText(value).then((ok) => {
          if (ok) setCopied(true);
        });
      }}
      className={cx('outline-button max-md:min-h-10', className)}
    >
      {copied ? <CheckCircle2 className="size-3.5 text-good" /> : <Copy className="size-3.5" />}
      {copied ? copiedLabel : label}
    </button>
  );
}

function BrowserFallback() {
  return (
    <div className="border-t border-line px-3.5 py-3.5">
      <div className="flex flex-wrap items-start gap-3">
        <div className="grid size-10 shrink-0 place-items-center rounded-xl bg-accent-soft text-accent">
          <Server className="size-5" />
        </div>
        <div className="min-w-0 flex-1 basis-64">
          <h3 className="text-[13.5px] font-semibold text-ink">One-click remote deployment lives in OpenSUI Desktop</h3>
          <p className="hint mt-1">
            The OpenSUI Desktop App for macOS (.dmg) and Linux automatically discovers hosts from ~/.ssh/config,
            probes them over SSH, installs the headless server, and opens a loopback tunnel — all without exposing
            private keys to the web UI.
          </p>
        </div>
      </div>
      <div className="mt-3 grid gap-2 md:grid-cols-3">
        <div className="rounded-[10px] bg-sunken p-2.5">
          <div className="flex items-center gap-1.5 text-xs font-semibold text-ink"><ShieldCheck className="size-3.5 text-good" /> Verify once</div>
          <p className="hint mt-1">Strict host-key checking stays on; trust a fingerprint only after verifying it.</p>
        </div>
        <div className="rounded-[10px] bg-sunken p-2.5">
          <div className="flex items-center gap-1.5 text-xs font-semibold text-ink"><KeyRound className="size-3.5 text-iris" /> Keys stay local</div>
          <p className="hint mt-1">The desktop app uses the system SSH configuration and never exposes private keys to the web UI.</p>
        </div>
        <div className="rounded-[10px] bg-sunken p-2.5">
          <div className="flex items-center gap-1.5 text-xs font-semibold text-ink"><Network className="size-3.5 text-accent" /> Loopback only</div>
          <p className="hint mt-1">Tunnels forward the remote daemon to a local 127.0.0.1 port you can close at any time.</p>
        </div>
      </div>
      <div className="terminal mt-3">
        <div className="terminal-bar">
          <Terminal className="size-3.5" />
          headless server one-liner
        </div>
        <div className="terminal-body" data-testid="browser-install-command">{SSH_SERVER_INSTALL_COMMAND}</div>
      </div>
      <div className="mt-2.5 flex flex-wrap items-center gap-2">
        <CopyButton value={SSH_SERVER_INSTALL_COMMAND} label="Copy install command" copiedLabel="Copied" />
        <span className="hint">Inspect the script first, then run it on the server when you are not using the desktop app.</span>
      </div>
    </div>
  );
}

function ProbeBadges({ probe }: { probe: ProbeUiState | undefined }) {
  if (!probe || probe.status === 'idle') return <span className="chip">not checked yet</span>;
  if (probe.status === 'loading') {
    return <span className="chip" data-tone="accent"><RefreshCw className="size-3 animate-spin" /> checking…</span>;
  }
  if (probe.status === 'error') return <span className="chip" data-tone="bad">check failed</span>;

  const { result } = probe;
  if (!result.reachable) return <span className="chip" data-tone="bad">needs SSH access</span>;
  return (
    <>
      <span className="chip" data-tone="accent">{sshProbeSystemLabel(result)}</span>
      <span className="chip" data-tone={result.opensui_installed ? (result.daemon_running ? 'good' : 'warn') : undefined}>
        {sshProbeInstallLabel(result)}
      </span>
      {result.recommended_mode && <span className="chip">mode: {result.recommended_mode}</span>}
    </>
  );
}

function InstallStatusNotice({ state }: { state: InstallUiState }) {
  if (state.status === 'idle') return null;
  if (state.status === 'running') {
    return (
      <div className="mt-3 flex items-center gap-2 rounded-[10px] bg-accent-soft px-2.5 py-2 text-xs font-medium text-accent">
        <RefreshCw className="size-3.5 animate-spin" /> Installing headless server…
      </div>
    );
  }
  if (state.status === 'success') {
    return (
      <div className="mt-3 rounded-[10px] bg-good-soft px-2.5 py-2 text-xs text-good">
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1 font-semibold">
          <span className="inline-flex items-center gap-1.5"><CheckCircle2 className="size-3.5" /> Install complete</span>
          {typeof state.serviceEnabled === 'boolean' && <span className="font-medium">service {state.serviceEnabled ? 'enabled' : 'not enabled'}</span>}
        </div>
        {typeof state.exitCode === 'number' && <div className="mt-0.5 font-medium">exit code {state.exitCode}</div>}
      </div>
    );
  }
  return (
    <div role="alert" className="mt-3 rounded-[10px] bg-bad-soft px-2.5 py-2 text-xs text-bad">
      <div className="flex items-center gap-1.5 font-semibold"><ShieldAlert className="size-3.5" /> Install failed</div>
      {state.message && <div className="mt-0.5 break-words">{state.message}</div>}
      {typeof state.exitCode === 'number' && <div className="mt-0.5">exit code {state.exitCode}</div>}
    </div>
  );
}

function InstallLogViewer({ target, state, onClose }: { target: string; state: InstallUiState; onClose: () => void }) {
  const bodyRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const body = bodyRef.current;
    if (!body || !state.open) return;
    body.scrollTop = body.scrollHeight;
  }, [state.lines.length, state.open, state.status]);

  if (!state.open) return null;

  return (
    <div className="terminal mt-3" data-testid="install-log-viewer">
      <div className="terminal-bar">
        <Terminal className="size-3.5 shrink-0" />
        <span className="min-w-0 truncate">install · {target}</span>
        <span className="ml-auto shrink-0">{state.status === 'running' ? 'live' : state.status}</span>
        {state.status !== 'running' && (
          <button type="button" onClick={onClose} className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-slate-300 transition-colors hover:bg-white/10 hover:text-white">
            <X className="size-3" /> Close
          </button>
        )}
      </div>
      <div ref={bodyRef} role="log" aria-live="polite" aria-label={`Install log for ${target}`} className="terminal-body">
        {state.lines.length === 0 ? (
          <div className="text-slate-400">Waiting for installer output…</div>
        ) : (
          state.lines.map((entry, index) => (
            <div key={`${index}:${entry.line}`} className={entry.stream === 'stderr' ? 'text-rose-200' : 'text-slate-100'}>
              <span className="mr-2 select-none text-[10px] font-medium tracking-wider uppercase text-slate-500">{entry.stream}</span>
              {entry.line}
            </div>
          ))
        )}
      </div>
    </div>
  );
}

function InstallOptionCheckbox({ label, checked, disabled, onChange }: { label: string; checked: boolean; disabled: boolean; onChange: (value: boolean) => void }) {
  return (
    <label className="flex min-w-0 items-center gap-2 text-xs font-medium text-ink-2">
      <input type="checkbox" checked={checked} disabled={disabled} onChange={(event) => onChange(event.target.checked)} className="size-3.5 shrink-0 accent-sky-600" />
      <span className="min-w-0">{label}</span>
    </label>
  );
}

interface SshHostCardProps {
  row: RemoteHostRow;
  probe: ProbeUiState | undefined;
  installState: InstallUiState;
  installOptions: InstallOptions;
  tunnel: SshTunnelInfo | undefined;
  tunnelBusy: boolean;
  tunnelError?: string;
  onProbe: (target: string) => void;
  onInstall: (row: RemoteHostRow) => void;
  onInstallOptionChange: (target: string, key: InstallOptionKey, value: boolean) => void;
  onCloseInstallLog: (target: string) => void;
  onStartTunnel: (target: string) => void;
  onStopTunnel: (target: string) => void;
  onEditCustomTarget: (previousTarget: string, nextTarget: string) => string | null;
}

function SshHostCard({
  row,
  probe,
  installState,
  installOptions,
  tunnel,
  tunnelBusy,
  tunnelError,
  onProbe,
  onInstall,
  onInstallOptionChange,
  onCloseInstallLog,
  onStartTunnel,
  onStopTunnel,
  onEditCustomTarget,
}: SshHostCardProps) {
  const [editing, setEditing] = useState(false);
  const [editValue, setEditValue] = useState(row.target);
  const [editError, setEditError] = useState<string | null>(null);
  const targetValidation = validateCustomSshTarget(row.target);
  const actionable = targetValidation.ok;
  const installRunning = installState.status === 'running';
  const probeError = probe?.status === 'error' ? probe.message : null;
  const probeGuidance = probe?.status === 'done' ? (probe.result.hint ?? probe.result.error ?? null) : null;
  const hostKeyVerification = probe?.status === 'done'
    && !probe.result.reachable
    && `${probe.result.error ?? ''} ${probe.result.hint ?? ''}`.toLowerCase().includes('host key');
  const customEditLocked = Boolean(tunnel) || tunnelBusy || installRunning || probe?.status === 'loading';

  const saveCustomTarget = (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const error = onEditCustomTarget(row.target, editValue);
    if (error) {
      setEditError(error);
      return;
    }
    setEditing(false);
    setEditError(null);
  };

  return (
    <article aria-label={`SSH host ${row.target}`} className="min-w-0 rounded-xl border border-line bg-surface p-3.5 shadow-sm">
      <div className="flex flex-wrap items-start gap-3">
        <div className="grid size-10 shrink-0 place-items-center rounded-xl bg-accent-soft text-accent">
          <Server className="size-5" />
        </div>
        <div className="min-w-0 flex-1 basis-52">
          <div className="flex flex-wrap items-center gap-1.5">
            <h3 className="min-w-0 break-words text-[13.5px] font-semibold text-ink">{row.alias}</h3>
            <span className="chip" data-tone={row.source === 'custom' ? 'iris' : undefined}>{row.source === 'custom' ? 'custom' : 'ssh config'}</span>
          </div>
          {hostAddress(row) !== row.alias && <div className="mt-0.5 break-all font-mono text-[11.5px] text-ink-3">{hostAddress(row)}</div>}
          {(row.proxyJump || row.identityFile) && (
            <div className="mt-2 flex flex-wrap gap-1.5">
              {row.proxyJump && (
                <span className="chip min-w-0" data-tone="iris">
                  <Network className="size-3 shrink-0" />
                  <span className="max-w-52 truncate" title={`ProxyJump ${row.proxyJump}`}>ProxyJump {row.proxyJump}</span>
                </span>
              )}
              {row.identityFile && (
                <span className="chip min-w-0">
                  <KeyRound className="size-3 shrink-0" />
                  <span className="max-w-44 truncate">key {identityFileName(row.identityFile)}</span>
                </span>
              )}
            </div>
          )}
        </div>
      </div>

      <div className="mt-3 flex flex-wrap gap-1.5">
        <ProbeBadges probe={probe} />
      </div>

      {probeError && (
        <div role="alert" className="mt-2 flex items-start gap-1.5 rounded-[10px] bg-bad-soft px-2.5 py-2 text-xs text-bad">
          <ShieldAlert className="mt-0.5 size-3.5 shrink-0" />
          <span className="min-w-0 break-words">{probeError}</span>
        </div>
      )}
      {hostKeyVerification ? (
        <div className="mt-2 rounded-[10px] border border-warn bg-warn-soft px-3 py-2.5 text-xs">
          <div className="flex items-start gap-1.5 font-semibold text-warn">
            <ShieldAlert className="mt-0.5 size-3.5 shrink-0" />
            <span>Verify the host key before connecting</span>
          </div>
          <p className="mt-1.5 leading-relaxed text-ink-2">
            OpenSUI uses strict host-key checking and never trusts a new or changed key silently. Verify the fingerprint with the server operator once, then check this server again.
          </p>
          {probeGuidance && <p className="mt-1.5 break-words text-ink-3">{probeGuidance}</p>}
          <div className="mt-2 flex flex-wrap items-center gap-2">
            <code className="inset min-w-0 flex-1 basis-40 break-all px-2.5 py-1.5 font-mono text-[11.5px] text-ink">ssh {row.target}</code>
            <CopyButton value={`ssh ${row.target}`} label="Copy ssh command" copiedLabel="Copied" className="h-8 px-2.5" />
          </div>
        </div>
      ) : probeGuidance && (
        <div className={cx('mt-2 flex items-start gap-1.5 rounded-[10px] px-2.5 py-2 text-xs', probe?.status === 'done' && probe.result.reachable ? 'bg-warn-soft text-warn' : 'bg-bad-soft text-bad')}>
          <ShieldAlert className="mt-0.5 size-3.5 shrink-0" />
          <span className="min-w-0 break-words">{probeGuidance}</span>
        </div>
      )}
      {!actionable && !targetValidation.ok && (
        <div role="alert" className="mt-2 rounded-[10px] bg-bad-soft px-2.5 py-2 text-xs text-bad">{targetValidation.error}</div>
      )}

      {editing && (
        <form
          className="mt-3 rounded-[10px] bg-sunken p-2.5"
          onSubmit={saveCustomTarget}
          onKeyDown={(event) => {
            if (event.key === 'Escape') setEditing(false);
          }}
        >
          <label className="field-label">Edit custom host
            <input
              value={editValue}
              onChange={(event) => {
                setEditValue(event.target.value);
                if (editError) setEditError(null);
              }}
              autoFocus
              autoComplete="off"
              spellCheck={false}
              aria-invalid={Boolean(editError)}
              className="field font-mono"
            />
          </label>
          {editError && <div role="alert" className="mt-2 text-xs font-medium text-bad">{editError}</div>}
          <div className="mt-2.5 flex flex-wrap gap-2">
            <button type="submit" className="cute-button max-md:min-h-10">Save host</button>
            <button type="button" onClick={() => setEditing(false)} className="outline-button max-md:min-h-10">Cancel</button>
          </div>
        </form>
      )}

      <details className="group mt-3 rounded-[10px] bg-sunken px-2.5 py-2">
        <summary className="flex min-h-9 cursor-pointer list-none items-center gap-2 text-xs font-semibold text-ink-2 select-none">
          <Plus className="size-3.5 shrink-0 transition-transform group-open:rotate-45" />
          <span>Advanced install options</span>
          <span className="ml-auto font-normal text-ink-3">service · dry run · source</span>
        </summary>
        <div className="grid gap-2 pt-2">
          <InstallOptionCheckbox label="Install systemd service" checked={installOptions.installService} disabled={installRunning} onChange={(value) => onInstallOptionChange(row.target, 'installService', value)} />
          <InstallOptionCheckbox label="Dry run" checked={installOptions.dryRun} disabled={installRunning} onChange={(value) => onInstallOptionChange(row.target, 'dryRun', value)} />
          <InstallOptionCheckbox label="Build from source" checked={installOptions.fromSource} disabled={installRunning} onChange={(value) => onInstallOptionChange(row.target, 'fromSource', value)} />
        </div>
      </details>

      <div className="mt-3 flex flex-wrap items-center gap-1.5">
        {tunnel ? (
          <a
            href={tunnel.local_url}
            target="_blank"
            rel="noopener noreferrer"
            onClick={(event) => {
              event.preventDefault();
              void openExternalUrl(tunnel.local_url).catch(() => undefined);
            }}
            className="cute-button max-md:min-h-10"
          >
            <ExternalLink className="size-3.5" /> Open
          </a>
        ) : probe?.status === 'done' && probe.result.reachable && probe.result.opensui_installed ? (
          <button type="button" disabled={!actionable || tunnelBusy} onClick={() => onStartTunnel(row.target)} className="cute-button max-md:min-h-10">
            <ExternalLink className="size-3.5" /> {tunnelBusy ? 'Connecting…' : 'Connect tunnel'}
          </button>
        ) : probe?.status === 'done' && probe.result.reachable ? (
          <button type="button" disabled={!actionable || installRunning} onClick={() => onInstall(row)} className="cute-button max-md:min-h-10">
            <Terminal className="size-3.5" /> {installRunning ? 'Installing…' : 'Install OpenSUI'}
          </button>
        ) : (
          <button type="button" disabled={!actionable || probe?.status === 'loading'} onClick={() => onProbe(row.target)} className="cute-button max-md:min-h-10">
            <ShieldCheck className="size-3.5" /> {probe?.status === 'loading' ? 'Checking…' : 'Check server'}
          </button>
        )}
        {probe?.status === 'done' && probe.result.reachable && (
          <button type="button" disabled={!actionable} onClick={() => onProbe(row.target)} className="outline-button max-md:min-h-10">
            <ShieldCheck className="size-3.5" /> Recheck server
          </button>
        )}
        {row.source === 'custom' && (
          <button
            type="button"
            disabled={customEditLocked || editing}
            onClick={() => {
              setEditValue(row.target);
              setEditError(null);
              setEditing(true);
            }}
            className="outline-button max-md:min-h-10"
          >
            Edit host
          </button>
        )}
        {tunnel && (
          <>
            <CopyButton value={tunnel.local_url} label="Copy URL" copiedLabel="Copied" />
            <button type="button" disabled={tunnelBusy} onClick={() => onStopTunnel(row.target)} className="outline-button max-md:min-h-10" data-tone="bad">
              <Square className="size-3.5" /> {tunnelBusy ? 'Disconnecting…' : 'Disconnect'}
            </button>
          </>
        )}
      </div>

      {tunnelError && (
        <div role="alert" className="mt-2 rounded-[10px] bg-bad-soft px-2.5 py-2 text-xs break-words text-bad">{tunnelError}</div>
      )}

      {tunnel && (
        <div className="mt-3 rounded-[10px] border border-line bg-good-soft px-2.5 py-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="chip" data-tone="good">tunnel active</span>
            <code className="min-w-0 flex-1 basis-48 break-all font-mono text-[11.5px] font-semibold text-ink">{tunnel.local_url}</code>
          </div>
          <div className="mt-1 text-[11px] text-ink-3">local port {tunnel.local_port} forwards to remote port {tunnel.remote_port}</div>
        </div>
      )}

      <InstallStatusNotice state={installState} />
      <InstallLogViewer target={row.target} state={installState} onClose={() => onCloseInstallLog(row.target)} />
    </article>
  );
}

export function RemoteSshServersCard() {
  const desktop = isTauriRuntime();
  const [hosts, setHosts] = useState<SshHostEntry[]>([]);
  const [customTargets, setCustomTargets] = useState<string[]>([]);
  const [customTargetInput, setCustomTargetInput] = useState('');
  const [customTargetError, setCustomTargetError] = useState<string | null>(null);
  const [tunnels, setTunnels] = useState<SshTunnelInfo[]>([]);
  const [loading, setLoading] = useState(desktop);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [probes, setProbes] = useState<Record<string, ProbeUiState>>({});
  const [installOptions, setInstallOptions] = useState<Record<string, InstallOptions>>({});
  const [installStates, setInstallStates] = useState<Record<string, InstallUiState>>({});
  const [tunnelBusy, setTunnelBusy] = useState<Record<string, boolean>>({});
  const [tunnelErrors, setTunnelErrors] = useState<Record<string, string>>({});
  const loadGenerationRef = useRef(0);
  const latestLoadRequestRef = useRef(0);
  const probeGenerationRef = useRef<Record<string, number>>({});

  const loadDesktopState = useCallback(async () => {
    if (!desktop) return;
    const generation = ++loadGenerationRef.current;
    latestLoadRequestRef.current = generation;
    setLoading(true);
    try {
      const [hostEntries, activeTunnels] = await Promise.all([listSshHosts(), listSshTunnels()]);
      if (generation !== loadGenerationRef.current) return;
      setHosts(Array.isArray(hostEntries) ? hostEntries : []);
      setTunnels(Array.isArray(activeTunnels) ? activeTunnels : []);
      setLoadError(null);
    } catch (error) {
      if (generation === loadGenerationRef.current) {
        setLoadError(errorMessage(error, 'Unable to read SSH hosts and tunnels.'));
      }
    } finally {
      if (latestLoadRequestRef.current === generation) {
        setLoading(false);
      }
    }
  }, [desktop]);

  useEffect(() => {
    void loadDesktopState();
  }, [loadDesktopState]);

  const handleInstallLog = useCallback((payload: unknown) => {
    if (!isSshInstallLogEvent(payload)) return;
    setInstallStates((current) => {
      const existing = current[payload.target];
      if (!existing?.open || existing.status !== 'running') return current;
      const lines = [...existing.lines, { stream: payload.stream, line: payload.line }].slice(-MAX_INSTALL_LOG_LINES);
      return {
        ...current,
        [payload.target]: { ...existing, lines },
      };
    });
  }, []);

  useTauriEvent(TAURI_EVENT_SSH_INSTALL_LOG, handleInstallLog);

  const rows = useMemo(() => {
    const output: RemoteHostRow[] = [];
    const seenTargets = new Set<string>();
    hosts.forEach((host) => {
      if (!host.alias || seenTargets.has(host.alias)) return;
      seenTargets.add(host.alias);
      output.push(rowFromConfigHost(host));
    });
    for (const target of customTargets) {
      if (seenTargets.has(target)) continue;
      seenTargets.add(target);
      output.push(rowFromCustomTarget(target));
    }
    return output;
  }, [hosts, customTargets]);

  const addCustomTarget = (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const validation = validateCustomSshTarget(customTargetInput);
    if (!validation.ok) {
      setCustomTargetError(validation.error);
      return;
    }
    if (rows.some((row) => row.target === validation.target)) {
      setCustomTargetError('That host is already listed.');
      return;
    }
    setCustomTargets((current) => [...current, validation.target]);
    setCustomTargetInput('');
    setCustomTargetError(null);
  };

  const editCustomTarget = useCallback((previousTarget: string, rawNextTarget: string): string | null => {
    const validation = validateCustomSshTarget(rawNextTarget);
    if (!validation.ok) return validation.error;
    if (validation.target !== previousTarget && rows.some((row) => row.target === validation.target)) return 'That host is already listed.';
    if (validation.target !== previousTarget) {
      setCustomTargets((current) => current.map((target) => target === previousTarget ? validation.target : target));
      setProbes((current) => {
        const next = { ...current };
        delete next[previousTarget];
        return next;
      });
      setInstallOptions((current) => {
        const next = { ...current };
        delete next[previousTarget];
        return next;
      });
      setInstallStates((current) => {
        const next = { ...current };
        delete next[previousTarget];
        return next;
      });
      setTunnelBusy((current) => {
        const next = { ...current };
        delete next[previousTarget];
        return next;
      });
      setTunnelErrors((current) => {
        const next = { ...current };
        delete next[previousTarget];
        return next;
      });
    }
    return null;
  }, [rows]);

  const runProbe = useCallback(async (target: string) => {
    const generation = (probeGenerationRef.current[target] ?? 0) + 1;
    probeGenerationRef.current[target] = generation;
    setProbes((current) => ({ ...current, [target]: { status: 'loading' } }));
    try {
      const result = await probeSshHost(target);
      if (probeGenerationRef.current[target] === generation) {
        setProbes((current) => ({ ...current, [target]: { status: 'done', result } }));
      }
    } catch (error) {
      if (probeGenerationRef.current[target] === generation) {
        setProbes((current) => ({ ...current, [target]: { status: 'error', message: errorMessage(error, 'Unable to check this server.') } }));
      }
    }
  }, []);

  const updateInstallOption = useCallback((target: string, key: InstallOptionKey, value: boolean) => {
    setInstallOptions((current) => ({
      ...current,
      [target]: { ...DEFAULT_INSTALL_OPTIONS, ...current[target], [key]: value },
    }));
  }, []);

  const runInstall = useCallback(async (row: RemoteHostRow) => {
    const target = row.target;
    const options = installOptions[target] ?? DEFAULT_INSTALL_OPTIONS;
    setInstallStates((current) => ({
      ...current,
      [target]: { open: true, status: 'running', lines: [], message: null },
    }));
    try {
      const result = await installOpensuiOverSsh({
        target,
        install_service: options.installService,
        version: null,
        from_source: options.fromSource,
        dry_run: options.dryRun,
      });
      setInstallStates((current) => {
        const existing = current[target] ?? { open: true, status: 'running' as const, lines: [] };
        const resultLines = Array.isArray(result.log_lines)
          ? result.log_lines.slice(-MAX_INSTALL_LOG_LINES).map((line) => ({ stream: 'stdout' as const, line }))
          : [];
        return {
          ...current,
          [target]: {
            ...existing,
            open: true,
            status: result.success ? 'success' : 'error',
            lines: resultLines.length > 0 ? resultLines : existing.lines,
            message: result.error ?? (result.success ? null : 'The installer did not complete successfully.'),
            exitCode: result.exit_code ?? null,
            serviceEnabled: result.service_enabled,
          },
        };
      });
    } catch (error) {
      setInstallStates((current) => {
        const existing = current[target] ?? { open: true, status: 'running' as const, lines: [] };
        return {
          ...current,
          [target]: {
            ...existing,
            open: true,
            status: 'error',
            message: errorMessage(error, 'Unable to install the headless server.'),
          },
        };
      });
    }
  }, [installOptions]);

  const closeInstallLog = useCallback((target: string) => {
    setInstallStates((current) => {
      const existing = current[target];
      if (!existing) return current;
      return { ...current, [target]: { ...existing, open: false } };
    });
  }, []);

  const startTunnel = useCallback(async (target: string) => {
    loadGenerationRef.current += 1;
    setTunnelBusy((current) => ({ ...current, [target]: true }));
    setTunnelErrors((current) => {
      const next = { ...current };
      delete next[target];
      return next;
    });
    try {
      const info = await startSshTunnel({ target });
      setTunnels((current) => [...current.filter((tunnel) => tunnel.target !== info.target), info]);
    } catch (error) {
      setTunnelErrors((current) => ({ ...current, [target]: errorMessage(error, 'Unable to connect the SSH tunnel.') }));
    } finally {
      loadGenerationRef.current += 1;
      setTunnelBusy((current) => ({ ...current, [target]: false }));
    }
  }, []);

  const stopTunnel = useCallback(async (target: string) => {
    loadGenerationRef.current += 1;
    setTunnelBusy((current) => ({ ...current, [target]: true }));
    setTunnelErrors((current) => {
      const next = { ...current };
      delete next[target];
      return next;
    });
    try {
      const stopped = await stopSshTunnel(target);
      setTunnels((current) => stopped
        ? current.filter((tunnel) => tunnel.target !== target)
        : current.map((tunnel) => tunnel.target === target ? { ...tunnel, active: false } : tunnel));
    } catch (error) {
      setTunnelErrors((current) => ({ ...current, [target]: errorMessage(error, 'Unable to stop the SSH tunnel.') }));
    } finally {
      loadGenerationRef.current += 1;
      setTunnelBusy((current) => ({ ...current, [target]: false }));
    }
  }, []);

  const activeTunnelCount = tunnels.filter((tunnel) => tunnel.active).length;

  return (
    <section className="card overflow-hidden" aria-labelledby="remote-ssh-servers-title">
      <div className="flex flex-wrap items-start justify-between gap-2 px-3.5 pt-3 pb-2.5">
        <div className="min-w-0">
          <h2 id="remote-ssh-servers-title" className="section-title flex items-center gap-2"><Server className="size-4 text-accent" /> Remote SSH servers</h2>
          <div className="hint mt-0.5">One-click headless OpenSUI servers and loopback SSH tunnels.</div>
        </div>
        {desktop && (
          <div className="flex flex-wrap items-center gap-1.5">
            {activeTunnelCount > 0 && <span className="chip" data-tone="good">{activeTunnelCount} active tunnel{activeTunnelCount === 1 ? '' : 's'}</span>}
            <button type="button" onClick={() => void loadDesktopState()} disabled={loading} className="ghost-button h-8 px-2.5">
              <RefreshCw className={cx('size-3.5', loading && 'animate-spin')} /> Refresh
            </button>
          </div>
        )}
      </div>

      {!desktop ? <BrowserFallback /> : (
        <>
          <form onSubmit={addCustomTarget} className="border-t border-line bg-sunken px-3.5 py-3">
            <div className="grid items-end gap-2.5 sm:grid-cols-[minmax(0,1fr)_auto]">
              <label className="field-label">Custom host
                <input
                  value={customTargetInput}
                  onChange={(event) => {
                    setCustomTargetInput(event.target.value);
                    if (customTargetError) setCustomTargetError(null);
                  }}
                  placeholder="user@hostname"
                  autoComplete="off"
                  spellCheck={false}
                  aria-invalid={Boolean(customTargetError)}
                  className="field font-mono"
                />
              </label>
              <button type="submit" className="outline-button max-md:min-h-11">
                <Plus className="size-3.5" /> Add custom host
              </button>
            </div>
            {customTargetError ? (
              <div role="alert" className="mt-2 text-xs font-medium text-bad">{customTargetError}</div>
            ) : (
              <p className="hint mt-2">Add a user@hostname target even before it is saved in ~/.ssh/config. Spaces and leading dashes are rejected locally.</p>
            )}
          </form>

          {loadError && (
            <div role="alert" className="mx-3.5 mt-3 flex items-start gap-1.5 rounded-[10px] bg-bad-soft px-2.5 py-2 text-xs text-bad">
              <ShieldAlert className="mt-0.5 size-3.5 shrink-0" />
              <span className="min-w-0 break-words">{loadError}</span>
            </div>
          )}

          {rows.length > 0 && (
            <div className="grid gap-3 px-3.5 py-3 xl:grid-cols-2">
              {rows.map((row) => {
                const tunnel = tunnels.find((item) => item.target === row.target && item.active);
                return (
                  <SshHostCard
                    key={row.key}
                    row={row}
                    probe={probes[row.target]}
                    installState={installStates[row.target] ?? IDLE_INSTALL_STATE}
                    installOptions={installOptions[row.target] ?? DEFAULT_INSTALL_OPTIONS}
                    tunnel={tunnel}
                    tunnelBusy={Boolean(tunnelBusy[row.target])}
                    tunnelError={tunnelErrors[row.target]}
                    onProbe={(target) => void runProbe(target)}
                    onInstall={(item) => void runInstall(item)}
                    onInstallOptionChange={updateInstallOption}
                    onCloseInstallLog={closeInstallLog}
                    onStartTunnel={(target) => void startTunnel(target)}
                    onStopTunnel={(target) => void stopTunnel(target)}
                    onEditCustomTarget={editCustomTarget}
                  />
                );
              })}
            </div>
          )}

          {loading && rows.length === 0 && (
            <div className="flex items-center gap-2 px-3.5 pb-3.5 text-xs text-ink-3">
              <RefreshCw className="size-3.5 animate-spin" /> Reading ~/.ssh/config…
            </div>
          )}
          {!loading && rows.length === 0 && !loadError && (
            <EmptyState title="No SSH hosts yet" mascot="curious" className="mx-3.5 mb-3.5 shadow-none">
              Add a custom host above, or save a Host entry in ~/.ssh/config and tap Refresh.
            </EmptyState>
          )}
        </>
      )}
    </section>
  );
}
