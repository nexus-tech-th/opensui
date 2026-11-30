import { useCallback, useEffect, useMemo, useState } from 'react';
import { ArrowUpRight, CircleAlert, Hand, RefreshCw } from 'lucide-react';
import { api, isOfflineQueueReceipt } from '../../lib/api';
import type { Tone } from '../../lib/status';
import { cx } from '../../lib/utils';
import { isTerminalMissionStatus } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { MissionDagDto, MissionItemDto, MissionSummaryDto } from '../../types/protocol';
import { MissionProgressBar } from './MissionProgressBar';
import {
  dependencyEntries,
  describeEvidence,
  filePairsForItem,
  groupMissionItemsByLayer,
  humanizeWireStatus,
  humanizeWireStatusContinuation,
  isBlockedItemStatus,
  isRecord,
  missionDagLayerLabels,
  missionItemTone,
  normalizeMissionDagShape,
  readString,
  takeoverIsActive,
  verificationTone,
} from './mission-dag-utils';

function CountChip({ value, label, tone }: { value: number; label: string; tone?: Tone }) {
  return (
    <span className="chip tabular-nums" data-tone={tone}>
      {value} {label}
    </span>
  );
}

function PathList({ label, paths, tone }: { label: string; paths: string[]; tone: 'accent' | 'iris' }) {
  if (paths.length === 0) return null;
  return (
    <div className="min-w-0">
      <div className="eyebrow">{label}</div>
      <div className="mt-1 grid gap-1 font-mono text-[11px] leading-5 text-ink-2">
        {paths.map((path) => (
          <div key={path} className={cx('break-all rounded-md px-2 py-0.5 ring-1 ring-inset', tone === 'accent' ? 'bg-accent-soft text-accent ring-accent-line' : 'bg-iris-soft text-iris ring-iris/20')} title={path}>
            {path}
          </div>
        ))}
      </div>
    </div>
  );
}

function MissionItemRow({
  item,
  dag,
  onStepIn,
  takeoverBusyItemId,
}: {
  item: MissionItemDto;
  dag: MissionDagDto;
  onStepIn: (item: MissionItemDto, threadId: string) => Promise<void>;
  takeoverBusyItemId: string | null;
}) {
  const { state, selectThread } = useWorkspace();
  const dependencies = dependencyEntries(item, dag.items, dag.dependencies);
  const pairs = filePairsForItem(item, dag.file_pairs);
  const assignedThreadId = item.assigned_thread_id ?? null;
  const thread = assignedThreadId ? state.threads.find((candidate) => candidate.id === assignedThreadId) : undefined;
  const agent = thread ? state.agents.find((candidate) => candidate.id === thread.agent_id) : undefined;
  const inputProvider = isRecord(item.input) ? readString(item.input, 'provider') ?? readString(item.input, 'assigned_provider') : null;
  const provider = thread?.provider ?? inputProvider;
  const activeTakeover = assignedThreadId
    ? state.takeovers.some((takeover) => takeover.thread_id === assignedThreadId && takeoverIsActive(takeover))
    : false;

  return (
    <li className="inset p-3" data-mission-item={item.item_key}>
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="chip" data-tone={missionItemTone(item.status)}>{humanizeWireStatus(item.status)}</span>
            {item.kind && <span className="chip font-mono text-[10.5px]!">{humanizeWireStatus(item.kind)}</span>}
            <span className="chip" data-tone={verificationTone(item.verification_status)}>
              Verification {humanizeWireStatusContinuation(item.verification_status ?? 'NOT_RUN')}
            </span>
            {(item.retry_count ?? 0) > 0 && <span className="chip" data-tone="warn">Retry {item.retry_count}</span>}
          </div>
          <h4 className="mt-1.5 break-words text-[13px] font-semibold text-ink">{item.title}</h4>
          <div className="mt-0.5 break-words text-xs text-ink-3">
            {agent || thread ? (
              <>
                Assigned to <b className="font-medium text-ink-2">{agent?.name ?? thread?.title ?? 'linked thread'}</b>
                {provider && <span> · {provider}{thread?.model ? ` / ${thread.model}` : ''}</span>}
              </>
            ) : provider ? (
              <>Assigned provider <b className="font-medium text-ink-2">{provider}</b> · no worker thread linked yet</>
            ) : (
              'Not assigned to a worker thread yet'
            )}
          </div>
        </div>
        {assignedThreadId && (
          <div className="flex max-w-full flex-wrap gap-1.5">
            <button type="button" onClick={() => selectThread(assignedThreadId)} className="ghost-button h-8 px-2.5">
              <ArrowUpRight className="size-3.5" />
              Open thread
            </button>
            <button
              type="button"
              disabled={activeTakeover || takeoverBusyItemId === item.id}
              onClick={() => void onStepIn(item, assignedThreadId)}
              className="outline-button h-8 px-2.5"
              data-tone={activeTakeover ? 'warn' : undefined}
            >
              <Hand className="size-3.5" />
              {activeTakeover ? 'Takeover active' : takeoverBusyItemId === item.id ? 'Taking over…' : 'Take over'}
            </button>
          </div>
        )}
      </div>

      <div className="mt-3 grid gap-3 xl:grid-cols-2">
        <PathList label="target paths" paths={item.target_paths ?? []} tone="accent" />
        <PathList label="source paths" paths={item.source_paths ?? []} tone="iris" />
      </div>

      {pairs.length > 0 && (
        <div className="mt-3">
          <div className="eyebrow">source → target pairs</div>
          <div className="mt-1 grid gap-1 font-mono text-[11px] leading-5 text-ink-3">
            {pairs.map((pair) => (
              <div key={`${pair.source}→${pair.target}`} className="break-all" title={`${pair.source} → ${pair.target}`}>
                {pair.source}{' '}<span className="text-accent">→</span>{' '}{pair.target}
              </div>
            ))}
          </div>
        </div>
      )}

      <div className="mt-3">
        <div className="eyebrow">upstream dependencies</div>
        {dependencies.length > 0 ? (
          <div className="mt-1 flex flex-wrap gap-1.5">
            {dependencies.map((dependency) => (
              <span
                key={dependency.key}
                className="chip max-w-full whitespace-normal break-all"
                data-tone={dependency.unresolved ? 'warn' : 'good'}
                title={dependency.title ?? dependency.key}
              >
                Depends on {dependency.key} · {humanizeWireStatus(dependency.status)}
              </span>
            ))}
          </div>
        ) : (
          <div className="mt-1 text-xs text-ink-3">No upstream dependencies — this item can start at the bottom layer.</div>
        )}
      </div>
    </li>
  );
}

