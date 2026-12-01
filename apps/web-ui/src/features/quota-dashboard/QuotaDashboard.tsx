import { useEffect, useState } from 'react';
import { BatteryCharging, CircleAlert, Clock3, Coins, Cpu, HeartHandshake, Info, Loader2, RefreshCw, Route, TimerReset } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { PanelError } from '../../components/ui/PanelError';
import { Page, PageHeader, Stat } from '../../components/ui/primitives';
import { api, isOfflineQueueReceipt } from '../../lib/api';
import { cx, formatPct, formatUsd } from '../../lib/utils';
import { providerColor } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { QuotaProbeAccountDto, QuotaProviderLimitDto, RouterDecisionDto } from '../../types/protocol';
import { SpendBreakdown } from './SpendBreakdown';

function clampPct(value: number | null | undefined, fallback = 0): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback;
  return Math.max(0, Math.min(100, value));
}

function formatProbeTimestamp(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toISOString().replace('T', ' ').replace(/:\d{2}\.\d{3}Z$/, ' UTC');
}

function countdownReset(iso: string | null | undefined, now: number): string {
  if (!iso) return 'No reset reported';
  const resetAt = new Date(iso).getTime();
  if (!Number.isFinite(resetAt)) return 'Reset time unavailable';
  const totalSeconds = Math.max(0, Math.floor((resetAt - now) / 1000));
  if (totalSeconds === 0) return 'Resetting now';
  const days = Math.floor(totalSeconds / 86_400);
  const h = Math.floor((totalSeconds % 86_400) / 3600);
  const m = Math.floor((totalSeconds % 3600) / 60);
  const s = totalSeconds % 60;
  if (days > 0) return h > 0 ? `Resets in ${days}d ${h}h` : `Resets in ${days}d`;
  if (h > 0) return m > 0 ? `Resets in ${h}h ${m}m` : `Resets in ${h}h`;
  if (m > 0) return `Resets in ${m}m ${s}s`;
  return `Resets in ${s}s`;
}

/**
 * The reserve the router actually enforces. Prefer the daemon's own effective value; older daemons
 * only send the account reserve, where 0 means "use the policy reserve".
 */
function effectiveReservePct(quota: QuotaProviderLimitDto, globalReservePct: number | null): number {
  const reported = quota.effective_human_reserve_pct;
  if (typeof reported === 'number' && Number.isFinite(reported)) return clampPct(reported);
  const own = clampPct(quota.human_reserve_pct);
  return own > 0 ? own : clampPct(globalReservePct ?? 0);
}

function burnProjection(quota: QuotaProviderLimitDto, reservePct: number): string {
  const autonomousCeiling = 100 - reservePct;
  const used = clampPct(quota.used_pct);
  const intoReserve = Math.max(0, used - autonomousCeiling);
  // Past the ceiling the reserve is being spent; saying it is "protected" would be false.
  if (intoReserve > 0) return `Using your reserve: ${formatPct(Math.max(0, reservePct - intoReserve))} of ${formatPct(reservePct)} left`;
  if (used >= autonomousCeiling) return 'Autonomous ceiling reached — reserve untouched';
  const burnRate = Number.isFinite(quota.burn_rate_pct_per_hour) ? quota.burn_rate_pct_per_hour : 0;
  if (burnRate <= 0) return 'Autonomous burn stable';
  const pointsLeft = autonomousCeiling - used;
  const hours = pointsLeft / burnRate;
  if (hours < 1) return `Autonomous ceiling in ~${Math.max(1, Math.round(hours * 60))}m`;
  if (hours < 48) return `Autonomous ceiling in ~${hours.toFixed(1)}h`;
  return `Autonomous ceiling in ~${(hours / 24).toFixed(1)}d`;
}

function formatQuotaStatus(status: string): string {
  const normalized = status.replaceAll('_', ' ').trim().toLowerCase();
  if (!normalized) return 'Unknown';
  if (normalized === 'ok') return 'OK';
  return normalized.charAt(0).toUpperCase() + normalized.slice(1);
}

