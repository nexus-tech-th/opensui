import { useEffect, useState } from 'react';
import { BatteryCharging, Clock3, Coins, Cpu, Gauge, HeartHandshake, TimerReset, Zap } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { PanelError } from '../../components/ui/PanelError';
import { formatCompactNumber, formatPct, formatUsd, hexToRgba } from '../../lib/utils';
import { providerColor } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { QuotaProviderLimitDto, RouterDecisionDto } from '../../types/protocol';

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

function mixColor(used: number): string {
  if (used >= 85) return '#e11d48';
  if (used >= 70) return '#d97706';
  return '#0891b2';
}

function burnProjection(quota: QuotaProviderLimitDto): string {
  if (quota.burn_rate_pct_per_hour <= 0) return 'Burn projection stable';
  const autonomousCeiling = Math.max(0, 100 - quota.human_reserve_pct);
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
  const reservePct = Math.max(0, Math.min(100, quota.human_reserve_pct));
  const autonomousCap = 100 - reservePct;
  const used = Math.max(0, Math.min(100, quota.used_pct));
  const autonomousUsed = Math.min(used, autonomousCap);
  const reserveUsed = Math.max(0, used - autonomousCap);

  return (
    <div className="soft-card rounded-[1.7rem] p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-center gap-3">
          <div className="grid size-11 place-items-center rounded-2xl text-white shadow-md" style={{ background: color }}>
            <Gauge className="size-5" />
          </div>
          <div>
            <div className="text-base font-black text-slate-900">{quota.label}</div>
            <div className="text-xs font-bold break-all text-slate-500">{quota.active_model}{quota.account_email ? ` · ${quota.account_email}` : ''}</div>
          </div>
        </div>
        <div className="text-right">
          {measured ? (
            <>
              <div className="text-xl font-black" style={{ color: mixColor(used) }}>{formatPct(used)} used</div>
              <div className="text-xs font-bold text-slate-500">{formatPct(quota.remaining_pct)} remaining</div>
            </>
          ) : (
            <div className="text-sm font-black text-slate-500">not measured yet</div>
          )}
        </div>
      </div>
      <div className="mt-4">
        <div
          className="relative h-5 overflow-hidden rounded-full bg-white/70 shadow-inner"
          role="progressbar"
          aria-label={`${quota.label} quota used`}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={measured ? Math.round(used) : undefined}
          aria-valuetext={measured ? `${formatPct(used)} used` : 'not measured yet'}
        >
          <div className="absolute inset-y-0 left-0 rounded-l-full" style={{ width: `${autonomousUsed}%`, background: `linear-gradient(90deg, ${color}, ${hexToRgba(color, 0.72)})` }} />
          {reserveUsed > 0 && <div className="absolute inset-y-0 bg-rose-400/80" style={{ left: `${autonomousCap}%`, width: `${Math.min(reservePct, reserveUsed)}%` }} />}
          <div className="absolute inset-y-0 right-0 border-l-2 border-dashed border-white/90 bg-[repeating-linear-gradient(135deg,rgba(56,189,248,0.12)_0_7px,rgba(255,255,255,0.42)_7px_14px)]" style={{ width: `${reservePct}%` }} />
          <div className="absolute inset-y-0 w-0.5 bg-sky-700/50" style={{ left: `${autonomousCap}%` }} />
        </div>
        <div className="mt-1 flex justify-between text-[10px] font-black text-slate-400 uppercase">
          <span>autonomous budget {formatPct(autonomousCap)}</span>
          <span className="text-sky-600">striped {formatPct(reservePct)} human reserve</span>
        </div>
      </div>
      <div className="mt-4 grid gap-2 text-xs font-bold text-slate-600 sm:grid-cols-3">
        <div className="flex items-center gap-2 rounded-2xl bg-white/55 p-2"><Clock3 className="size-4 shrink-0 text-sky-500" />{countdownReset(quota.reset_at, now)}</div>
        <div className="flex items-center gap-2 rounded-2xl bg-white/55 p-2"><TimerReset className="size-4 shrink-0 text-violet-500" />{measured ? burnProjection(quota) : 'No projection yet'}</div>
        <div className="flex items-center gap-2 rounded-2xl bg-white/55 p-2"><BatteryCharging className="size-4 shrink-0 text-emerald-500" />{formatPct(quota.burn_rate_pct_per_hour)}/h burn</div>
      </div>
      <div className="mt-2 text-[11px] font-black uppercase" style={{ color: used >= autonomousCap ? '#e11d48' : used >= autonomousCap - 10 ? '#d97706' : '#059669' }}>
        status: {quota.status.replaceAll('_', ' ')}
      </div>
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
    <section className="glass-panel rounded-[1.8rem] p-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <div className="flex items-center gap-2 text-lg font-black text-slate-900"><Cpu className="size-5 text-violet-500" /> Smart Router Simulator</div>
          <div className="text-xs font-semibold text-slate-500">See which provider the router would pick. Nothing is sent to a model.</div>
        </div>
        <span className="rounded-full bg-violet-50 px-3 py-1 text-xs font-black text-violet-700">{state.connectionMode === 'live' ? 'live route preview' : 'demo route preview'}</span>
      </div>
      <div className="mt-4 grid gap-3 lg:grid-cols-[1fr_1fr]">
        <div className="rounded-3xl border border-violet-100 bg-white/55 p-4">
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="text-xs font-black text-slate-600">Task kind
              <select value={taskKind} onChange={(event) => setTaskKind(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/70 px-3 py-2 outline-none focus:border-violet-300">
                {['implementation', 'review', 'research', 'verification', 'architecture', 'routine'].map((item) => <option key={item} value={item}>{item}</option>)}
              </select>
            </label>
            <label className="text-xs font-black text-slate-600">Prompt tokens
              <input type="number" min={0} step={1000} value={promptTokens} onChange={(event) => setPromptTokens(Number(event.target.value) || 0)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/70 px-3 py-2 outline-none focus:border-violet-300" />
            </label>
          </div>
          <label className="mt-3 flex items-center gap-2 rounded-2xl bg-white/55 px-3 py-2 text-xs font-black text-slate-600">
            <input type="checkbox" checked={requireReasoning} onChange={(event) => setRequireReasoning(event.target.checked)} className="size-4 accent-violet-500" />
            require deep reasoning
          </label>
          <button type="button" disabled={busy} onClick={() => void runPreview()} className="cute-button mt-4 rounded-full px-4 py-2 text-xs font-black">
            {busy ? 'Routing…' : 'Preview smart route'}
          </button>
        </div>
        <div className="rounded-3xl border border-sky-100 bg-sky-50/55 p-4">
          {decision ? (
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <span className="rounded-full bg-white px-3 py-1 text-sm font-black text-sky-700 shadow-sm">{decision.provider_id}</span>
                <span className="rounded-full bg-violet-100 px-3 py-1 text-sm font-black text-violet-700">{decision.model_id}</span>
              </div>
              <p className="mt-3 text-sm leading-relaxed font-semibold text-slate-600">{decision.reason}</p>
              <div className="mt-3 flex flex-wrap gap-1.5">
                {(decision.fallback_chain ?? []).map((provider, index) => (
                  <span key={provider} className="rounded-full bg-white/70 px-2 py-1 text-[10px] font-black text-slate-500">fallback {index + 1}: {provider}</span>
                ))}
              </div>
              <div className="mt-4 rounded-2xl border border-dashed border-sky-300 bg-white/70 px-3 py-2 text-xs font-black text-sky-700">
                {formatPct(decision.reserved_human_headroom_pct)} human headroom kept in reserve.
              </div>
            </div>
          ) : (
            <div className="grid h-full min-h-44 place-items-center text-sm font-bold text-slate-500">Route preview will appear here.</div>
          )}
        </div>
      </div>
    </section>
  );
}

export function QuotaDashboard() {
  const { state } = useWorkspace();
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);

  const providers = state.quotaLimits?.providers ?? [];
  const reservePct = state.quotaLimits?.global_human_reserve_pct ?? null;
  const measured = providers.filter((quota) => quota.status !== 'unknown');
  const averageUse = measured.length ? measured.reduce((sum, quota) => sum + quota.used_pct, 0) / measured.length : null;
  const costs = state.quotaCosts;

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-5xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div>
              <h1 className="flex items-center gap-2 text-2xl font-black text-slate-900"><Gauge className="size-6 text-sky-500" /> Quota & Cost Studio</h1>
              <p className="mt-1 max-w-2xl text-sm font-semibold text-slate-500">Subscription limits, reset times, and spend — with a slice kept back for your own chats.</p>
            </div>
            <div className="rounded-3xl bg-sky-50 px-4 py-3 text-center">
              <div className="text-3xl font-black text-sky-600">{formatPct(averageUse)}</div>
              <div className="text-[10px] font-black text-sky-500 uppercase">average use</div>
            </div>
          </div>
          <div className="mt-4 flex flex-wrap gap-2 text-[11px] font-black">
            {reservePct !== null && <span className="rounded-full bg-sky-50 px-3 py-1 text-sky-700">{formatPct(reservePct)} human reserve (striped)</span>}
            <span className="rounded-full bg-violet-50 px-3 py-1 text-violet-700">
              {state.connectionMode === 'demo' ? 'demo telemetry' : `${providers.length} account limit${providers.length === 1 ? '' : 's'} reported`}
            </span>
          </div>
        </header>

        <PanelError panel="quotaLimits" />
        <div className="grid gap-4 lg:grid-cols-2">
          {providers.map((quota) => <QuotaBar key={quota.account_id ?? quota.provider_id} quota={quota} now={now} />)}
        </div>
        {providers.length === 0 && !state.panelErrors.quotaLimits && (
          <EmptyState title="No quota telemetry yet" mascot="curious" mood="ROUTINE_CHECKING">
            Limits appear once the daemon has a provider account to measure.
          </EmptyState>
        )}

        <SmartRouterSimulator />

        <section className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <h2 className="flex items-center gap-2 text-lg font-black text-slate-900"><Coins className="size-5 text-amber-500" /> Cost Summary</h2>
              <div className="text-xs font-semibold text-slate-500">Today, this month, token mix, and cost per provider.</div>
            </div>
            <div className="flex gap-2">
              <div className="rounded-2xl bg-amber-50 px-4 py-2 text-center"><div className="text-xl font-black text-amber-600">{formatUsd(costs?.total_usd_today)}</div><div className="text-[10px] font-black text-amber-500 uppercase">today</div></div>
              <div className="rounded-2xl bg-emerald-50 px-4 py-2 text-center"><div className="text-xl font-black text-emerald-600">{formatUsd(costs?.total_usd_month)}</div><div className="text-[10px] font-black text-emerald-500 uppercase">month</div></div>
            </div>
          </div>
          <PanelError panel="quotaCosts" className="mt-3" />
          <div className="mt-4 grid gap-3 md:grid-cols-2 xl:grid-cols-4">
            {(costs?.by_provider ?? []).map((card) => {
              const color = providerColor(card.provider_id);
              return (
                <div key={card.provider_id} className="rounded-3xl border bg-white/55 p-4" style={{ borderColor: hexToRgba(color, 0.28) }}>
                  <div className="flex items-center justify-between gap-2">
                    <div className="text-sm font-black text-slate-800">{card.provider_id}</div>
                    <Zap className="size-4" style={{ color }} />
                  </div>
                  <div className="mt-3 text-3xl font-black" style={{ color }}>{formatUsd(card.cost_usd)}</div>
                  <div className="mt-2 grid gap-1 text-[11px] font-bold text-slate-500">
                    <span>in {formatCompactNumber(card.input_tokens)} · out {formatCompactNumber(card.output_tokens)}</span>
                    <span>cached {formatCompactNumber(card.cached_tokens)} tokens</span>
                  </div>
                </div>
              );
            })}
          </div>
          {costs && costs.by_provider.length === 0 && <div className="mt-4 rounded-3xl bg-white/45 p-5 text-center text-sm font-bold text-slate-500">No spend recorded this month.</div>}
        </section>

        {reservePct !== null && (
          <section className="soft-card rounded-[1.8rem] p-4">
            <div className="flex items-start gap-3">
              <HeartHandshake className="mt-1 size-5 shrink-0 text-sky-500" />
              <div className="text-sm font-semibold text-slate-600">
                <b className="text-slate-800">Interactive reserve policy:</b> autonomous work is meant to stop at {formatPct(100 - reservePct)}, keeping the striped final {formatPct(reservePct)} for your own turns.
              </div>
            </div>
          </section>
        )}
      </div>
    </div>
  );
}