interface StuckEntry {
  key: string;
  itemKey: string;
  title: string;
  status: string;
  severity?: string;
  reason: string;
  retryCount: number;
  threadId: string | null;
  item: MissionItemDto | null;
}

function buildStuckEntries(dag: MissionDagDto): StuckEntry[] {
  const signalEntries = dag.stuck_signals.map((signal, index) => {
    const itemId = readString(signal, 'mission_item_id');
    const item = itemId ? dag.items.find((candidate) => candidate.id === itemId) ?? null : null;
    const kind = readString(signal, 'kind') ?? 'STUCK';
    return {
      key: readString(signal, 'id') ?? `signal-${index}`,
      itemKey: item?.item_key ?? itemId ?? 'mission',
      title: item?.title ?? 'Mission-level stuck signal',
      status: kind,
      severity: readString(signal, 'severity') ?? undefined,
      reason: describeEvidence(signal.evidence),
      retryCount: item?.retry_count ?? 0,
      threadId: readString(signal, 'thread_id') ?? item?.assigned_thread_id ?? null,
      item,
    } satisfies StuckEntry;
  });
  const signalledItems = new Set(signalEntries.map((entry) => entry.item?.id).filter(Boolean));
  const blockedItems = dag.items
    .filter((item) => isBlockedItemStatus(item.status) && !signalledItems.has(item.id))
    .map((item) => ({
      key: `item-${item.id}`,
      itemKey: item.item_key,
      title: item.title,
      status: item.status ?? 'UNKNOWN',
      severity: undefined,
      reason: item.last_error_fingerprint ? `Error fingerprint: ${item.last_error_fingerprint}` : describeEvidence(item.result),
      retryCount: item.retry_count ?? 0,
      threadId: item.assigned_thread_id ?? null,
      item,
    }));
  return [...signalEntries, ...blockedItems];
}