type QuotaLevel = 'good' | 'warn' | 'bad';

function quotaStatusTone(status: string, fallback: QuotaLevel): QuotaLevel | 'accent' | undefined {
  const normalized = status.replaceAll('_', ' ').trim().toLowerCase();
  if (!normalized || normalized === 'unknown') return undefined;
  if (normalized.includes('exhausted')) return 'bad';
  if (normalized.includes('reserve only') || normalized.includes('throttled') || normalized.includes('warning') || normalized.includes('near') || normalized.includes('ceiling')) return 'warn';
  if (normalized.includes('always on')) return 'accent';
  if (normalized.includes('ok') || normalized.includes('pace') || normalized.includes('comfortable')) return 'good';
  return fallback;
}

function QuotaBar({ quota, now, globalReservePct, className, wide = false }: { quota: QuotaProviderLimitDto; now: number; globalReservePct: number | null; className?: string; wide?: boolean }) {
  const color = providerColor(quota.provider_id);
  // The daemon reports `unknown` when it has never measured this account, so 0% would be a guess.
  const measured = quota.status.trim().toLowerCase() !== 'unknown';
  const reservePct = effectiveReservePct(quota, globalReservePct);
  const autonomousCap = 100 - reservePct;
  const used = clampPct(quota.used_pct);
  const meterUsed = measured ? used : 0;
  const autonomousUsed = Math.min(meterUsed, autonomousCap);
  const reserveUsed = Math.max(0, meterUsed - autonomousCap);
  const remaining = clampPct(quota.remaining_pct, Math.max(0, 100 - used));
  const activeModel = quota.active_model.trim();
  const level: QuotaLevel = used >= autonomousCap ? 'bad' : used >= autonomousCap - 10 ? 'warn' : 'good';
  const statusTone = quotaStatusTone(quota.status, level);
  const meterText = measured
    ? reserveUsed > 0
      ? `${formatPct(used)} used. Autonomous work stops at ${formatPct(autonomousCap)}; ${formatPct(reserveUsed)} of the ${formatPct(reservePct)} kept for your own chats is already used, ${formatPct(Math.max(0, reservePct - reserveUsed))} left.`
      : `${formatPct(used)} used. Autonomous work stops at ${formatPct(autonomousCap)}; the final ${formatPct(reservePct)} is reserved for your own chats.`
    : `Not measured yet. When measured, autonomous work will stop at ${formatPct(autonomousCap)}; the final ${formatPct(reservePct)} is reserved for your own chats.`;

  return (
    <article className={cx('card h-full min-w-0 p-4', className)}>
      <div className="flex flex-wrap items-start justify-between gap-x-3 gap-y-2">
        <div className="min-w-0 flex-1 basis-48">
          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
            <span className="size-2.5 shrink-0 rounded-[3px]" style={{ background: color }} aria-hidden />
            <h2 className="min-w-0 max-w-full break-words text-sm font-semibold text-ink">{quota.label}</h2>
            <span className="chip shrink-0" data-tone={statusTone}>
              {formatQuotaStatus(quota.status)}
            </span>
          </div>
          <div className="mt-1 flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5 text-xs leading-5 text-ink-3">
            {activeModel && <span className="min-w-0 break-words">{activeModel}</span>}
            {quota.account_email && (
              <>
                {activeModel && <span aria-hidden className="text-line-strong">·</span>}
                <span className="min-w-0 break-words">{quota.account_email}</span>
              </>
            )}
            {!activeModel && !quota.account_email && <span>No active model reported</span>}
          </div>
        </div>
        <div className="ml-auto shrink-0 text-right">
          {measured ? (
            <>
              <div className={cx('text-xl leading-tight font-semibold tabular-nums', level === 'bad' ? 'text-bad' : level === 'warn' ? 'text-warn' : 'text-ink')}>
                <span className="sr-only">{formatPct(used)} used</span>
                <span aria-hidden="true">{formatPct(used)} <span className="text-xs font-medium text-ink-3">used</span></span>
              </div>
              <div className="mt-0.5 text-[11px] text-ink-3 tabular-nums">{formatPct(remaining)} remaining</div>
            </>
          ) : (
            <div className="rounded-lg bg-sunken px-2 py-1 text-xs font-medium text-ink-3">Not measured yet</div>
          )}
        </div>
      </div>
      <div className={cx('mt-3.5', wide && 'xl:grid xl:grid-cols-[minmax(0,1fr)_260px] xl:items-start xl:gap-5')}>
        <div>
          <div
            className="relative h-3.5 overflow-hidden rounded-full bg-sunken ring-1 ring-line ring-inset"
            role="progressbar"
            aria-label={`${quota.label} quota used`}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={measured ? Math.round(used) : undefined}
            aria-valuetext={meterText}
            title={meterText}
          >
            <div className="reserve-stripes absolute inset-y-0 right-0" style={{ width: `${reservePct}%` }} />
            <div className="absolute inset-y-0 left-0 rounded-full" style={{ width: `${autonomousUsed}%`, background: color }} />
            {reserveUsed > 0 && <div className="absolute inset-y-0 bg-[var(--bad-dot)]" style={{ left: `${autonomousCap}%`, width: `${Math.min(reservePct, reserveUsed)}%` }} />}
            <div className="absolute inset-y-0 w-0.5 bg-accent-bright" style={{ left: `${autonomousCap}%` }} />
          </div>
        </div>
        <ul className={cx('mt-3 flex flex-wrap items-center gap-x-4 gap-y-1.5 border-t border-line pt-3 text-xs text-ink-2', wide && 'xl:mt-0 xl:grid xl:content-center xl:gap-y-2 xl:border-t-0 xl:border-l xl:pt-0 xl:pl-5')}>
          <li className="flex min-w-0 items-center gap-1.5 tabular-nums">
            <Clock3 className="size-3.5 shrink-0 text-ink-3" aria-hidden />
            {countdownReset(quota.reset_at, now)}
          </li>
          <li className="flex min-w-0 items-center gap-1.5">
            <TimerReset className="size-3.5 shrink-0 text-ink-3" aria-hidden />
            <span className="min-w-0">{measured ? burnProjection(quota, reservePct) : 'No projection yet'}</span>
          </li>
          <li className="flex min-w-0 items-center gap-1.5 tabular-nums">
            <BatteryCharging className="size-3.5 shrink-0 text-ink-3" aria-hidden />
            {formatPct(quota.burn_rate_pct_per_hour)}/h burn
          </li>
        </ul>
      </div>
    </article>
  );
}

