import { useCallback, useEffect, useMemo, useState } from 'react';
import { Ban, CheckCircle2, Download, PackageSearch, Pin, RefreshCw, RotateCcw, Search, ShieldCheck, Trash2, Undo2 } from 'lucide-react';
import { api, isOfflineQueueReceipt } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { AcpRegistryAgentDto, AcpRegistryCatalogDto, AcpSyncReportDto } from '../../types/protocol';

type RegistryFilter = 'all' | 'installed' | 'updates' | 'binary' | 'npx' | 'uvx';

interface RegistryAgentView {
  id: string;
  providerId: string;
  name: string;
  version: string;
  description: string;
  kinds: string[];
  installed: boolean;
  installedVersion: string | null;
  previousVersion: string | null;
  checksumVerified: boolean;
  updateAvailable: boolean;
  disabled: boolean;
  pinnedVersion: string | null;
  overridden: boolean;
  searchText: string;
}

const FILTERS: Array<{ key: RegistryFilter; label: string }> = [
  { key: 'all', label: 'All' },
  { key: 'installed', label: 'Installed' },
  { key: 'updates', label: 'Updates' },
  { key: 'binary', label: 'Binary' },
  { key: 'npx', label: 'NPX' },
  { key: 'uvx', label: 'UVX' },
];

function textOrNull(value: unknown): string | null {
  return typeof value === 'string' && value.trim() ? value : null;
}

