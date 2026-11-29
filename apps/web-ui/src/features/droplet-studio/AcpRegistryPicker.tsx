import { useCallback, useEffect, useMemo, useState } from 'react';
import { ChevronDown, Download, PackageSearch, RefreshCw, RotateCcw, ShieldCheck } from 'lucide-react';
import { api, isOfflineQueueReceipt } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type {
  AcpAgentOverrideDto,
  AcpRegistryAgentDto,
  AcpRegistryCatalogDto,
  AcpSyncReportDto,
  InstalledAcpAgentDto,
} from '../../types/protocol';

type RegistryFilter = 'all' | 'installed' | 'binary' | 'npx' | 'uvx';

type RegistryAgentRecord = AcpRegistryAgentDto & {
  provider_id?: string;
  distribution_kind?: string;
  installed?: boolean;
  installed_version?: string | null;
  previous_version?: string | null;
  checksum_verified?: boolean;
  update_available?: boolean;
  disabled?: boolean;
  pinned_version?: string | null;
};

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
  overrideLabel: string | null;
  hashlessBinary: boolean;
  searchText: string;
}

interface HashlessPrompt {
  agent: RegistryAgentView;
  message: string;
}

const FILTERS: Array<{ key: RegistryFilter; label: string }> = [
  { key: 'all', label: 'All' },
  { key: 'installed', label: 'Installed' },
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
  const message = errorText(error, '');
  return /does not declare sha256|hashless|allow_unverified_hashless/i.test(message);
}

function installedRecords(catalog: AcpRegistryCatalogDto): InstalledAcpAgentDto[] {
  const installed = catalog.installed;
  if (Array.isArray(installed)) return installed;
  if (installed && typeof installed === 'object') return Object.values(installed);
  return [];
}

function rawDistributionKinds(agent: AcpRegistryAgentDto): string[] {
  const kinds: string[] = [];
  if (agent.distribution?.binary && Object.keys(agent.distribution.binary).length > 0) kinds.push('binary');
  if (agent.distribution?.npx) kinds.push('npx');
  if (agent.distribution?.uvx) kinds.push('uvx');
  return kinds;
}

function normalizeAgent(agent: AcpRegistryAgentDto, catalog: AcpRegistryCatalogDto): RegistryAgentView {
  const record = agent as RegistryAgentRecord;
  const id = agent.id;
  const installedRecord = installedRecords(catalog).find((item) => item.agent_id === id);
  const active = installedRecord?.active;
  const overrideEntry: AcpAgentOverrideDto | undefined = catalog.overrides?.[id];
  const explicitKind = textOrNull(record.distribution_kind)?.toLowerCase() ?? null;
  const kinds = explicitKind ? [explicitKind] : rawDistributionKinds(agent);
  if (overrideEntry?.command && !kinds.includes('override')) kinds.unshift('override');
  if (kinds.length === 0) kinds.push('unavailable');

  const installedVersion = textOrNull(record.installed_version) ?? textOrNull(active?.version);
  const version = textOrNull(agent.version) ?? installedVersion ?? 'unknown';
  const installed = typeof record.installed === 'boolean' ? record.installed : Boolean(installedRecord);
  const previousVersion = textOrNull(record.previous_version) ?? textOrNull(installedRecord?.previous?.version);
  const pinnedVersion = textOrNull(record.pinned_version) ?? textOrNull(overrideEntry?.pinned_version) ?? textOrNull(overrideEntry?.version);
  const disabled = record.disabled === true || overrideEntry?.disabled === true;
  const overridden = Boolean(overrideEntry) || Boolean(catalog.overridden_agents?.includes(id)) || disabled || Boolean(pinnedVersion);
  const updateAvailable = typeof record.update_available === 'boolean'
    ? record.update_available
    : Boolean(installed && installedVersion && version !== 'unknown' && installedVersion !== version);
  const checksumVerified = typeof record.checksum_verified === 'boolean' ? record.checksum_verified : active?.checksum_verified === true;
  const binaryTargets = agent.distribution?.binary ? Object.values(agent.distribution.binary) : [];
  const hashlessBinary = binaryTargets.some((target) => !target?.sha256);
  const description = textOrNull(agent.description) ?? 'No upstream description published yet.';
  const name = textOrNull(agent.name) ?? id;
  const overrideLabel = disabled ? 'override: disabled' : pinnedVersion ? `override: pinned v${pinnedVersion}` : overridden ? 'override present' : null;

  return {
    id,
    providerId: textOrNull(record.provider_id) ?? `acp:${id}`,
    name,
    version,
    description,
    kinds,
    installed,
    installedVersion,
    previousVersion,
    checksumVerified,
    updateAvailable,
    disabled,
    pinnedVersion,
    overridden,
    overrideLabel,
    hashlessBinary,
    searchText: `${id} ${name} ${description} ${kinds.join(' ')}`.toLowerCase(),
  };
}