/** `reservePct` is null when accounts keep different reserves; the legend then explains the stripes
 * generically instead of stating one ceiling that would be false for some cards. */
function ReserveLegend({ reservePct }: { reservePct: number | null }) {
  const reserve = clampPct(reservePct ?? 20);
  const autonomousCap = 100 - reserve;
  return (
    <div className="card flex flex-wrap items-center gap-x-3 gap-y-2 px-3.5 py-2.5 text-xs text-ink-2" aria-label="Human reserve legend">
      <span className="flex items-center gap-1.5 font-semibold text-ink">
        <HeartHandshake className="size-4 text-accent" aria-hidden />
        Human reserve
      </span>
      <span className="flex min-w-0 flex-1 basis-72 items-center gap-2">
        <span className="relative h-2.5 w-20 shrink-0 overflow-hidden rounded-full bg-sunken ring-1 ring-line ring-inset" aria-hidden>
          <span className="absolute inset-y-0 left-0 bg-accent-soft" style={{ width: `${autonomousCap}%` }} />
          <span className="reserve-stripes absolute inset-y-0 right-0" style={{ width: `${reserve}%` }} />
          <span className="absolute inset-y-0 w-0.5 bg-accent-bright" style={{ left: `${autonomousCap}%` }} />
        </span>
        {reservePct === null ? (
          <span className="min-w-0">Agents stop where each bar's stripes begin; the striped tail is that account's own reserve for your chats.</span>
        ) : (
          <span className="min-w-0">
            Agents stop at <span className="font-semibold text-ink tabular-nums">{formatPct(autonomousCap)}</span>; the striped final{' '}
            <span className="font-semibold text-accent tabular-nums">{formatPct(reserve)}</span> stays for your own chats.
          </span>
        )}
      </span>
    </div>
  );
}