function errorText(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function isHashlessVerificationError(error: unknown): boolean {
  return /does not declare sha256|hashless|allow_unverified_hashless/i.test(errorText(error, ''));
}

function normalizeAgent(agent: AcpRegistryAgentDto, catalog: AcpRegistryCatalogDto): RegistryAgentView {
  const kind = textOrNull(agent.distribution_kind)?.toLowerCase() ?? 'unavailable';
  const overridden = Boolean(catalog.overridden_agents?.includes(agent.id)) || agent.disabled === true || Boolean(textOrNull(agent.pinned_version)) || kind === 'override';
  return {
    id: agent.id,
    providerId: textOrNull(agent.provider_id) ?? `acp:${agent.id}`,
    name: textOrNull(agent.name) ?? agent.id,
    version: textOrNull(agent.version) ?? textOrNull(agent.installed_version) ?? 'unknown',
    description: textOrNull(agent.description) ?? 'No upstream description published yet.',
    kinds: [kind],
    installed: agent.installed === true,
    installedVersion: textOrNull(agent.installed_version),
    previousVersion: textOrNull(agent.previous_version),
    checksumVerified: agent.installed === true && agent.checksum_verified === true && kind === 'binary',
    updateAvailable: agent.update_available === true,
    disabled: agent.disabled === true,
    pinnedVersion: textOrNull(agent.pinned_version),
    overridden,
    searchText: `${agent.id} ${agent.name} ${agent.description} ${kind}`.toLowerCase(),
  };
}

function SmallFact({ label, value, tone }: { label: string; value: string | number; tone?: 'good' | 'warn' | 'bad' | 'accent' }) {
  return (
    <div className="inset min-w-0 px-2.5 py-2">
      <div className="eyebrow text-ink-2">{label}</div>
      <div className={cx('mt-0.5 break-words font-mono text-[15px] font-semibold tabular-nums', tone === 'good' && 'text-good', tone === 'warn' && 'text-warn', tone === 'bad' && 'text-bad', tone === 'accent' && 'text-accent', !tone && 'text-ink')}>{value}</div>
    </div>
  );
}

export function AcpRegistryManager() {
  const { state, loadAcpRegistry, syncAcpRegistry, refreshWorkspace, notify } = useWorkspace();
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<RegistryFilter>('all');
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [autoUpdating, setAutoUpdating] = useState(false);
  const [actionBusy, setActionBusy] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [hashless, setHashless] = useState<{ agent: RegistryAgentView; message: string } | null>(null);
  const [confirmUninstall, setConfirmUninstall] = useState<string | null>(null);
  const [autoReport, setAutoReport] = useState<AcpSyncReportDto | null>(null);
  const live = state.connectionMode === 'live';
  const catalog = state.acpRegistry;
  const offlineReason = 'Offline demo: registry installs and updates are read-only until the daemon connection is live.';
  const offlineActionClass = !live ? 'border-line bg-sunken text-ink-2 shadow-none hover:bg-sunken' : null;
  const guardRegistryAction = (action: () => void) => () => {
    if (!live) {
      notify(offlineReason, 'info');
      return;
    }
    action();
  };

  const refreshCatalog = useCallback(async () => {
    setLoading(true);
    try {
      const ok = await loadAcpRegistry();
      setLoadError(ok || !live ? null : 'The registry catalog could not be loaded. Check the daemon connection, then reload.');
      return ok;
    } finally {
      setLoading(false);
    }
  }, [live, loadAcpRegistry]);

  useEffect(() => {
    if (!live || catalog) return;
    void refreshCatalog();
  }, [live, catalog, refreshCatalog]);

  const agents = useMemo(() => (catalog?.agents ?? []).map((agent) => normalizeAgent(agent, catalog as AcpRegistryCatalogDto)).sort((a, b) => a.name.localeCompare(b.name)), [catalog]);
  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return agents.filter((agent) => {
      const matchesFilter = filter === 'all'
        || (filter === 'installed' && agent.installed)
        || (filter === 'updates' && agent.updateAvailable)
        || (filter !== 'installed' && filter !== 'updates' && agent.kinds.includes(filter));
      return matchesFilter && (!needle || agent.searchText.includes(needle));
    });
  }, [agents, filter, query]);

  const afterMutation = async (message: string, tone: 'success' | 'info' | 'error' = 'success') => {
    await refreshCatalog();
    await refreshWorkspace();
    notify(message, tone);
  };

  const runSync = async () => {
    setSyncing(true);
    setActionError(null);
    try {
      await syncAcpRegistry();
    } finally {
      setSyncing(false);
    }
  };

  const runAutoUpdate = async () => {
    setAutoUpdating(true);
    setActionError(null);
    try {
      const result = await api.autoUpdateAcpRegistry();
      if (isOfflineQueueReceipt(result)) {
        notify('Offline — ACP auto-update will replay after reconnect.', 'success');
        return;
      }
      setAutoReport(result);
      await afterMutation(`ACP auto-update checked ${result.checked}: ${result.updated} updated, ${result.failed} failed.`, result.failed ? 'error' : 'success');
    } catch (error) {
      const message = errorText(error, 'Unable to auto-update installed ACP agents.');
      setActionError(message);
      notify(message, 'error');
    } finally {
      setAutoUpdating(false);
    }
  };

  const runInstall = async (agent: RegistryAgentView, allowUnverified = false) => {
    setActionBusy(`install:${agent.id}`);
    setActionError(null);
    try {
      const response = await api.installAcpAgent(agent.id, allowUnverified ? { allow_unverified_hashless: true } : {});
      setHashless(null);
      const verification = response.checksum_verified === true ? 'SHA-256 verified' : response.observed_sha256 ? 'observed executable digest pinned' : 'no upstream SHA-256';
      await afterMutation(`${agent.name} installed with ${verification}.`, response.checksum_verified === true ? 'success' : 'info');
    } catch (error) {
      const message = errorText(error, `Unable to install ${agent.name}`);
      if (!allowUnverified && isHashlessVerificationError(error)) setHashless({ agent, message });
      else {
        setActionError(`${agent.name}: ${message}`);
        notify(`Unable to install ${agent.name}.`, 'error');
      }
    } finally {
      setActionBusy(null);
    }
  };

  const runRollback = async (agent: RegistryAgentView) => {
    setActionBusy(`rollback:${agent.id}`);
    setActionError(null);
    try {
      const response = await api.rollbackAcpAgent(agent.id);
      await afterMutation(`${agent.name} rolled back to ${response.active_version ?? 'its previous version'}.`);
    } catch (error) {
      const message = errorText(error, `Unable to roll back ${agent.name}`);
      setActionError(`${agent.name}: ${message}`);
      notify(message, 'error');
    } finally {
      setActionBusy(null);
    }
  };

  const runConfig = async (agent: RegistryAgentView, body: unknown, success: string) => {
    setActionBusy(`config:${agent.id}`);
    setActionError(null);
    try {
      await api.updateAcpAgentConfig(agent.id, body);
      await afterMutation(success);
    } catch (error) {
      const message = errorText(error, `Unable to configure ${agent.name}`);
      setActionError(`${agent.name}: ${message}`);
      notify(message, 'error');
    } finally {
      setActionBusy(null);
    }
  };

  const runUninstall = async (agent: RegistryAgentView) => {
    if (confirmUninstall !== agent.id) {
      setConfirmUninstall(agent.id);
      return;
    }
    setConfirmUninstall(null);
    setActionBusy(`uninstall:${agent.id}`);
    setActionError(null);
    try {
      await api.uninstallAcpAgent(agent.id);
      await afterMutation(`${agent.name} uninstalled. Its catalog entry remains available for reinstall.`);
    } catch (error) {
      const message = errorText(error, `Unable to uninstall ${agent.name}`);
      setActionError(`${agent.name}: ${message}`);
      notify(message, 'error');
    } finally {
      setActionBusy(null);
    }
  };

  useEffect(() => {
    if (!confirmUninstall) return;
    const timer = window.setTimeout(() => setConfirmUninstall(null), 6000);
    return () => window.clearTimeout(timer);
  }, [confirmUninstall]);

  const updatedAt = catalog?.last_synced_at ?? catalog?.fetched_at ?? null;
  const installedCount = agents.filter((agent) => agent.installed).length;
  const updateCount = agents.filter((agent) => agent.updateAvailable).length;

  return (
    <div className="grid gap-3">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <div className="text-[13px] font-semibold text-ink">Official Zed ACP registry</div>
          <div className="hint mt-0.5">Catalog {catalog ? `v${catalog.version}` : 'not loaded'} · checksums fail closed · user overrides stay visible.</div>
        </div>
        <div className="flex flex-wrap gap-1.5">
          <button type="button" onClick={guardRegistryAction(() => void runSync())} disabled={live && (syncing || autoUpdating || actionBusy !== null)} aria-disabled={!live || syncing || autoUpdating || actionBusy !== null} className={cx('outline-button h-8 px-2.5 text-xs', offlineActionClass)}>
            <RefreshCw className={cx('size-3.5', syncing && 'animate-spin')} /> {syncing ? 'Syncing…' : 'Sync catalog'}
          </button>
          <button type="button" onClick={guardRegistryAction(() => void runAutoUpdate())} disabled={live && (syncing || autoUpdating || actionBusy !== null)} aria-disabled={!live || syncing || autoUpdating || actionBusy !== null} className={cx('cute-button h-8 px-2.5 text-xs', offlineActionClass)}>
            <Download className={cx('size-3.5', autoUpdating && 'animate-bounce')} /> {autoUpdating ? 'Updating…' : 'Auto-update'}
          </button>
        </div>
      </div>

      <div className="grid gap-2 sm:grid-cols-2 xl:grid-cols-4">
        <SmallFact label="catalog agents" value={catalog ? agents.length : '—'} tone="accent" />
        <SmallFact label="installed agents" value={catalog ? installedCount : '—'} tone={installedCount ? 'good' : undefined} />
        <SmallFact label="updates" value={catalog ? updateCount : '—'} tone={updateCount ? 'warn' : 'good'} />
        <SmallFact label="last sync" value={updatedAt ? timeAgo(updatedAt) : catalog ? 'never' : 'not loaded'} />
      </div>

      {!live && <div className="inset border-dashed p-3 text-[13px] text-ink-2">Offline demo: the catalog, installs, pins, and updates are read-only. Start the daemon and reload to manage real agents.</div>}
      {loadError && <div role="alert" className="rounded-xl bg-bad-soft px-3 py-2 text-[13px] text-bad">{loadError}</div>}
      {actionError && <div role="alert" className="rounded-xl bg-bad-soft px-3 py-2 text-[13px] break-words text-bad">{actionError}</div>}
      {autoReport && (
        <div className="inset p-2.5 text-xs text-ink-2" role="status" aria-label="ACP auto-update summary">
          <div><span className="font-semibold text-ink">Auto-update report:</span> checked {autoReport.checked} · updated {autoReport.updated} · skipped {autoReport.skipped} · failed {autoReport.failed}</div>
          <dl className="mt-2 grid gap-1.5">
            <div className="flex gap-2"><dt className="w-28 shrink-0 font-mono text-[11px] text-ink-2">updated_agents</dt><dd className="min-w-0 flex-1 break-words text-ink [overflow-wrap:anywhere]">{autoReport.updated_agents?.length ? autoReport.updated_agents.join(', ') : 'none'}</dd></div>
            <div className="flex gap-2"><dt className="w-28 shrink-0 font-mono text-[11px] text-ink-2">failed_agents</dt><dd className="min-w-0 flex-1 break-words text-ink [overflow-wrap:anywhere]">{autoReport.failed_agents?.length ? autoReport.failed_agents.map((failure) => `${failure.agent_id}: ${failure.error}`).join('; ') : 'none'}</dd></div>
          </dl>
        </div>
      )}

      {hashless && (
        <div className="rounded-xl border border-line bg-warn-soft p-3" role="alert">
          <h4 className="flex items-center gap-2 text-[13px] font-semibold text-warn"><ShieldCheck className="size-4" /> Explicit hashless install choice</h4>
          <p className="mt-1 text-xs leading-relaxed text-ink-2">{hashless.agent.name} does not declare an upstream SHA-256 digest. Nothing was installed; continue only if you trust this archive.</p>
          <pre className="mt-2 max-h-24 overflow-auto whitespace-pre-wrap rounded-lg bg-surface p-2 font-mono text-[11px] text-ink-3">{hashless.message}</pre>
          <div className="mt-2 flex flex-wrap gap-2">
            <button type="button" onClick={() => void runInstall(hashless.agent, true)} disabled={actionBusy !== null} className="outline-button h-8 px-3 text-xs" data-tone="warn">Install once without SHA-256</button>
            <button type="button" onClick={() => setHashless(null)} className="ghost-button h-8 px-2.5 text-xs">Cancel</button>
          </div>
        </div>
      )}

      <div className="grid gap-2 lg:grid-cols-[minmax(180px,1fr)_auto] lg:items-end">
        <label className="field-label">Search registry
          <div className="relative">
            <Search className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-ink-3" />
            <input value={query} onChange={(event) => setQuery(event.target.value)} placeholder="agent name, id, description…" spellCheck={false} className="field h-9 pl-8 pointer-coarse:h-11" />
          </div>
        </label>
        <div className="min-w-0">
          <div className="eyebrow mb-1">Filter</div>
          <div className="max-w-full pb-0.5">
            <div className="segmented max-w-full flex-wrap" role="group" aria-label="ACP registry filter">
              {FILTERS.map((item) => <button key={item.key} type="button" className="pointer-coarse:min-h-11 text-ink-2" aria-pressed={filter === item.key} onClick={() => setFilter(item.key)}>{item.label}</button>)}
            </div>
          </div>
        </div>
      </div>

      <div className="flex items-center justify-between gap-2 text-[11.5px] text-ink-3">
        <span aria-live="polite">{visible.length} of {agents.length} shown</span>
        <button type="button" onClick={guardRegistryAction(() => void refreshCatalog())} disabled={live && loading} aria-disabled={!live || loading} className={cx('ghost-button h-7 px-2 text-xs', offlineActionClass)}>
          <RefreshCw className={cx('size-3', loading && 'animate-spin')} /> Reload
        </button>
      </div>

      {loading && !catalog && <div className="inset p-4 text-center text-sm text-ink-2" role="status">Loading the official registry…</div>}
      {!loading && live && !catalog && !loadError && <div className="inset p-4 text-center text-sm text-ink-2">The registry catalog has not loaded yet. Use reload to try again.</div>}
      {!loading && catalog && visible.length === 0 && <div className="inset p-4 text-center text-sm text-ink-2">No registry agents match this search and filter.</div>}

      <ul className="grid gap-2">
        {visible.map((agent) => {
          const installBusy = actionBusy === `install:${agent.id}`;
          const rollbackBusy = actionBusy === `rollback:${agent.id}`;
          const configBusy = actionBusy === `config:${agent.id}`;
          const uninstallBusy = actionBusy === `uninstall:${agent.id}`;
          const installLabel = !agent.installed ? 'Install' : agent.updateAvailable ? 'Update' : 'Reinstall';
          return (
            <li key={agent.id} data-acp-agent={agent.id} className="card min-w-0 p-3 shadow-none">
              <div className="flex flex-wrap items-start justify-between gap-3">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="min-w-0 break-words text-[13px] font-semibold text-ink [overflow-wrap:anywhere]">{agent.name}</span>
                    <span className="chip font-mono text-[10.5px]!">v{agent.version}</span>
                    {agent.kinds.map((kind) => <span key={kind} className="chip font-mono text-[10.5px]!" data-tone={kind === 'unavailable' ? 'warn' : 'iris'}>{kind}</span>)}
                    {agent.checksumVerified && <span className="chip" data-tone="good"><CheckCircle2 className="size-3" /> verified</span>}
                  </div>
                  <p className="mt-1 text-xs leading-relaxed break-words text-ink-2 [overflow-wrap:anywhere]">{agent.description}</p>
                  <div className="mt-1.5 flex flex-wrap gap-x-2 gap-y-0.5 text-[11.5px] text-ink-2">
                    <span className="font-mono break-all">{agent.providerId}</span>
                    <span>{agent.kinds[0]}</span>
                    {agent.previousVersion && <span>previous v{agent.previousVersion}</span>}
                    {agent.checksumVerified && <span className="text-good">checksum verified</span>}
                  </div>
                  <div className="mt-2 flex flex-wrap gap-1.5">
                    <span className="chip" data-tone={agent.installed ? 'good' : undefined}>{agent.installed ? `installed v${agent.installedVersion ?? 'unknown'}` : 'not installed'}</span>
                    {agent.updateAvailable && <span className="chip" data-tone="accent">update available</span>}
                    {agent.disabled && <span className="chip" data-tone="warn">disabled</span>}
                    {agent.pinnedVersion && <span className="chip" data-tone="iris">pinned v{agent.pinnedVersion}</span>}
                    {agent.overridden && !agent.disabled && !agent.pinnedVersion && <span className="chip" data-tone="iris">override</span>}
                  </div>
                </div>
                <div className="flex shrink-0 flex-wrap content-start justify-end gap-1.5 max-sm:w-full">
                  <button type="button" aria-label={`${installLabel} ${agent.name}`} onClick={guardRegistryAction(() => void runInstall(agent))} disabled={live && (actionBusy !== null || syncing || autoUpdating)} aria-disabled={!live || actionBusy !== null || syncing || autoUpdating} className={cx(agent.updateAvailable ? 'cute-button' : 'outline-button', 'h-8 px-2.5 text-xs', offlineActionClass)}>
                    <Download className={cx('size-3.5', installBusy && 'animate-bounce')} /> {installBusy ? 'Working…' : installLabel}
                  </button>
                  {agent.installed && agent.previousVersion && (
                    <button type="button" aria-label={`Rollback ${agent.name}`} onClick={guardRegistryAction(() => void runRollback(agent))} disabled={live && actionBusy !== null} aria-disabled={!live || actionBusy !== null} className={cx('outline-button h-8 px-2.5 text-xs', offlineActionClass)}>
                      <RotateCcw className={cx('size-3.5', rollbackBusy && 'animate-spin')} /> {rollbackBusy ? 'Rolling…' : 'Rollback'}
                    </button>
                  )}
                  <button type="button" onClick={guardRegistryAction(() => void runConfig(agent, { disabled: !agent.disabled }, `${agent.name} ${agent.disabled ? 'enabled' : 'disabled'}.`))} disabled={live && actionBusy !== null} aria-disabled={!live || actionBusy !== null} className={cx('outline-button h-8 px-2.5 text-xs', offlineActionClass)}>
                    <Ban className="size-3.5" /> {configBusy ? 'Saving…' : agent.disabled ? 'Enable' : 'Disable'}
                  </button>
                  <button type="button" onClick={guardRegistryAction(() => void runConfig(agent, { pinned_version: agent.version }, `${agent.name} pinned to v${agent.version}.`))} disabled={live && (actionBusy !== null || agent.pinnedVersion === agent.version)} aria-disabled={!live || actionBusy !== null || agent.pinnedVersion === agent.version} className={cx('outline-button h-8 px-2.5 text-xs', offlineActionClass)}>
                    <Pin className="size-3.5" /> Pin v{agent.version}
                  </button>
                  {agent.overridden && (
                    <button type="button" onClick={guardRegistryAction(() => void runConfig(agent, { disabled: false, pinned_version: null, version: null, command: null, args: null, env: null, distribution: null }, `${agent.name} override reset.`))} disabled={live && actionBusy !== null} aria-disabled={!live || actionBusy !== null} className={cx('outline-button h-8 px-2.5 text-xs', offlineActionClass)}>
                      <Undo2 className="size-3.5" /> Reset override
                    </button>
                  )}
                  {agent.installed && (
                    <button type="button" onClick={guardRegistryAction(() => void runUninstall(agent))} disabled={live && actionBusy !== null} aria-disabled={!live || actionBusy !== null} className={cx('outline-button h-8 px-2.5 text-xs', offlineActionClass, confirmUninstall === agent.id && 'border-warn text-warn')}>
                      <Trash2 className="size-3.5" /> {uninstallBusy ? 'Removing…' : confirmUninstall === agent.id ? 'Confirm uninstall' : 'Uninstall'}
                    </button>
                  )}
                </div>
              </div>
            </li>
          );
        })}
      </ul>

      <p className="hint flex items-start gap-1.5">
        <PackageSearch className="mt-0.5 size-3.5 shrink-0 text-accent" />
        Installs, pins, overrides, rollback, and uninstalls are daemon-mediated. The browser never downloads or executes agent binaries itself.
      </p>
    </div>
  );
}
