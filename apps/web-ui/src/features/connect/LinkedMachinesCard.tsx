import { useCallback, useEffect, useRef, useState } from 'react';
import {
  CheckCircle2,
  Cpu,
  Laptop,
  Link2,
  Loader2,
  Plus,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Trash2,
} from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { api } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type {
  LinkedEnvironmentAccessLevel,
  LinkedEnvironmentSummaryDto,
  SelfEnvironmentInfoDto,
} from '../../types/protocol';

const ACCESS_LEVEL_OPTIONS: Array<{ value: LinkedEnvironmentAccessLevel; label: string; hint: string }> = [
  { value: 'read-only', label: 'Read-only', hint: 'Browse folders, discover repos, inspect providers & Needs You' },
  { value: 'approval-required', label: 'Approval required', hint: 'Delegate tasks clamped to WorkspaceOnly' },
  { value: 'task-delegate', label: 'Task delegate', hint: 'Run delegated tasks & distributed RSI workers' },
  { value: 'full-access', label: 'Full access', hint: 'Personal machines only — never chains across hops' },
];

function statusTone(status: LinkedEnvironmentSummaryDto['status']): 'good' | 'warn' | 'bad' | undefined {
  if (status === 'active') return 'good';
  if (status === 'pending') return 'warn';
  if (status === 'revoked' || status === 'expired') return 'bad';
  return undefined;
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

export function LinkedMachinesCard() {
  const { state, notify } = useWorkspace();
  const live = state.connectionMode === 'live';

  const [selfEnv, setSelfEnv] = useState<SelfEnvironmentInfoDto | null>(null);
  const [envs, setEnvs] = useState<LinkedEnvironmentSummaryDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [label, setLabel] = useState('');
  const [baseUrl, setBaseUrl] = useState('');
  const [accessLevel, setAccessLevel] = useState<LinkedEnvironmentAccessLevel>('task-delegate');
  const [expiresInDays, setExpiresInDays] = useState('30');
  const [submitting, setSubmitting] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  // Keep bearer token strictly in the uncontrolled password input ref — never in React state or storage.
  const tokenInputRef = useRef<HTMLInputElement>(null);

  const [probingId, setProbingId] = useState<string | null>(null);
  const [confirmRevokeId, setConfirmRevokeId] = useState<string | null>(null);
  const [revokingId, setRevokingId] = useState<string | null>(null);
  const refreshGenRef = useRef(0);

  const refresh = useCallback(async () => {
    const gen = ++refreshGenRef.current;
    if (!live) {
      setSelfEnv(null);
      setEnvs([]);
      setLoadError(null);
      setLoading(false);
      return;
    }
    setLoading(true);
    setLoadError(null);
    try {
      const [selfInfo, linked] = await Promise.all([
        api.getSelfEnvironment(),
        api.listEnvironments(),
      ]);
      if (gen !== refreshGenRef.current) return;
      setSelfEnv(selfInfo);
      setEnvs(linked);
    } catch (error) {
      if (gen !== refreshGenRef.current) return;
      setLoadError(errorMessage(error, 'Could not load linked dev machines.'));
    } finally {
      if (gen === refreshGenRef.current) setLoading(false);
    }
  }, [live]);

  useEffect(() => () => { refreshGenRef.current += 1; }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const handleLink = async (event: React.FormEvent) => {
    event.preventDefault();
    setFormError(null);
    const tokenInput = tokenInputRef.current;
    const rawToken = tokenInput?.value.trim() ?? '';
    // Clear immediately so token material never lingers in the DOM even if validation fails.
    if (tokenInput) tokenInput.value = '';

    if (!label.trim()) {
      setFormError('Enter a friendly label for the machine.');
      return;
    }
    if (!baseUrl.trim()) {
      setFormError('Enter an https:// or Tailscale/loopback http:// URL.');
      return;
    }
    if (rawToken.length < 6) {
      setFormError('Enter the target daemon bearer token (at least 6 characters).');
      return;
    }
    const parsedDays = Number.parseInt(expiresInDays, 10);
    const safeDays = Number.isFinite(parsedDays) ? Math.min(365, Math.max(1, parsedDays)) : 30;

    setSubmitting(true);
    try {
      const linked = await api.linkEnvironment({
        label: label.trim(),
        base_url: baseUrl.trim(),
        access_level: accessLevel,
        auth_token: rawToken,
        expires_in_days: safeDays,
      });
      setEnvs((current) => [linked, ...current.filter((item) => item.id !== linked.id)]);
      setLabel('');
      setBaseUrl('');
      setExpiresInDays('30');
      notify(`Linked ${linked.remote_label} (${linked.access_level}).`, 'success');
    } catch (error) {
      setFormError(errorMessage(error, 'Could not verify and link that machine.'));
    } finally {
      setSubmitting(false);
    }
  };

  const handleProbe = async (env: LinkedEnvironmentSummaryDto) => {
    setProbingId(env.id);
    try {
      const updated = await api.probeEnvironment(env.id);
      setEnvs((current) => current.map((item) => (item.id === updated.id ? updated : item)));
      notify(`Reached ${updated.remote_label}.`, 'success');
    } catch (error) {
      notify(errorMessage(error, `Could not reach ${env.remote_label}.`), 'error');
      void refresh();
    } finally {
      setProbingId(null);
    }
  };

  const handleRevoke = async (env: LinkedEnvironmentSummaryDto) => {
    setRevokingId(env.id);
    try {
      await api.revokeEnvironment(env.id);
      setConfirmRevokeId(null);
      notify(`Revoked link to ${env.remote_label}.`, 'success');
      await refresh();
    } catch (error) {
      notify(errorMessage(error, `Could not revoke ${env.remote_label}.`), 'error');
    } finally {
      setRevokingId(null);
    }
  };

  return (
    <section className="card overflow-hidden" aria-labelledby="linked-machines-heading" data-testid="linked-machines-card">
      <div className="flex flex-wrap items-start justify-between gap-2 px-3.5 pt-3 pb-2.5">
        <div>
          <h2 id="linked-machines-heading" className="section-title flex items-center gap-2">
            <Laptop className="size-4 text-accent" /> Linked dev machines
          </h2>
          <p className="hint mt-0.5">
            One-way, non-chaining links over HTTPS or Tailscale. The setup token is used once to enroll a scoped per-link token; target hosts store only its BLAKE3 hash and callers vault only the scoped token.
          </p>
        </div>
        {live && (
          <button type="button" onClick={() => void refresh()} disabled={loading} className="ghost-button h-8 min-h-11 px-2.5 md:min-h-8">
            <RefreshCw className={cx('size-3.5', loading && 'animate-spin')} /> Refresh
          </button>
        )}
      </div>

      {!live && (
        <div className="border-t border-line p-3.5">
          <p className="hint">Connect to a live daemon to link remote dev machines, browse their folders, and delegate tasks across your tailnet.</p>
        </div>
      )}

      {live && (
        <div className="grid gap-3.5 border-t border-line p-3.5">
          {loadError && (
            <div role="alert" className="flex items-start gap-2 rounded-xl bg-bad-soft px-3 py-2 text-xs text-bad">
              <ShieldAlert className="mt-0.5 size-4 shrink-0" />
              <span>{loadError}</span>
            </div>
          )}

          {selfEnv && (
            <div className="inset flex flex-wrap items-center justify-between gap-2.5 p-3" data-testid="self-environment-summary">
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="text-[13px] font-semibold text-ink">This machine</span>
                  <span className="chip" data-tone="accent">{selfEnv.host_label}</span>
                  <span className="chip">{selfEnv.os}/{selfEnv.arch}</span>
                </div>
                <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-ink-3">
                  <span className="inline-flex items-center gap-1"><Cpu className="size-3.5" /> {selfEnv.ready_provider_count} ready provider{selfEnv.ready_provider_count === 1 ? '' : 's'}</span>
                  <span className="font-mono text-[11px]">v{selfEnv.version}</span>
                  <span className="font-mono text-[11px]">{selfEnv.environment_id}</span>
                </div>
              </div>
              <span className="chip" data-tone="good"><ShieldCheck className="size-3" /> {selfEnv.sandbox_tier}</span>
            </div>
          )}

          <div className="grid gap-2">
            {envs.filter((env) => env.direction === 'outgoing').length === 0 && !loading && (
              <EmptyState title="No linked dev machines yet" mascot="cozy" className="shadow-none!">
                Link your laptop, Mac Studio, or Tailscale devbox below to browse its repos and delegate work safely.
              </EmptyState>
            )}
            {envs.filter((env) => env.direction === 'outgoing').map((env) => {
              const confirming = confirmRevokeId === env.id;
              return (
                <article key={env.id} className="inset p-3" data-linked-env={env.id}>
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <Link2 className="size-3.5 shrink-0 text-accent" aria-hidden />
                        <span className="truncate text-[13px] font-semibold text-ink">{env.remote_label}</span>
                        <span className="chip" data-tone={statusTone(env.status)}>{env.status}</span>
                        <span className="chip">{env.access_level}</span>
                        {env.capabilities.os && env.capabilities.arch && (
                          <span className="chip">{env.capabilities.os}/{env.capabilities.arch}</span>
                        )}
                      </div>
                      <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-ink-3">
                        {env.base_url && <span className="font-mono text-[11px] break-all">{env.base_url}</span>}
                        {typeof env.capabilities.ready_provider_count === 'number' && (
                          <span>{env.capabilities.ready_provider_count} ready provider{env.capabilities.ready_provider_count === 1 ? '' : 's'}</span>
                        )}
                        {env.last_reached_at && (
                          <span className="inline-flex items-center gap-1">
                            <CheckCircle2 className="size-3 text-good" /> reached {timeAgo(env.last_reached_at)}
                          </span>
                        )}
                        {env.last_error && <span className="text-bad">{env.last_error}</span>}
                      </div>
                    </div>
                    {env.status === 'active' && (
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => void handleProbe(env)}
                          disabled={probingId === env.id}
                          className="outline-button h-8 min-h-11 px-2.5 text-xs md:min-h-8"
                        >
                          {probingId === env.id ? <Loader2 className="size-3.5 animate-spin" /> : <RefreshCw className="size-3.5" />}
                          Probe
                        </button>
                        <button
                          type="button"
                          onClick={() => setConfirmRevokeId(confirming ? null : env.id)}
                          className="outline-button h-8 min-h-11 px-2.5 text-xs text-bad md:min-h-8"
                        >
                          <Trash2 className="size-3.5" /> Revoke
                        </button>
                      </div>
                    )}
                  </div>
                  {confirming && (
                    <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-line bg-bad-soft p-2.5">
                      <p className="text-xs text-ink-2">
                        Revoke <strong className="font-semibold text-bad">{env.remote_label}</strong> and drop its vaulted token?
                      </p>
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          disabled={revokingId === env.id}
                          onClick={() => void handleRevoke(env)}
                          className="danger-solid h-8 min-h-11 px-3 text-xs md:min-h-8"
                        >
                          {revokingId === env.id ? 'Revoking…' : 'Confirm revoke'}
                        </button>
                        <button
                          type="button"
                          disabled={revokingId === env.id}
                          onClick={() => setConfirmRevokeId(null)}
                          className="outline-button h-8 min-h-11 px-2.5 text-xs md:min-h-8"
                        >
                          Cancel
                        </button>
                      </div>
                    </div>
                  )}
                </article>
              );
            })}
          </div>

          {envs.some((env) => env.direction === 'incoming') && (
            <div className="grid gap-2" data-testid="incoming-links-section">
              <h3 className="text-[13px] font-semibold text-ink">Incoming links (access to this machine)</h3>
              {envs.filter((env) => env.direction === 'incoming').map((env) => {
                const confirming = confirmRevokeId === env.id;
                return (
                  <article key={env.id} className="inset p-3" data-incoming-env={env.id}>
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <ShieldCheck className="size-3.5 shrink-0 text-good" aria-hidden />
                          <span className="truncate text-[13px] font-semibold text-ink">{env.remote_label}</span>
                          <span className="chip" data-tone={statusTone(env.status)}>{env.status}</span>
                          <span className="chip">{env.access_level}</span>
                        </div>
                        <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-ink-3">
                          <span className="font-mono text-[11px]">{env.remote_environment_id}</span>
                          {env.remote_key_fingerprint && (
                            <span className="font-mono text-[11px]">{env.remote_key_fingerprint}</span>
                          )}
                        </div>
                      </div>
                      {env.status === 'active' && (
                        <button
                          type="button"
                          onClick={() => setConfirmRevokeId(confirming ? null : env.id)}
                          className="outline-button h-8 min-h-11 px-2.5 text-xs text-bad md:min-h-8"
                        >
                          <Trash2 className="size-3.5" /> Revoke
                        </button>
                      )}
                    </div>
                    {confirming && (
                      <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-line bg-bad-soft p-2.5">
                        <p className="text-xs text-ink-2">
                          Revoke incoming access from <strong className="font-semibold text-bad">{env.remote_label}</strong> immediately?
                        </p>
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            disabled={revokingId === env.id}
                            onClick={() => void handleRevoke(env)}
                            className="danger-solid h-8 min-h-11 px-3 text-xs md:min-h-8"
                          >
                            {revokingId === env.id ? 'Revoking…' : 'Confirm revoke'}
                          </button>
                          <button
                            type="button"
                            disabled={revokingId === env.id}
                            onClick={() => setConfirmRevokeId(null)}
                            className="outline-button h-8 min-h-11 px-2.5 text-xs md:min-h-8"
                          >
                            Cancel
                          </button>
                        </div>
                      </div>
                    )}
                  </article>
                );
              })}
            </div>
          )}

          <form onSubmit={(event) => void handleLink(event)} className="rounded-xl border border-line bg-surface p-3" aria-label="Link a dev machine">
            <h3 className="text-[13px] font-semibold text-ink">Link a dev machine</h3>
            <div className="mt-2.5 grid gap-2.5 sm:grid-cols-2">
              <label className="field-label">
                <span>Machine label</span>
                <input
                  value={label}
                  onChange={(event) => setLabel(event.target.value)}
                  placeholder="Mac Studio"
                  aria-label="Machine label"
                  className="field min-h-11"
                />
              </label>
              <label className="field-label">
                <span>Tailscale or HTTPS URL</span>
                <input
                  value={baseUrl}
                  onChange={(event) => setBaseUrl(event.target.value)}
                  placeholder="https://mac-studio.tail1234.ts.net"
                  autoComplete="off"
                  spellCheck={false}
                  aria-label="Remote daemon URL"
                  className="field min-h-11 font-mono text-[12.5px]"
                />
              </label>
              <label className="field-label">
                <span>Access level</span>
                <select
                  value={accessLevel}
                  onChange={(event) => setAccessLevel(event.target.value as LinkedEnvironmentAccessLevel)}
                  aria-label="Access level"
                  className="field min-h-11"
                >
                  {ACCESS_LEVEL_OPTIONS.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      {opt.label} — {opt.hint}
                    </option>
                  ))}
                </select>
              </label>
              <label className="field-label">
                <span>Expiry (days)</span>
                <input
                  type="number"
                  min={1}
                  max={365}
                  value={expiresInDays}
                  onChange={(event) => setExpiresInDays(event.target.value)}
                  aria-label="Expiry days"
                  className="field min-h-11"
                />
              </label>
              <label className="field-label sm:col-span-2">
                <span>Remote daemon token</span>
                <input
                  ref={tokenInputRef}
                  type="password"
                  autoComplete="off"
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  data-1p-ignore="true"
                  data-lpignore="true"
                  placeholder="Paste once — cleared immediately and stored in the vault"
                  aria-label="Remote daemon token"
                  className="field min-h-11 font-mono"
                />
              </label>
            </div>
            {formError && <p role="alert" className="mt-2 text-xs font-medium text-bad">{formError}</p>}
            <div className="mt-3 flex justify-end">
              <button type="submit" disabled={submitting} className="cute-button h-9 min-h-11 px-4 md:min-h-9">
                {submitting ? <Loader2 className="size-4 animate-spin" /> : <Plus className="size-4" />}
                {submitting ? 'Testing & linking…' : 'Test & Link'}
              </button>
            </div>
          </form>
        </div>
      )}
    </section>
  );
}