function StuckSignalsPanel({
  entries,
  onStepIn,
  takeoverBusyItemId,
}: {
  entries: StuckEntry[];
  onStepIn: (item: MissionItemDto, threadId: string) => Promise<void>;
  takeoverBusyItemId: string | null;
}) {
  const { state, selectThread } = useWorkspace();
  return (
    <section className="border-t border-line px-4 py-3.5" aria-label="Stuck and blocker signals">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h3 className="section-title flex items-center gap-2"><CircleAlert className="size-4 text-bad" /> Stuck & blocker signals</h3>
          <p className="hint mt-0.5">Real scheduler evidence. Nothing here is inferred from a model’s self-report.</p>
        </div>
        <span className="chip" data-tone={entries.length ? 'bad' : 'good'}>{entries.length} open</span>
      </div>
      {entries.length === 0 ? (
        <p className="mt-3 text-[13px] text-ink-2">No stuck, failed, blocked, or human-needed signals are open right now.</p>
      ) : (
        <ol className="mt-3 grid gap-2">
          {entries.map((entry) => {
            const activeTakeover = entry.threadId
              ? state.takeovers.find((takeover) => takeover.thread_id === entry.threadId && takeoverIsActive(takeover))
              : undefined;
            return (
            <li key={entry.key} className="inset border-bad/20 bg-bad-soft/60 p-3">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="chip" data-tone="bad">{humanizeWireStatus(entry.status)}</span>
                    {entry.severity && <span className="chip" data-tone="warn">{humanizeWireStatus(entry.severity)}</span>}
                    <span className="chip font-mono text-[10.5px]!">{entry.itemKey}</span>
                    {entry.retryCount > 0 && <span className="chip" data-tone="warn">Retry {entry.retryCount}</span>}
                  </div>
                  <div className="mt-1.5 text-[13px] font-semibold text-ink">{entry.title}</div>
                  <p className="mt-1 text-xs leading-relaxed text-ink-2">{entry.reason}</p>
                </div>
                {entry.threadId && (
                  <div className="flex max-w-full flex-wrap gap-1.5">
                    <button type="button" onClick={() => selectThread(entry.threadId!)} className="ghost-button h-8 px-2.5">
                      <ArrowUpRight className="size-3.5" />
                      Open thread
                    </button>
                    {entry.item && (
                      <button
                        type="button"
                        disabled={Boolean(activeTakeover) || takeoverBusyItemId === entry.item.id}
                        onClick={() => void onStepIn(entry.item!, entry.threadId!)}
                        className="outline-button h-8 px-2.5"
                      >
                        <Hand className="size-3.5" />
                        {activeTakeover ? 'Human control active' : takeoverBusyItemId === entry.item.id ? 'Taking over…' : 'Take over'}
                      </button>
                    )}
                  </div>
                )}
              </div>
            </li>
            );
          })}
        </ol>
      )}
    </section>
  );
}

