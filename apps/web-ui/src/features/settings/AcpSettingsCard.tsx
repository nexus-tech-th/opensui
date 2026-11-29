import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { CheckCircle2, DownloadCloud, Package, RefreshCw, ShieldCheck, XCircle } from 'lucide-react';
import { api, isOfflineQueueReceipt } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { AcpRegistryCatalogDto, AcpRegistrySyncResultDto, AcpSyncReportDto } from '../../types/protocol';

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

export interface InstalledAcpSummary {
  id: string;
  provider_id: string;
  name: string;
  version: string;
  catalog_version: string;
  previous_version: string | null;
  distribution_kind: string;
  checksum_verified: boolean;
  update_available: boolean;
  pinned_version: string | null;
  disabled: boolean;
}

export function installedAcpAgents(catalog: AcpRegistryCatalogDto | null | undefined): InstalledAcpSummary[] {
  const agents = catalog?.agents ?? [];
  return agents
    .filter((agent) => agent.installed === true)
    .map((agent) => {
      const kind = (agent.distribution_kind || 'unknown').toLowerCase();
      return {
        id: agent.id,
        provider_id: agent.provider_id || `acp:${agent.id}`,
        name: agent.name || agent.id,
        version: agent.installed_version || agent.version || 'unknown',
        catalog_version: agent.version || 'unknown',
        previous_version: agent.previous_version ?? null,
        distribution_kind: kind,
        checksum_verified: agent.checksum_verified === true && kind === 'binary',
        update_available: agent.update_available === true,
        pinned_version: agent.pinned_version ?? null,
        disabled: agent.disabled === true,
      };
    });
}

function SummaryFact({ label, value, tone }: { label: string; value: string | number; tone?: 'good' | 'warn' | 'bad' | 'accent' }) {
  return (
    <div className="inset px-2.5 py-2">
      <div className="eyebrow">{label}</div>
      <div className={cx('mt-0.5 font-mono text-[15px] font-semibold tabular-nums', tone === 'good' && 'text-good', tone === 'warn' && 'text-warn', tone === 'bad' && 'text-bad', tone === 'accent' && 'text-accent', !tone && 'text-ink')}>{value}</div>
    </div>
  );
}