function registryUpdatedAt(catalog: AcpRegistryCatalogDto): string | null {
  return textOrNull(catalog.last_synced_at) ?? textOrNull(catalog.fetched_at) ?? textOrNull(catalog.updated_at);
}

export function AcpRegistryPicker({ currentProvider, onUseAgent }: { currentProvider: string; onUseAgent: (providerId: string) => void }) {
  const { state, loadAcpRegistry, syncAcpRegistry, refreshWorkspace, notify } = useWorkspace();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<RegistryFilter>('all');
  const [loading, setLoading] = useState(false);
  const [loadFailed, setLoadFailed] = useState(false);
  const [initialLoadAttempted, setInitialLoadAttempted] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [autoUpdating, setAutoUpdating] = useState(false);
  const [actionBusy, setActionBusy] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [hashlessPrompt, setHashlessPrompt] = useState<HashlessPrompt | null>(null);
  const [autoReport, setAutoReport] = useState<AcpSyncReportDto | null>(null);

  const live = state.connectionMode === 'live';
  const catalog = state.acpRegistry;

  const refreshCatalog = useCallback(async () => {
    setLoading(true);
    setLoadFailed(false);
    try {
      const ok = await loadAcpRegistry();
      setLoadFailed(!ok);
      return ok;
    } finally {
      setLoading(false);
    }
  }, [loadAcpRegistry]);

  useEffect(() => {
    if (!open || !live || initialLoadAttempted) return;
    setInitialLoadAttempted(true);
    void refreshCatalog();
  }, [open, live, initialLoadAttempted, refreshCatalog]);

  const agents = useMemo(() => {
    return (catalog?.agents ?? [])
      .map((agent) => normalizeAgent(agent, catalog as AcpRegistryCatalogDto))
      .sort((a, b) => a.name.localeCompare(b.name));
  }, [catalog]);

  const visibleAgents = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return agents.filter((agent) => {
      const filterMatches = filter === 'all' || (filter === 'installed' ? agent.installed : agent.kinds.includes(filter));
      return filterMatches && (!needle || agent.searchText.includes(needle));
    });
  }, [agents, filter, query]);

  const runSync = async () => {
    setSyncing(true);
    setActionError(null);
    try {
      if (await syncAcpRegistry()) await refreshWorkspace();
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
      await refreshWorkspace();
      await loadAcpRegistry();
      notify(`ACP auto-update checked ${result.checked} installed agents (${result.updated} updated, ${result.failed} failed).`, result.failed > 0 ? 'error' : 'success');
    } catch (error) {
      const message = errorText(error, 'Unable to auto-update the ACP registry');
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
      setHashlessPrompt(null);
      await refreshWorkspace();
      await loadAcpRegistry();
      const verification = response.checksum_verified === true
        ? 'SHA-256 verified'
        : response.observed_sha256
          ? 'observed executable digest pinned'
          : 'no upstream SHA-256';
      notify(`${agent.name} installed with ${verification}.`, response.checksum_verified === true ? 'success' : 'info');
    } catch (error) {
      const message = errorText(error, `Unable to install ${agent.name}`);
      if (!allowUnverified && isHashlessVerificationError(error)) {
        setHashlessPrompt({ agent, message });
      } else {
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
      await refreshWorkspace();
      await loadAcpRegistry();
      notify(`${agent.name} rolled back to ${response.active_version ?? 'its previous version'}.`, 'success');
    } catch (error) {
      const message = errorText(error, `Unable to roll back ${agent.name}`);
      setActionError(`${agent.name}: ${message}`);
      notify(`Unable to roll back ${agent.name}.`, 'error');
    } finally {
      setActionBusy(null);
    }
  };

  const updatedAt = catalog ? registryUpdatedAt(catalog) : null;
  const autoUpdateMode = catalog ? textOrNull(catalog.auto_update_mode) : null;

  return (
    <div className="mt-3 overflow-hidden rounded-xl border border-line bg-surface">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
        className="flex min-h-11 w-full items-center justify-between gap-3 px-3 py-2 text-left transition-colors hover:bg-hover"
      >
        <span className="flex min-w-0 items-center gap-2">
          <PackageSearch className="size-4 shrink-0 text-accent" aria-hidden />
          <span className="min-w-0">
            <span className="block truncate text-[13px] font-semibold text-ink">Browse Official Zed ACP Registry (46+ Agents)</span>
            <span className="block truncate text-[11px] text-ink-3">verified installs, upgrades, rollback, and one-click provider selection</span>
          </span>
        </span>
        <ChevronDown className={cx('size-4 shrink-0 text-ink-3 transition-transform', open && 'rotate-180')} aria-hidden />
      </button>

      {open && (
        <div className="border-t border-line p-3">
          {!live ? (
            <div className="inset p-3.5 text-sm text-ink-2" role="status">
              {state.connectionMode === 'demo'
                ? 'Demo mode: the official registry is not downloaded here, and sync, install, auto-update, or rollback controls are inactive. Connect to the live daemon to browse the real 46+ agent catalog.'
                : 'The official registry is available once this browser is connected to the live daemon.'}
            </div>
          ) : (
            <>
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="min-w-0">
                  <div className="text-xs font-medium text-ink-2">
                    Catalog {catalog ? `v${catalog.version}` : 'not loaded'} · {agents.length} agent{agents.length === 1 ? '' : 's'}
                    {updatedAt ? ` · synced ${timeAgo(updatedAt)}` : ''}
                  </div>
                  <div className="hint mt-0.5">
                    {catalog?.used_cache_fallback ? 'Showing the cache fallback because upstream was unavailable.' : 'SHA-256 verification is fail-closed; hashless binaries always ask first.'}
                    {autoUpdateMode ? ` Auto-update mode: ${autoUpdateMode}.` : ''}
                  </div>
                </div>
                <div className="flex flex-wrap gap-1.5">
                  <button type="button" onClick={() => void runSync()} disabled={syncing || autoUpdating || actionBusy !== null} className="outline-button h-8 px-2.5 text-xs" aria-busy={syncing}>
                    <RefreshCw className={cx('size-3.5', syncing && 'animate-spin')} aria-hidden />
                    {syncing ? 'Syncing…' : 'Sync Upstream Registry'}
                  </button>
                  <button type="button" onClick={() => void runAutoUpdate()} disabled={syncing || autoUpdating || actionBusy !== null} className="outline-button h-8 px-2.5 text-xs" aria-busy={autoUpdating}>
                    <Download className={cx('size-3.5', autoUpdating && 'animate-bounce')} aria-hidden />
                    {autoUpdating ? 'Updating…' : 'Auto-Update Installed'}
                  </button>
                </div>
              </div>

              {autoReport && (
                <div className="inset mt-3 p-2.5 text-xs text-ink-2" role="status">
                  <span className="font-semibold text-ink">Auto-update report:</span> checked {autoReport.checked} · updated {autoReport.updated} · skipped {autoReport.skipped} · failed {autoReport.failed}
                  {autoReport.failed_agents.length > 0 && (
                    <ul className="mt-1 list-inside list-disc text-bad">
                      {autoReport.failed_agents.map((failure) => <li key={failure.agent_id}>{failure.agent_id}: {failure.error}</li>)}
                    </ul>
                  )}
                </div>
              )}

              {actionError && <div role="alert" className="mt-3 rounded-lg bg-bad-soft px-3 py-2 text-xs text-bad">{actionError}</div>}

              {hashlessPrompt && (
                <div className="mt-3 rounded-xl border border-line bg-warn-soft p-3" role="alertdialog" aria-labelledby="acp-hashless-title" aria-describedby="acp-hashless-body">
                  <h4 id="acp-hashless-title" className="flex items-center gap-2 text-[13px] font-semibold text-warn">
                    <ShieldCheck className="size-4" aria-hidden /> Explicit hashless install choice
                  </h4>
                  <p id="acp-hashless-body" className="mt-1.5 text-xs leading-relaxed text-ink-2">
                    {hashlessPrompt.agent.name} could not be installed because its upstream binary archive does not declare a SHA-256 digest. OpenSUI failed closed and nothing was installed. Continue only if you explicitly trust this upstream archive; the observed executable digest will still be pinned for later integrity checks.
                  </p>
                  <pre className="mt-2 max-h-24 overflow-auto whitespace-pre-wrap rounded-lg bg-surface p-2 font-mono text-[11px] text-ink-3">{hashlessPrompt.message}</pre>
                  <div className="mt-2.5 flex flex-wrap gap-2">
                    <button
                      type="button"
                      onClick={() => void runInstall(hashlessPrompt.agent, true)}
                      disabled={actionBusy !== null}
                      className="outline-button h-8 px-3 text-xs"
                      data-tone="warn"
                    >
                      Install once without upstream SHA-256
                    </button>
                    <button type="button" onClick={() => setHashlessPrompt(null)} className="ghost-button h-8 px-2.5 text-xs">
                      Cancel
                    </button>
                  </div>
                </div>
              )}

              <div className="mt-3 grid gap-2 lg:grid-cols-[minmax(180px,1fr)_auto] lg:items-end">
                <label className="field-label">Search ACP agents
                  <input value={query} onChange={(event) => setQuery(event.target.value)} placeholder="name, id, description, binary, npx, uvx…" spellCheck={false} className="field h-9" />
                </label>
                <div>
                  <div className="eyebrow mb-1">Distribution</div>
                  <div className="segmented" role="group" aria-label="ACP registry filter">
                    {FILTERS.map((item) => (
                      <button key={item.key} type="button" aria-pressed={filter === item.key} onClick={() => setFilter(item.key)}>
                        {item.label}
                      </button>
                    ))}
                  </div>
                </div>
              </div>

              <div className="mt-2 flex items-center justify-between gap-2 text-[11.5px] text-ink-3">
                <span aria-live="polite">{visibleAgents.length} of {agents.length} shown</span>
                <button type="button" onClick={() => void refreshCatalog()} disabled={loading} className="ghost-button h-7 px-2 text-xs">
                  <RefreshCw className={cx('size-3', loading && 'animate-spin')} aria-hidden /> Reload catalog
                </button>
              </div>

              {loading && !catalog && <div className="inset mt-3 p-4 text-center text-sm text-ink-3">Loading the official registry…</div>}
              {loadFailed && !loading && (
                <div role="alert" className="mt-3 rounded-lg bg-bad-soft px-3 py-2 text-xs text-bad">
                  The registry could not be loaded. <button type="button" onClick={() => void refreshCatalog()} className="font-semibold underline">Retry</button>
                </div>
              )}

              {!loading && visibleAgents.length === 0 && catalog && (
                <div className="inset mt-3 p-4 text-center text-sm text-ink-3">No registry agents match this search and filter.</div>
              )}

              {visibleAgents.length > 0 && (
                <ul className="mt-3 grid gap-2">
                  {visibleAgents.map((agent) => {
                    const installBusy = actionBusy === `install:${agent.id}`;
                    const rollbackBusy = actionBusy === `rollback:${agent.id}`;
                    const selected = currentProvider === agent.providerId;
                    const installLabel = !agent.installed ? 'Install' : agent.updateAvailable ? 'Upgrade' : 'Reinstall';
                    const installBusyLabel = installLabel === 'Upgrade' ? 'Upgrading…' : installLabel === 'Reinstall' ? 'Reinstalling…' : 'Installing…';
                    return (
                      <li key={agent.id} data-acp-agent={agent.id} className="card p-3 shadow-none">
                        <div className="flex flex-wrap items-start justify-between gap-3">
                          <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <span className="text-[13px] font-semibold text-ink">{agent.name}</span>
                              <span className="chip font-mono text-[10.5px]!">v{agent.version}</span>
                              {agent.kinds.map((kind) => <span key={kind} className="chip font-mono text-[10.5px]!" data-tone={kind === 'unavailable' ? 'warn' : 'iris'}>{kind}</span>)}
                            </div>
                            <p className="mt-1 text-xs leading-relaxed text-ink-2">{agent.description}</p>
                            <div className="mt-2 flex flex-wrap gap-1.5">
                              <span className="chip" data-tone={agent.installed ? 'good' : undefined}>
                                {agent.installed ? `installed v${agent.installedVersion ?? 'unknown'}` : 'not installed'}
                              </span>
                              <span className="chip" data-tone={agent.checksumVerified ? 'good' : 'warn'} title={agent.checksumVerified ? 'The installed binary matched its upstream SHA-256 digest.' : 'No verified binary checksum is active. NPX and UVX entries are launcher packages and remain honestly unverified.'}>
                                {agent.checksumVerified ? 'SHA-256 verified' : 'unverified / npx-uvx'}
                              </span>
                              {agent.updateAvailable && <span className="chip" data-tone="accent">update available</span>}
                              {agent.overrideLabel && <span className="chip" data-tone="iris">{agent.overrideLabel}</span>}
                            </div>
                            {agent.hashlessBinary && !agent.checksumVerified && (
                              <div className="mt-2 text-[11px] font-medium text-warn">Upstream binary does not publish SHA-256; installation will require an explicit opt-in if the daemon rejects it.</div>
                            )}
                          </div>
                          <div className="flex shrink-0 flex-wrap content-start justify-end gap-1.5 max-sm:w-full">
                            <button
                              type="button"
                              aria-label={`${installLabel} ${agent.name}`}
                              onClick={() => void runInstall(agent)}
                              disabled={actionBusy !== null || syncing || autoUpdating}
                              className={cx(agent.installed && agent.updateAvailable ? 'cute-button' : 'outline-button', 'h-8 px-2.5 text-xs')}
                            >
                              <Download className={cx('size-3.5', installBusy && 'animate-bounce')} aria-hidden />
                              {installBusy ? installBusyLabel : installLabel}
                            </button>
                            {agent.installed && agent.previousVersion && (
                              <button
                                type="button"
                                aria-label={`Rollback ${agent.name}`}
                                onClick={() => void runRollback(agent)}
                                disabled={actionBusy !== null || syncing || autoUpdating}
                                className="outline-button h-8 px-2.5 text-xs"
                                title={`Rollback target v${agent.previousVersion}`}
                              >
                                <RotateCcw className={cx('size-3.5', rollbackBusy && 'animate-spin')} aria-hidden />
                                {rollbackBusy ? 'Rolling back…' : 'Rollback'}
                              </button>
                            )}
                            <button
                              type="button"
                              onClick={() => onUseAgent(agent.providerId)}
                              disabled={!agent.installed || agent.disabled || selected}
                              aria-pressed={selected}
                              className="outline-button h-8 px-2.5 text-xs"
                              title={agent.installed ? `Use ${agent.providerId} as this droplet's provider` : 'Install this agent before using it'}
                            >
                              {selected ? 'Selected' : 'Use this agent'}
                            </button>
                          </div>
                        </div>
                      </li>
                    );
                  })}
                </ul>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}
