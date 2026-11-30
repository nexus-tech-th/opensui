import { useEffect, useState } from 'react';
import { BatteryCharging, Clock3, Coins, Cpu, HeartHandshake, RefreshCw, TimerReset } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { PanelError } from '../../components/ui/PanelError';
import { Page, PageHeader, Stat } from '../../components/ui/primitives';
import { api, isOfflineQueueReceipt } from '../../lib/api';
import { cx, formatCompactNumber, formatPct, formatUsd } from '../../lib/utils';
import { providerColor } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { QuotaProbeAccountDto, QuotaProviderLimitDto, RouterDecisionDto } from '../../types/protocol';
import { SpendBreakdown } from './SpendBreakdown';

function formatProbeTimestamp(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toISOString().replace('T', ' ').replace(/\.\d{3}Z$/, ' UTC');
}

function countdownReset(iso: string | null | undefined, now: number): string {
  if (!iso) return 'no reset reported';
  const totalSeconds = Math.max(0, Math.floor((new Date(iso).getTime() - now) / 1000));
  if (totalSeconds === 0) return 'resetting now';
  const h = Math.floor(totalSeconds / 3600);
  const m = Math.floor((totalSeconds % 3600) / 60);
  const s = totalSeconds % 60;
  if (h > 0) return `resets in ${h}h ${m}m`;
  return `resets in ${m}m ${s}s`;
}

function burnProjection(quota: QuotaProviderLimitDto): string {
  if (quota.burn_rate_pct_per_hour <= 0) return 'Burn projection stable';
  const autonomousCeiling = Math.max(0, 100 - (quota.effective_human_reserve_pct ?? quota.human_reserve_pct));
  const pointsLeft = Math.max(0, autonomousCeiling - quota.used_pct);
  if (pointsLeft === 0) return 'At autonomous ceiling — human reserve protected';
  const hours = pointsLeft / quota.burn_rate_pct_per_hour;
  if (hours < 1) return `Hits autonomous ceiling in ~${Math.max(1, Math.round(hours * 60))}m`;
  return `Hits autonomous ceiling in ~${hours.toFixed(1)}h`;
}

function QuotaBar({ quota, now }: { quota: QuotaProviderLimitDto; now: number }) {
  const color = providerColor(quota.provider_id);
  // The daemon reports `unknown` when it has never measured this account, so 0% would be a guess.
  const measured = quota.status !== 'unknown';
  const reservePct = Math.max(0, Math.min(100, quota.effective_human_reserve_pct ?? quota.human_reserve_pct));
  const autonomousCap = 100 - reservePct;
  const used = Math.max(0, Math.min(100, quota.used_pct));
  const autonomousUsed = Math.min(used, autonomousCap);
  const reserveUsed = Math.max(0, used - autonomousCap);
  const level = used >= autonomousCap ? 'bad' : used >= autonomousCap - 10 ? 'warn' : 'good';

  return (
    <div className="card p-4">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <span className="size-2.5 shrink-0 rounded-[3px]" style={{ background: color }} aria-hidden />
            <h2 className="truncate text-sm font-semibold text-ink">{quota.label}</h2>
            <span className="chip capitalize" data-tone={measured ? level : undefined}>
              {quota.status.replaceAll('_', ' ')}
            </span>
          </div>
          <div className="mt-1 font-mono text-[11px] break-words text-ink-3">
            {quota.active_model}
            {quota.account_email ? ` · ${quota.account_email}` : ''}
          </div>
        </div>
        <div className="shrink-0 text-right">
          {measured ? (
            <>
              <div className={cx('font-mono text-lg leading-tight font-semibold tabular-nums', level === 'bad' ? 'text-bad' : level === 'warn' ? 'text-warn' : 'text-ink')}>{formatPct(used)} used</div>
              <div className="font-mono text-[11px] text-ink-3 tabular-nums">{formatPct(quota.remaining_pct)} remaining</div>
            </>
          ) : (
            <div className="text-[13px] font-medium text-ink-3">not measured yet</div>
          )}
        </div>
      </div>
      <div className="mt-3.5">
        <div
          className="relative h-3 overflow-hidden rounded-full bg-sunken ring-1 ring-line ring-inset"
          role="progressbar"
          aria-label={`${quota.label} quota used`}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={measured ? Math.round(used) : undefined}
          aria-valuetext={measured ? `${formatPct(used)} used` : 'not measured yet'}
        >
          <div className="reserve-stripes absolute inset-y-0 right-0" style={{ width: `${reservePct}%` }} />
          <div className="absolute inset-y-0 left-0 rounded-full" style={{ width: `${autonomousUsed}%`, background: color }} />
          {reserveUsed > 0 && <div className="absolute inset-y-0 bg-[var(--bad-dot)]" style={{ left: `${autonomousCap}%`, width: `${Math.min(reservePct, reserveUsed)}%` }} />}
          <div className="absolute inset-y-0 w-0.5 bg-accent-bright" style={{ left: `${autonomousCap}%` }} />
        </div>
        <div className="mt-1.5 flex justify-between gap-2 text-[10.5px] font-medium tracking-[0.05em] text-ink-3 uppercase">
          <span>autonomous budget {formatPct(autonomousCap)}</span>
          <span className="text-right text-accent">striped {formatPct(reservePct)} human reserve</span>
        </div>
      </div>
      <dl className="mt-3 grid gap-x-4 gap-y-1.5 border-t border-line pt-3 text-xs text-ink-2 sm:grid-cols-[auto_1fr_auto]">
        <div className="flex items-center gap-1.5 tabular-nums">
          <Clock3 className="size-3.5 shrink-0 text-ink-3" />
          {countdownReset(quota.reset_at, now)}
        </div>
        <div className="flex items-center gap-1.5">
          <TimerReset className="size-3.5 shrink-0 text-ink-3" />
          {measured ? burnProjection(quota) : 'No projection yet'}
        </div>
        <div className="flex items-center gap-1.5 font-mono text-[11.5px] tabular-nums">
          <BatteryCharging className="size-3.5 shrink-0 text-ink-3" />
          {formatPct(quota.burn_rate_pct_per_hour)}/h burn
        </div>
      </dl>
    </div>
  );
}