export function AcpSettingsCard() {
  const { state, notify } = useWorkspace();
  const live = state.connectionMode === 'live';
  const [catalog, setCatalog] = useState<AcpRegistryCatalogDto | null>(null);
  const [syncResult, setSyncResult] = useState<AcpRegistrySyncResultDto | null>(null);
  const [report, setReport] = useState<AcpSyncReportDto | null>(null);
  const [loading, setLoading] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [updating, setUpdating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const requestNumber = useRef(0);

  const loadRegistry = useCallback(async () => {
    if (!live) return false;
    const request = ++requestNumber.current;
    setLoading(true);
    setError(null);
    try {
      const result = await api.listAcpRegistry();
      if (request !== requestNumber.current) return false;
      setCatalog(result);
      return true;
    } catch (loadError) {
      if (request !== requestNumber.current) return false;
      setError(errorMessage(loadError, 'Unable to load the ACP registry.'));
      return false;
    } finally {
      if (request === requestNumber.current) setLoading(false);
    }
  }, [live]);

  useEffect(() => {
    if (!live) return;
    void loadRegistry();
  }, [live, loadRegistry]);

  const syncRegistry = async () => {
    setSyncing(true);
    setError(null);
    try {
      const result = await api.syncAcpRegistry();
      if (isOfflineQueueReceipt(result)) {
        notify('Offline — ACP registry sync will replay after reconnect.', 'success');
        return;
      }
      setSyncResult(result);
      notify(`ACP registry synced: ${result.agent_count} agents (${result.source}).`, 'success');
      await loadRegistry();
    } catch (syncError) {
      const message = errorMessage(syncError, 'Unable to sync the ACP registry.');
      setError(message);
      notify(message, 'error');
    } finally {
      setSyncing(false);
    }
  };

  const autoUpdate = async () => {
    setUpdating(true);
    setError(null);
    try {
      const result = await api.autoUpdateAcpRegistry();
      if (isOfflineQueueReceipt(result)) {
        notify('Offline — ACP auto-update will replay after reconnect.', 'success');
        return;
      }
      setReport(result);
      notify(`ACP auto-update checked ${result.checked}: ${result.updated} updated, ${result.failed} failed.`, result.failed ? 'error' : 'success');
      await loadRegistry();
    } catch (updateError) {
      const message = errorMessage(updateError, 'Unable to auto-update installed ACP agents.');
      setError(message);
      notify(message, 'error');
    } finally {
      setUpdating(false);
    }
  };

  const installed = useMemo(() => installedAcpAgents(catalog), [catalog]);
  const statusLabel = syncResult?.source
    ?? (catalog
      ? (catalog.auto_update_enabled === false
        ? 'auto-update paused'
        : `auto-update: ${catalog.auto_update_mode || 'auto'}`)
      : 'not loaded');
  const statusTone = syncResult?.source === 'cache_fallback'
    ? 'warn'
    : syncResult?.source === 'network' || (catalog && catalog.auto_update_enabled !== false)
      ? 'good'
      : 'accent';
  const lastSyncIso = syncResult?.updated_at ?? catalog?.last_synced_at ?? null;
  const agentCount = syncResult?.agent_count ?? (catalog?.agents ?? []).length;
  const updatedAgents = report?.updated_agents ?? [];
  const failedAgents = report?.failed_agents ?? [];

  return (
    <section className="card p-4 md:col-span-2">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 className="section-title flex items-center gap-2"><Package className="size-4 text-accent" /> ACP registry auto-update</h2>
          <div className="hint mt-0.5">Official catalog sync and managed updates for installed agent adapters.</div>
        </div>
        <span className="chip" data-tone={statusTone}>{statusLabel}</span>
      </div>

      <div className="mt-3 grid gap-2.5 sm:grid-cols-3">
        <SummaryFact label="catalog agents" value={agentCount} tone="accent" />
        <SummaryFact label="installed agents" value={installed.length} tone={installed.length ? 'good' : undefined} />
        <SummaryFact label="last sync" value={lastSyncIso ? timeAgo(lastSyncIso) : 'never synced'} />
      </div>

      <div className="mt-3 flex flex-wrap gap-2">
        <button type="button" onClick={() => void syncRegistry()} disabled={!live || syncing} className="outline-button">
          <RefreshCw className={cx('size-3.5', syncing && 'animate-spin')} /> {syncing ? 'Syncing…' : 'Sync Registry'}
        </button>
        <button type="button" onClick={() => void autoUpdate()} disabled={!live || updating} className="cute-button">
          <DownloadCloud className={cx('size-3.5', updating && 'animate-pulse')} /> {updating ? 'Checking…' : 'Check & Auto-Update Installed'}
        </button>
        <button type="button" onClick={() => void loadRegistry()} disabled={!live || loading} className="ghost-button h-8 px-2.5">
          {loading ? 'Loading…' : 'Reload catalog'}
        </button>
      </div>
      {!live && <p className="hint mt-2">The registry loads after the daemon connection is live.</p>}
      {error && <div className="inset mt-3 px-3 py-2 text-[13px] text-bad">{error}</div>}
      {syncResult?.used_cache_fallback && <p className="hint mt-2 text-warn">The network registry was unavailable, so the daemon used its last cached catalog.</p>}

      <div className="mt-4 grid items-start gap-4 lg:grid-cols-[minmax(0,0.9fr)_minmax(0,1.1fr)]">
        <div>
          <div className="eyebrow">Installed ACP agent versions</div>
          <div className="mt-2 divide-y divide-line overflow-hidden rounded-xl border border-line bg-surface">
            {installed.map((item) => (
              <div key={item.id} className="px-3 py-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="min-w-0 truncate text-[13px] font-semibold text-ink">{item.name}</span>
                  <span className="flex flex-wrap items-center gap-1.5">
                    <span className="chip font-mono" data-tone="accent">v{item.version}</span>
                    {item.update_available && <span className="chip font-mono" data-tone="warn">v{item.catalog_version} available</span>}
                  </span>
                </div>
                <div className="mt-1 flex flex-wrap gap-x-2 gap-y-0.5 text-[11.5px] text-ink-3">
                  <span>{item.distribution_kind}</span>
                  <span className="font-mono">{item.provider_id}</span>
                  {item.previous_version && <span>previous v{item.previous_version}</span>}
                  {item.pinned_version && <span>pinned v{item.pinned_version}</span>}
                  {item.disabled && <span className="text-warn">disabled</span>}
                  {item.checksum_verified && <span className="text-good">checksum verified</span>}
                </div>
              </div>
            ))}
          </div>
          {installed.length === 0 && !loading && (
            <p className="hint mt-2 rounded-xl border border-dashed border-line-strong p-3">No managed ACP agent installations were reported by the daemon.</p>
          )}
        </div>

        <div>
          <div className="eyebrow">Auto-update summary</div>
          {report ? (
            <div className="mt-2 rounded-xl border border-line bg-surface p-3" role="status" aria-label="ACP auto-update summary">
              <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                <SummaryFact label="checked" value={report.checked} tone="accent" />
                <SummaryFact label="updated" value={report.updated} tone="good" />
                <SummaryFact label="skipped" value={report.skipped} />
                <SummaryFact label="failed" value={report.failed} tone={report.failed ? 'bad' : 'good'} />
              </div>
              <dl className="mt-3 grid gap-2 text-[13px]">
                <div className="flex gap-2">
                  <dt className="w-32 shrink-0 font-mono text-[12px] text-ink-3">updated_agents</dt>
                  <dd className="min-w-0 flex-1 text-ink">{updatedAgents.length ? updatedAgents.join(', ') : 'none'}</dd>
                </div>
                <div className="flex gap-2">
                  <dt className="w-32 shrink-0 font-mono text-[12px] text-ink-3">failed_agents</dt>
                  <dd className="min-w-0 flex-1 text-ink">
                    {failedAgents.length ? failedAgents.map((failure) => `${failure.agent_id}: ${failure.error}`).join('; ') : 'none'}
                  </dd>
                </div>
              </dl>
              <div className={cx('mt-3 flex items-center gap-1.5 text-xs', report.failed ? 'text-bad' : 'text-good')}>
                {report.failed ? <XCircle className="size-3.5" /> : <CheckCircle2 className="size-3.5" />}
                {report.failed ? 'Some installed agents need attention before their versions change.' : 'No failed agent updates were reported.'}
              </div>
            </div>
          ) : (
            <div className="hint mt-2 rounded-xl border border-dashed border-line-strong p-3">
              Run “Check & Auto-Update Installed” to see the real checked, updated, skipped, and failed counts.
            </div>
          )}
          <p className="hint mt-2 flex items-start gap-1.5">
            <ShieldCheck className="mt-0.5 size-3.5 shrink-0 text-good" />
            <span>Updates are performed by the Rust control plane; the browser only renders the numeric report it receives.</span>
          </p>
        </div>
      </div>
    </section>
  );
}