/** Interactive live DAG inspector for one selected mission. */
export function LiveMissionInspector({ mission }: { mission: MissionSummaryDto }) {
  const { state, loadMissionDag, loadTakeovers, refreshWorkspace, notify } = useWorkspace();
  const [loading, setLoading] = useState(false);
  const [loadFailed, setLoadFailed] = useState(false);
  const [ticking, setTicking] = useState(false);
  const [takeoverBusyItemId, setTakeoverBusyItemId] = useState<string | null>(null);
  const rawDag = state.missionDagsById[mission.id];
  const dag = useMemo(() => (rawDag ? normalizeMissionDagShape(rawDag) : undefined), [rawDag]);
  const terminal = isTerminalMissionStatus(mission.status);

  const refresh = useCallback(async () => {
    setLoading(true);
    setLoadFailed(false);
    try {
      const result = await loadMissionDag(mission.id);
      if (!result) setLoadFailed(true);
    } finally {
      setLoading(false);
    }
  }, [loadMissionDag, mission.id]);

  useEffect(() => {
    if (state.connectionMode === 'live') void refresh();
  }, [refresh, state.connectionMode]);

  const tick = async () => {
    setTicking(true);
    try {
      const result = await api.tickMission(mission.id);
      if (isOfflineQueueReceipt(result)) {
        notify('Offline — mission tick queued for replay after reconnect.', 'info');
        return;
      }
      if (result.skipped) {
        notify('Mission tick skipped because the mission is paused or terminal.', 'info');
      } else {
        notify('Mission watcher tick complete.', 'success');
      }
      await refresh();
      await refreshWorkspace();
    } catch (error) {
      const message = error instanceof Error ? error.message : 'Unable to tick mission';
      notify(`Unable to tick mission: ${message}`, 'error');
    } finally {
      setTicking(false);
    }
  };

  const stepIn = useCallback(async (item: MissionItemDto, threadId: string) => {
    setTakeoverBusyItemId(item.id);
    try {
      await api.createTakeover(threadId, `Mission item ${item.item_key} needs human review.`, item.id);
      notify(`Human takeover started for ${item.item_key}.`, 'success');
      await loadTakeovers();
      await refreshWorkspace();
    } catch (error) {
      const message = error instanceof Error ? error.message : 'Unable to start human takeover';
      notify(`Unable to start human takeover: ${message}`, 'error');
    } finally {
      setTakeoverBusyItemId(null);
    }
  }, [loadTakeovers, notify, refreshWorkspace]);

  const layerLabels = useMemo(() => (dag ? missionDagLayerLabels(dag) : new Map<number, string>()), [dag]);
  const layers = useMemo(() => groupMissionItemsByLayer(dag?.items ?? [], layerLabels), [dag, layerLabels]);
  const stuckEntries = useMemo(() => (dag ? buildStuckEntries(dag) : []), [dag]);

  return (
    <section id={`mission-detail-${mission.id}`} className="card overflow-hidden" aria-label={`Live mission inspector for ${mission.title}`}>
      <div className="flex flex-wrap items-start justify-between gap-3 px-4 pt-3.5 pb-3">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-1.5">
            <h2 className="section-title">Live mission inspector</h2>
            <span className="chip" data-tone="accent">Live DAG</span>
          </div>
          <p className="hint mt-0.5">
            Bottom-up layer truth for{' '}<b className="font-medium text-ink-2">{mission.title}</b>, straight from the daemon.
          </p>
        </div>
        <div className="flex flex-wrap gap-2">
          <button type="button" onClick={() => void refresh()} disabled={loading} className="outline-button h-9 px-3">
            <RefreshCw className={cx('size-3.5', loading && 'animate-spin')} />
            {loading ? 'Refreshing…' : 'Refresh DAG'}
          </button>
          <button
            type="button"
            onClick={() => void tick()}
            disabled={ticking || terminal}
            title={terminal ? 'Terminal missions cannot be ticked' : 'Run one mission watcher tick'}
            className="cute-button h-9 px-3"
          >
            {ticking ? 'Ticking…' : 'Tick mission'}
          </button>
        </div>
      </div>

      {loadFailed && dag && (
        <div role="alert" className="border-t border-line bg-bad-soft/50 px-4 py-2.5 text-xs text-ink-2">
          The latest refresh failed, so this is the last DAG the daemon successfully returned.
        </div>
      )}
      {loading && !dag && (
        <div className="border-t border-line px-4 py-5 text-[13px] text-ink-2">Loading the live mission DAG…</div>
      )}
      {!loading && loadFailed && !dag && (
        <div role="alert" className="border-t border-line px-4 py-5">
          <div className="text-[13px] font-semibold text-ink">The live mission DAG could not be loaded.</div>
          <p className="hint mt-1">Use Refresh DAG to try again; no cached demo rows are shown as a substitute.</p>
        </div>
      )}
      {dag && dag.items.length === 0 && (
        <div className="border-t border-line px-4 py-5">
          <div className="text-[13px] font-semibold text-ink">This mission has no DAG items yet.</div>
          <p className="hint mt-1">The planner has not persisted any bottom-up work items for this mission.</p>
        </div>
      )}

      {dag && dag.items.length > 0 && (
        <>
          <div className="border-t border-line">
            {layers.map((layer) => (
              <section key={layer.rank} className="border-b border-line px-4 py-3.5 last:border-b-0" aria-label={layer.title}>
                <div className="grid gap-3 lg:grid-cols-[minmax(0,1fr)_190px] lg:items-center">
                  <div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      <h3 className="text-[13px] font-semibold text-ink">{layer.title}</h3>
                      <CountChip value={layer.completed} label="complete" tone={layer.completed ? 'good' : undefined} />
                      <CountChip value={layer.active} label="active" tone={layer.active ? 'accent' : undefined} />
                      <CountChip value={layer.blocked} label="blocked" tone={layer.blocked ? 'bad' : undefined} />
                    </div>
                  </div>
                  <div className="flex items-center gap-2">
                    <div className="flex-1"><MissionProgressBar value={layer.progress} tone={layer.blocked ? 'bad' : layer.progress === 100 ? 'good' : 'accent'} label={`Progress for ${layer.title}`} /></div>
                    <span className="w-10 text-right font-mono text-[11.5px] text-ink-2 tabular-nums">{layer.progress}%</span>
                  </div>
                </div>
                <ol className="mt-3 grid gap-2.5">
                  {layer.items.map((item) => (
                    <MissionItemRow key={item.id} item={item} dag={dag} onStepIn={stepIn} takeoverBusyItemId={takeoverBusyItemId} />
                  ))}
                </ol>
              </section>
            ))}
          </div>
          <StuckSignalsPanel entries={stuckEntries} onStepIn={stepIn} takeoverBusyItemId={takeoverBusyItemId} />
        </>
      )}
    </section>
  );
}