function SmartRouterSimulator() {
  const { previewRoute, state } = useWorkspace();
  const [taskKind, setTaskKind] = useState('implementation');
  const [promptTokens, setPromptTokens] = useState(24_000);
  const [requireReasoning, setRequireReasoning] = useState(false);
  const [decision, setDecision] = useState<RouterDecisionDto | null>(null);
  const [busy, setBusy] = useState(false);

  const runPreview = async () => {
    setBusy(true);
    try {
      setDecision(await previewRoute({ task_kind: taskKind, prompt_tokens: promptTokens, require_reasoning: requireReasoning }));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="card p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 className="section-title flex items-center gap-2"><Cpu className="size-4 text-iris" /> Smart Router Simulator</h2>
          <div className="hint mt-0.5">See which provider the router would pick. Nothing is sent to a model.</div>
        </div>
        <span className="chip" data-tone="iris">{state.connectionMode === 'live' ? 'live route preview' : 'demo route preview'}</span>
      </div>
      <div className="mt-3 grid gap-3 lg:grid-cols-2">
        <div>
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="field-label">Task kind
              <select value={taskKind} onChange={(event) => setTaskKind(event.target.value)} className="field">
                {['implementation', 'review', 'research', 'verification', 'architecture', 'routine'].map((item) => <option key={item} value={item}>{item}</option>)}
              </select>
            </label>
            <label className="field-label">Prompt tokens
              <input type="number" min={0} step={1000} value={promptTokens} onChange={(event) => setPromptTokens(Number(event.target.value) || 0)} className="field font-mono tabular-nums" />
            </label>
          </div>
          <label className="mt-3 flex items-center gap-2 text-[13px] text-ink-2">
            <input type="checkbox" checked={requireReasoning} onChange={(event) => setRequireReasoning(event.target.checked)} className="size-4 accent-violet-600" />
            require deep reasoning
          </label>
          <button type="button" disabled={busy} onClick={() => void runPreview()} className="cute-button mt-3 max-md:min-h-10">
            {busy ? 'Routing…' : 'Preview smart route'}
          </button>
        </div>
        <div className="inset p-3.5">
          {decision ? (
            <div>
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="chip bg-surface! font-mono text-ink!">{decision.provider_id}</span>
                <span className="chip font-mono" data-tone="iris">{decision.model_id}</span>
              </div>
              <p className="mt-2.5 text-[13px] leading-relaxed text-ink-2">{decision.reason}</p>
              <div className="mt-2.5 flex flex-wrap gap-1.5">
                {(decision.fallback_chain ?? []).map((provider, index) => (
                  <span key={provider} className="chip font-mono text-[10.5px]!">fallback {index + 1}: {provider}</span>
                ))}
              </div>
              <div className="mt-3 border-t border-line pt-2.5 text-xs font-medium text-accent">
                {formatPct(decision.reserved_human_headroom_pct)} human headroom kept in reserve.
              </div>
            </div>
          ) : (
            <div className="hint grid h-full min-h-32 place-items-center">Route preview will appear here.</div>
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
  const measured = providers.filter((quota) => quota.status !== 'unknown');
  const averageUse = measured.length ? measured.reduce((sum, quota) => sum + quota.used_pct, 0) / measured.length : null;
  const costs = state.quotaCosts;

  return (
    <Page>
      <PageHeader
        title="Quota & Cost"
        subtitle="Subscription limits, reset times, and spend — with a slice kept back for your own chats."
        actions={
          <>
            <button
              type="button"
              disabled={probing || state.connectionMode !== 'live'}
              onClick={() => void runProbe()}
              className="cute-button h-9 max-md:min-h-10"
              title={state.connectionMode === 'live' ? 'Ask the daemon to measure every provider account now' : 'Needs a live daemon'}
              aria-busy={probing}
            >
              <RefreshCw className={cx('size-4', probing && 'animate-spin')} aria-hidden />
              {probing ? 'Probing…' : 'Probe Quota Now'}
            </button>
            {probeFeedback?.kind === 'queued' && (
              <span className="chip" data-tone="warn" aria-live="polite">Probe queued offline — waiting for reconnect</span>
            )}
            {probeFeedback?.kind === 'done' && (
              <>
                <span className="chip" data-tone="accent" aria-live="polite">Last probe {formatProbeTimestamp(probeFeedback.probedAt)}</span>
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
            <Stat value={formatPct(averageUse)} label="average use" />
            {reservePct !== null && <Stat value={formatPct(reservePct)} label="human reserve" tone="accent" />}
          </>
        }
      >
        <div className="hint mt-2">
          {state.connectionMode === 'demo' ? 'Demo telemetry.' : `${providers.length} account limit${providers.length === 1 ? '' : 's'} reported.`}
          {reservePct !== null && ` The striped end of each bar is the ${formatPct(reservePct)} reserve for your own turns.`}
        </div>
        {probeFeedback?.kind === 'done' && probeFeedback.failedAccounts.length > 0 && (
          <div role="alert" className="mt-2.5 rounded-lg bg-warn-soft px-3 py-2 text-xs text-warn">
            <div className="font-semibold">Some accounts failed during the last quota probe:</div>
            <ul className="mt-1 list-inside list-disc text-ink-2">
              {probeFeedback.failedAccounts.map((account) => (
                <li key={account.account_id}>
                  <span className="font-mono">{account.provider}</span> ({account.account_id}): {account.error ?? 'probe failed'}
                </li>
              ))}
            </ul>
          </div>
        )}
      </PageHeader>

      <PanelError panel="quotaLimits" />
      {providers.length > 0 && (
        <div className="grid gap-3 xl:grid-cols-2">
          {providers.map((quota) => <QuotaBar key={quota.account_id ?? quota.provider_id} quota={quota} now={now} />)}
        </div>
      )}
      {providers.length === 0 && !state.panelErrors.quotaLimits && (
        <EmptyState title="No quota telemetry yet" mascot="curious" mood="ROUTINE_CHECKING">
          Limits appear once the daemon has a provider account to measure.
        </EmptyState>
      )}

      <SmartRouterSimulator />

      <section>
        <div className="mb-2.5 flex flex-wrap items-end justify-between gap-3">
          <div>
            <h2 className="section-title flex items-center gap-2"><Coins className="size-4 text-warn" /> Cost Summary</h2>
            <div className="hint mt-0.5">Today, this month, token mix, and cost per provider.</div>
          </div>
          <div className="flex gap-2">
            <Stat value={formatUsd(costs?.total_usd_today)} label="today" />
            <Stat value={formatUsd(costs?.total_usd_month)} label="month" />
          </div>
        </div>
        <PanelError panel="quotaCosts" className="mb-3" />
        {costs && costs.by_provider.length > 0 && <div className="mb-3"><SpendBreakdown costs={costs} /></div>}
        {costs && costs.by_provider.length > 0 && (
          <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
            {costs.by_provider.map((card) => (
              <div key={card.provider_id} className="card p-3.5">
                <div className="flex items-center gap-2">
                  <span className="size-2.5 rounded-[3px]" style={{ background: providerColor(card.provider_id) }} aria-hidden />
                  <div className="truncate text-[13px] font-semibold text-ink">{card.provider_id}</div>
                </div>
                <div className="mt-2 font-mono text-[22px] leading-tight font-semibold text-ink tabular-nums">{formatUsd(card.cost_usd)}</div>
                <div className="mt-1.5 font-mono text-[11px] leading-5 text-ink-3 tabular-nums">
                  <div>in {formatCompactNumber(card.input_tokens)} · out {formatCompactNumber(card.output_tokens)}</div>
                  <div>cached {formatCompactNumber(card.cached_tokens)} tokens</div>
                </div>
              </div>
            ))}
          </div>
        )}
        {costs && costs.by_provider.length === 0 && <div className="card hint p-5 text-center">No spend recorded this month.</div>}
      </section>

      {reservePct !== null && (
        <p className="hint flex items-start gap-1.5">
          <HeartHandshake className="mt-0.5 size-3.5 shrink-0" />
          <span>
            <b className="font-semibold text-ink-2">Interactive reserve policy:</b> autonomous work is meant to stop at {formatPct(100 - reservePct)}, keeping the striped final {formatPct(reservePct)} for your own turns.
          </span>
        </p>
      )}
    </Page>
  );
}