const TASK_KINDS = [
  { value: 'implementation', label: 'Implementation' },
  { value: 'review', label: 'Review' },
  { value: 'research', label: 'Research' },
  { value: 'verification', label: 'Verification' },
  { value: 'architecture', label: 'Architecture' },
  { value: 'routine', label: 'Routine' },
];

function SmartRouterSimulator() {
  const { previewRoute, state } = useWorkspace();
  const [taskKind, setTaskKind] = useState('implementation');
  const [promptTokensInput, setPromptTokensInput] = useState('24000');
  const [requireReasoning, setRequireReasoning] = useState(false);
  const [decision, setDecision] = useState<RouterDecisionDto | null>(null);
  const [previewFailed, setPreviewFailed] = useState(false);
  const [busy, setBusy] = useState(false);

  const parsedPromptTokens = Number(promptTokensInput);
  const promptTokensValid = promptTokensInput.trim() !== '' && Number.isInteger(parsedPromptTokens) && parsedPromptTokens >= 0;

  const clearPreview = () => {
    setDecision(null);
    setPreviewFailed(false);
  };

  const runPreview = async () => {
    if (!promptTokensValid || busy) return;
    setBusy(true);
    setPreviewFailed(false);
    try {
      const nextDecision = await previewRoute({ task_kind: taskKind, prompt_tokens: parsedPromptTokens, require_reasoning: requireReasoning });
      if (nextDecision) {
        setDecision(nextDecision);
      } else {
        setDecision(null);
        setPreviewFailed(true);
      }
    } catch {
      setDecision(null);
      setPreviewFailed(true);
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="card p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 className="section-title flex items-center gap-2"><Cpu className="size-4 text-iris" aria-hidden /> Smart router simulator</h2>
          <div className="hint mt-0.5">See which provider the router would pick. Nothing is sent to a model.</div>
        </div>
        <span className="chip" data-tone="iris">{state.connectionMode === 'live' ? 'Live route preview' : 'Demo route preview'}</span>
      </div>
      <div className="mt-3 grid gap-3 xl:grid-cols-2">
        <div className="min-w-0">
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="field-label">
              <label htmlFor="smart-router-task-kind">Task kind</label>
              <select
                id="smart-router-task-kind"
                value={taskKind}
                onChange={(event) => {
                  setTaskKind(event.target.value);
                  clearPreview();
                }}
                className="field"
              >
                {TASK_KINDS.map((item) => <option key={item.value} value={item.value}>{item.label}</option>)}
              </select>
            </div>
            <div className="field-label">
              <label htmlFor="smart-router-prompt-tokens">Prompt tokens</label>
              <input
                id="smart-router-prompt-tokens"
                type="number"
                min={0}
                step={1000}
                value={promptTokensInput}
                onChange={(event) => {
                  setPromptTokensInput(event.target.value);
                  clearPreview();
                }}
                className="field tabular-nums"
                aria-invalid={!promptTokensValid}
                aria-describedby="smart-router-token-hint"
              />
              <span id="smart-router-token-hint" className={cx('text-[11px] font-normal', promptTokensValid ? 'text-ink-3' : 'text-bad')}>
                {promptTokensValid ? 'Whole tokens only; 24,000 is a small mission brief.' : 'Enter a whole number of tokens (0 or more).'}
              </span>
            </div>
          </div>
          <label className="mt-2 flex min-h-11 items-center gap-2 text-[13px] text-ink-2">
            <input
              type="checkbox"
              checked={requireReasoning}
              onChange={(event) => {
                setRequireReasoning(event.target.checked);
                clearPreview();
              }}
              className="size-4 accent-[var(--accent-bright)]"
            />
            <span>Require deep reasoning</span>
          </label>
          <button
            type="button"
            disabled={busy || !promptTokensValid}
            onClick={() => void runPreview()}
            className="cute-button mt-2 max-md:min-h-10"
          >
            {busy && <Loader2 className="size-4 animate-spin" aria-hidden />}
            {busy ? 'Routing…' : 'Preview smart route'}
          </button>
        </div>
        <div className="inset min-h-[220px] p-3.5" aria-live="polite">
          {decision ? (
            <div className="flex h-full min-w-0 flex-col">
              <div className="flex flex-wrap items-start justify-between gap-3">
                <div className="flex min-w-0 items-start gap-2.5">
                  <span className="mt-1.5 size-2.5 shrink-0 rounded-[3px]" style={{ background: providerColor(decision.provider_id) }} aria-hidden />
                  <div className="min-w-0">
                    <div className="text-[11px] font-medium text-ink-3">Recommended route</div>
                    <div className="mt-0.5 break-words text-sm font-semibold text-ink">{decision.model_id}</div>
                    <div className="mt-0.5 break-all font-mono text-[11px] text-ink-3">{decision.provider_id}</div>
                  </div>
                </div>
                <span className="chip" data-tone="accent">{formatPct(decision.reserved_human_headroom_pct)} kept for you</span>
              </div>
              <p className="mt-3 text-[13px] leading-relaxed text-ink-2">{decision.reason}</p>
              <div className="mt-auto border-t border-line pt-3">
                <div className="text-xs font-semibold text-ink">Fallback path</div>
                {(decision.fallback_chain ?? []).length > 0 ? (
                  <ol className="mt-2 flex flex-wrap gap-1.5">
                    {(decision.fallback_chain ?? []).map((provider, index) => (
                      <li key={`${provider}-${index}`}>
                        <span className="chip text-[10.5px]!">
                          <span>Fallback {index + 1}</span>
                          <span aria-hidden>·</span>
                          <span className="font-mono">{provider}</span>
                        </span>
                      </li>
                    ))}
                  </ol>
                ) : (
                  <div className="hint mt-1.5">No fallback providers returned.</div>
                )}
              </div>
            </div>
          ) : previewFailed ? (
            <div role="alert" className="flex h-full min-h-[190px] flex-col items-center justify-center px-4 py-6 text-center">
              <span className="grid size-12 place-items-center rounded-full bg-bad-soft text-bad">
                <CircleAlert className="size-5" aria-hidden />
              </span>
              <h3 className="mt-3 text-sm font-semibold text-ink">Route preview unavailable</h3>
              <p className="mt-1 max-w-xs text-xs leading-relaxed text-ink-2">The daemon could not choose a route just now. Adjust the inputs or try again.</p>
            </div>
          ) : (
            <div className="flex h-full min-h-[190px] flex-col items-center justify-center px-4 py-6 text-center">
              <span className="grid size-12 place-items-center rounded-full bg-iris-soft text-iris ring-1 ring-accent-line">
                <Route className="size-5" aria-hidden />
              </span>
              <h3 className="mt-3 text-sm font-semibold text-ink">Ready when you are</h3>
              <p className="mt-1 max-w-xs text-xs leading-relaxed text-ink-2">Choose a task shape, then preview the route. Nothing is sent to a model, so no tokens are spent.</p>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

type ProbeFeedback =
  | { kind: 'queued' }
  | {
      kind: 'done';
      probedAt: string;
      accountCount: number;
      okCount: number;
      failedAccounts: QuotaProbeAccountDto[];
    };

export function QuotaDashboard() {
  const { state, refreshWorkspace, notify } = useWorkspace();
  const [now, setNow] = useState(Date.now());
  const [probing, setProbing] = useState(false);
  const [probeFeedback, setProbeFeedback] = useState<ProbeFeedback | null>(null);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);

  const runProbe = async () => {
    if (state.connectionMode !== 'live') return;
    setProbing(true);
    try {
      const result = await api.probeQuotaNow();
      if (isOfflineQueueReceipt(result)) {
        setProbeFeedback({ kind: 'queued' });
        notify('Offline — quota probe queued for replay after reconnect.', 'info');
        return;
      }
      const accounts = Array.isArray(result.accounts) ? result.accounts : [];
      const accountCount = typeof result.account_count === 'number' ? result.account_count : accounts.length;
      const okCount = typeof result.ok_count === 'number' ? result.ok_count : accounts.filter((a) => a.ok).length;
      const failedAccounts = accounts.filter((account) => !account.ok);
      setProbeFeedback({
        kind: 'done',
        probedAt: result.probed_at || new Date().toISOString(),
        accountCount,
        okCount,
        failedAccounts,
      });
      if (failedAccounts.length > 0) {
        notify(`Quota probe finished with ${failedAccounts.length} account failure(s).`, 'error');
      } else {
        notify(`Quota probe completed (${okCount}/${accountCount} accounts OK).`, 'success');
      }
      await refreshWorkspace();
    } catch (error) {
      const message = error instanceof Error ? error.message : 'Unable to probe quota';
      notify(`Unable to probe quota: ${message}`, 'error');
    } finally {
      setProbing(false);
    }
  };

  const providers = state.quotaLimits?.providers ?? [];
  const reservePct = state.quotaLimits?.global_human_reserve_pct ?? null;
  const effectiveReserves = new Set(providers.map((quota) => Math.round(effectiveReservePct(quota, reservePct) * 10) / 10));
  const legendReservePct = effectiveReserves.size === 1 ? [...effectiveReserves][0] : null;
  const measured = providers.filter((quota) => quota.status.trim().toLowerCase() !== 'unknown');
  const averageUse = measured.length ? measured.reduce((sum, quota) => sum + clampPct(quota.used_pct), 0) / measured.length : null;
  const costs = state.quotaCosts;
  const spanLastProvider = providers.length % 2 === 1;

  return (
    <Page>
      <PageHeader
        title="Quota & cost"
        subtitle="Subscription limits, reset times, and spend — with a slice kept back for your own chats."
        actions={
          <>
            <button
              type="button"
              disabled={probing || state.connectionMode !== 'live'}
              onClick={() => void runProbe()}
              className="cute-button h-9 max-md:min-h-10"
              title={state.connectionMode === 'live' ? 'Ask the daemon to measure every provider account now' : 'Needs a live daemon'}
              aria-describedby={state.connectionMode !== 'live' ? 'probe-quota-note' : undefined}
              aria-busy={probing}
            >
              <RefreshCw className={cx('size-4', probing && 'animate-spin')} aria-hidden />
              {probing ? 'Probing…' : 'Probe quota now'}
            </button>
            <Stat value={formatPct(averageUse)} label="average use" />
            {reservePct !== null && <Stat value={formatPct(reservePct)} label="human reserve" tone="accent" />}
          </>
        }
      >
        <div className="hint mt-2 max-w-3xl">
          {state.connectionMode === 'demo'
            ? 'Demo telemetry — provider accounts are illustrative, not measured live.'
            : `${providers.length} account limit${providers.length === 1 ? '' : 's'} reported.`}
        </div>
        {state.connectionMode !== 'live' && (
          <div id="probe-quota-note" className="mt-2 flex max-w-2xl items-start gap-2 rounded-lg bg-accent-soft px-2.5 py-2 text-xs leading-relaxed text-ink-2">
            <Info className="mt-0.5 size-3.5 shrink-0 text-accent" aria-hidden />
            <span><span className="font-semibold text-ink">Demo mode:</span> probing is disabled because only a live daemon can measure real provider accounts.</span>
          </div>
        )}
        {probeFeedback && (
          <div className="mt-2 flex flex-wrap items-center gap-1.5" aria-live="polite">
            {probeFeedback.kind === 'queued' && (
              <span className="chip" data-tone="warn">Probe queued offline — waiting for reconnect</span>
            )}
            {probeFeedback.kind === 'done' && (
              <>
                <span className="chip" data-tone="accent">Last probe {formatProbeTimestamp(probeFeedback.probedAt)}</span>
                <span
                  className="chip"
                  data-tone={probeFeedback.failedAccounts.length > 0 ? (probeFeedback.okCount > 0 ? 'warn' : 'bad') : probeFeedback.accountCount > 0 ? 'good' : 'warn'}
                >
                  {probeFeedback.accountCount > 0
                    ? `${probeFeedback.okCount}/${probeFeedback.accountCount} accounts OK`
                    : '0 accounts probed'}
                </span>
              </>
            )}
          </div>
        )}
        {probeFeedback?.kind === 'done' && probeFeedback.failedAccounts.length > 0 && (
          <div role="alert" className="mt-2.5 rounded-lg bg-warn-soft px-3 py-2 text-xs text-warn">
            <div className="font-semibold">Some accounts failed during the last quota probe:</div>
            <ul className="mt-1 list-inside list-disc text-ink-2">
              {probeFeedback.failedAccounts.map((account) => (
                <li key={account.account_id} className="break-words">
                  <span className="font-mono">{account.provider}</span> <span className="font-mono text-ink-3">({account.account_id})</span>: {account.error ?? 'probe failed'}
                </li>
              ))}
            </ul>
          </div>
        )}
      </PageHeader>

      <PanelError panel="quotaLimits" />
      {providers.length > 0 && <ReserveLegend reservePct={legendReservePct} />}
      {providers.length > 0 && (
        <div className="grid gap-3 xl:grid-cols-2">
          {providers.map((quota, index) => (
            <QuotaBar
              key={quota.account_id ?? quota.provider_id}
              quota={quota}
              now={now}
              globalReservePct={reservePct}
              className={spanLastProvider && index === providers.length - 1 ? 'xl:col-span-2' : undefined}
              wide={spanLastProvider && index === providers.length - 1}
            />
          ))}
        </div>
      )}
      {providers.length === 0 && !state.panelErrors.quotaLimits && (
        state.quotaLimits === null ? (
          <div className="card flex items-center gap-3 p-4 text-sm text-ink-2" aria-live="polite">
            <Loader2 className="size-4 animate-spin text-accent" aria-hidden />
            Measuring provider quota…
          </div>
        ) : (
          <EmptyState title="No quota telemetry yet" mascot="curious" mood="ROUTINE_CHECKING">
            Limits appear once the daemon has a provider account to measure.
          </EmptyState>
        )
      )}

      <SmartRouterSimulator />

      <section>
        <div className="mb-2.5 flex flex-wrap items-end justify-between gap-3">
          <div>
            <h2 className="section-title flex items-center gap-2"><Coins className="size-4 text-warn" aria-hidden /> Cost summary</h2>
            <div className="hint mt-0.5">Today, this month, token mix, and cost per provider.</div>
          </div>
          <div className="flex gap-2">
            <Stat value={formatUsd(costs?.total_usd_today)} label="today" />
            <Stat value={formatUsd(costs?.total_usd_month)} label="month" />
          </div>
        </div>
        <PanelError panel="quotaCosts" className="mb-3" />
        {costs && costs.by_provider.length > 0 && <SpendBreakdown costs={costs} />}
        {costs && costs.by_provider.length === 0 && (
          <div className="card flex items-center gap-3 p-4">
            <span className="grid size-10 shrink-0 place-items-center rounded-full bg-accent-soft text-accent">
              <Coins className="size-4" aria-hidden />
            </span>
            <div>
              <div className="text-[13px] font-semibold text-ink">No spend recorded yet</div>
              <div className="hint mt-0.5">Provider costs appear here once the ledger sees billable tokens this month.</div>
            </div>
          </div>
        )}
        {!costs && !state.panelErrors.quotaCosts && (
          <div className="card flex items-center gap-3 p-4 text-sm text-ink-2" aria-live="polite">
            <Loader2 className="size-4 animate-spin text-accent" aria-hidden />
            Loading the cost ledger…
          </div>
        )}
      </section>
    </Page>
  );
}
