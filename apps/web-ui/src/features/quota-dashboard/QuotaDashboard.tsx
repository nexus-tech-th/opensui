import { useEffect, useMemo, useState } from 'react';
import { BatteryCharging, Clock3, Coins, Cpu, Gauge, HeartHandshake, TimerReset, Zap } from 'lucide-react';
import { formatCompactNumber, formatUsd, hexToRgba } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { QuotaProviderLimitDto, RouterDecisionDto } from '../../types/protocol';

const providerColors: Record<string, string> = {
  'claude-code': '#ff9f68',
  claude: '#ff9f68',
  codex: '#63e6be',
  gemini: '#b69cff',
  opencode: '#7dd3fc',
  'local-gpu': '#f9a8d4',
  local: '#f9a8d4',
};

function colorForProvider(providerId: string): string {
  return providerColors[providerId] ?? '#38bdf8';
}

function countdownReset(iso: string | null | undefined, now: number): string {
  if (!iso) return 'always on';
  const totalSeconds = Math.max(0, Math.floor((new Date(iso).getTime() - now) / 1000));
  if (totalSeconds === 0) return 'resetting now';
  const h = Math.floor(totalSeconds / 3600);
  const m = Math.floor((totalSeconds % 3600) / 60);
  const s = totalSeconds % 60;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m ${s}s`;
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
  const color = colorForProvider(quota.provider_id);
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
            <div className="text-xs font-bold text-slate-500">{quota.active_model}{quota.account_email ? ` · ${quota.account_email}` : ''}</div>
          </div>
        </div>
        <div className="text-right">
          <div className="text-xl font-black" style={{ color: mixColor(used) }}>{used}% used</div>
          <div className="text-xs font-bold text-slate-500">{quota.remaining_pct}% remaining</div>
        </div>
      </div>
      <div className="mt-4">
        <div className="relative h-5 overflow-hidden rounded-full bg-white/70 shadow-inner">
          <div className="absolute inset-y-0 left-0 rounded-l-full" style={{ width: `${autonomousUsed}%`, background: `linear-gradient(90deg, ${color}, ${hexToRgba(color, 0.72)})` }} />
          {reserveUsed > 0 && <div className="absolute inset-y-0 bg-rose-400/80" style={{ left: `${autonomousCap}%`, width: `${Math.min(reservePct, reserveUsed)}%` }} />}
          <div className="absolute inset-y-0 right-0 border-l-2 border-dashed border-white/90 bg-[repeating-linear-gradient(135deg,rgba(56,189,248,0.12)_0_7px,rgba(255,255,255,0.42)_7px_14px)]" style={{ width: `${reservePct}%` }} />
          <div className="absolute inset-y-0 w-0.5 bg-sky-700/50" style={{ left: `${autonomousCap}%` }} />
        </div>
        <div className="mt-1 flex justify-between text-[10px] font-black text-slate-400 uppercase">
          <span>autonomous budget {autonomousCap}%</span>
          <span className="text-sky-600">striped {reservePct}% human reserve</span>
        </div>
      </div>
      <div className="mt-4 grid gap-2 text-xs font-bold text-slate-600 sm:grid-cols-3">
        <div className="flex items-center gap-2 rounded-2xl bg-white/55 p-2"><Clock3 className="size-4 text-sky-500" />Reset in {countdownReset(quota.reset_at, now)}</div>
        <div className="flex items-center gap-2 rounded-2xl bg-white/55 p-2"><TimerReset className="size-4 text-violet-500" />{burnProjection(quota)}</div>
        <div className="flex items-center gap-2 rounded-2xl bg-white/55 p-2"><BatteryCharging className="size-4 text-emerald-500" />{quota.burn_rate_pct_per_hour.toFixed(1)}%/h burn</div>
      </div>
      <div className="mt-2 text-[11px] font-black uppercase" style={{ color: used >= autonomousCap ? '#e11d48' : used >= autonomousCap - 10 ? '#d97706' : '#059669' }}>
        status: {quota.status}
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

  const runPreview = async (kind = taskKind, tokens = promptTokens, reasoning = requireReasoning) => {
    setBusy(true);
    try {
      setDecision(await previewRoute({ task_kind: kind, prompt_tokens: tokens, require_reasoning: reasoning }));
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    void runPreview();
  }, []);

  return (
    <section className="glass-panel rounded-[1.8rem] p-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <div className="flex items-center gap-2 text-lg font-black text-slate-900"><Cpu className="size-5 text-violet-500" /> Smart Router Simulator</div>
          <div className="text-xs font-semibold text-slate-500">Preview the exact Wave 2 router decision shape before spending a single token.</div>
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
                {decision.fallback_chain.map((provider, index) => (
                  <span key={provider} className="rounded-full bg-white/70 px-2 py-1 text-[10px] font-black text-slate-500">fallback {index + 1}: {provider}</span>
                ))}
              </div>
              <div className="mt-4 rounded-2xl border border-dashed border-sky-300 bg-white/70 px-3 py-2 text-xs font-black text-sky-700">
                {decision.reserved_human_headroom_pct}% human headroom reserved — never consumed by autonomous routing.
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
  const reservePct = state.quotaLimits?.global_human_reserve_pct ?? 20;
  const weightedPool = useMemo(
    () => (providers.length ? Math.round(providers.reduce((sum, quota) => sum + quota.used_pct, 0) / providers.length) : 0),
    [providers],
  );
  const costs = state.quotaCosts;

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-5xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div>
              <div className="flex items-center gap-2 text-2xl font-black text-slate-900"><Gauge className="size-6 text-sky-500" /> Quota & Cost Studio</div>
              <p className="mt-1 max-w-2xl text-sm font-semibold text-slate-500">Zero-burn telemetry, pooled subscriptions, reset-aware projections, and a protected interactive reserve so autonomous work never steals your chat quota.</p>
            </div>
            <div className="rounded-3xl bg-sky-50 px-4 py-3 text-center">
              <div className="text-3xl font-black text-sky-600">{weightedPool}%</div>
              <div className="text-[10px] font-black text-sky-500 uppercase">weighted pooled use</div>
            </div>
          </div>
          <div className="mt-4 flex flex-wrap gap-2 text-[11px] font-black">
            <span className="rounded-full bg-emerald-50 px-3 py-1 text-emerald-700">Never burn quota to measure quota</span>
            <span className="rounded-full bg-sky-50 px-3 py-1 text-sky-700">{reservePct}% interactive human reserve enforced visually</span>
            <span className="rounded-full bg-violet-50 px-3 py-1 text-violet-700">{state.connectionMode === 'live' ? `${providers.length} live provider limits` : 'demo telemetry seeded locally'}</span>
          </div>
        </header>

        <div className="grid gap-4 lg:grid-cols-2">
          {providers.map((quota) => <QuotaBar key={quota.provider_id} quota={quota} now={now} />)}
        </div>
        {providers.length === 0 && <div className="soft-card rounded-[1.8rem] p-6 text-center text-sm font-bold text-slate-500">No quota providers returned yet. Start the daemon or refresh to hydrate live limits.</div>}

        <SmartRouterSimulator />

        <section className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <div className="flex items-center gap-2 text-lg font-black text-slate-900"><Coins className="size-5 text-amber-500" /> Cost Summary</div>
              <div className="text-xs font-semibold text-slate-500">Exact `/api/quota/costs` shape: today, month, token mix, and cost per provider.</div>
            </div>
            <div className="flex gap-2">
              <div className="rounded-2xl bg-amber-50 px-4 py-2 text-center"><div className="text-xl font-black text-amber-600">{formatUsd(costs?.total_usd_today ?? 0)}</div><div className="text-[10px] font-black text-amber-500 uppercase">today</div></div>
              <div className="rounded-2xl bg-emerald-50 px-4 py-2 text-center"><div className="text-xl font-black text-emerald-600">{formatUsd(costs?.total_usd_month ?? 0)}</div><div className="text-[10px] font-black text-emerald-500 uppercase">month</div></div>
            </div>
          </div>
          <div className="mt-4 grid gap-3 md:grid-cols-2 xl:grid-cols-4">
            {(costs?.by_provider ?? []).map((card) => {
              const color = colorForProvider(card.provider_id);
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
          {(costs?.by_provider.length ?? 0) === 0 && <div className="mt-4 rounded-3xl bg-white/45 p-5 text-center text-sm font-bold text-slate-500">No cost rows yet — subscription-only providers may honestly remain $0.</div>}
        </section>

        <section className="soft-card rounded-[1.8rem] p-4">
          <div className="flex items-start gap-3">
            <HeartHandshake className="mt-1 size-5 shrink-0 text-sky-500" />
            <div className="text-sm font-semibold text-slate-600">
              <b className="text-slate-800">Interactive reserve policy:</b> normal missions and background routines stop at {100 - reservePct}%; only human interactive turns and explicitly marked mission-critical work may use the striped final {reservePct}%. Deferrable bulk work is reset-aware and pauses when a refill is near.
            </div>
          </div>
        </section>
      </div>
    </div>
  );
}
