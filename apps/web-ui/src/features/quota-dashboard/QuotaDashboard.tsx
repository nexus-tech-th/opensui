import { useEffect, useMemo, useState } from 'react';
import { BatteryCharging, Clock3, Coins, Gauge, HeartHandshake, TimerReset, Zap } from 'lucide-react';
import { cx, hexToRgba } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';

interface ProviderQuota {
  id: string;
  name: string;
  plan: string;
  color: string;
  used: number;
  resetMinutes: number;
  burnMinutes: number | null;
  pace: 'ahead' | 'on' | 'under';
  refill: string;
  pooledAccounts: number;
}

const quotas: ProviderQuota[] = [
  { id: 'claude', name: 'Claude', plan: 'Max pooled subscription', color: '#ff9f68', used: 64, resetMinutes: 118, burnMinutes: 42, pace: 'on', refill: '+18% in 24m', pooledAccounts: 2 },
  { id: 'codex', name: 'Codex', plan: 'Team workspace pool', color: '#63e6be', used: 48, resetMinutes: 264, burnMinutes: 96, pace: 'under', refill: '+22% in 51m', pooledAccounts: 1 },
  { id: 'gemini', name: 'Gemini', plan: 'AI Studio + CLI', color: '#b69cff', used: 37, resetMinutes: 421, burnMinutes: null, pace: 'under', refill: '+9% in 37m', pooledAccounts: 1 },
  { id: 'opencode', name: 'OpenCode', plan: 'BYO subscription', color: '#7dd3fc', used: 73, resetMinutes: 88, burnMinutes: 31, pace: 'ahead', refill: '+15% in 18m', pooledAccounts: 1 },
  { id: 'local-gpu', name: 'Local GPU', plan: 'Ollama / vLLM worker', color: '#f9a8d4', used: 22, resetMinutes: 0, burnMinutes: null, pace: 'under', refill: 'continuous', pooledAccounts: 1 },
];

const costCards = [
  { title: 'Login parity PR', cost: '$1.84', evidence: '42 tests + recording', color: '#34d399', tokens: '186k tokens' },
  { title: 'CI self-heal attempt', cost: '$0.37', evidence: 'stopped at retry ceiling', color: '#f59e0b', tokens: '41k tokens' },
  { title: 'Research fan-out', cost: '$0.92', evidence: '3 child summaries only', color: '#8b5cf6', tokens: '97k tokens' },
];

function countdown(minutes: number, now: number): string {
  if (minutes <= 0) return 'always on';
  const totalSeconds = Math.max(0, minutes * 60 - Math.floor(now / 1000) % 60);
  const h = Math.floor(totalSeconds / 3600);
  const m = Math.floor((totalSeconds % 3600) / 60);
  const s = totalSeconds % 60;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m ${s}s`;
}

function QuotaBar({ quota, now }: { quota: ProviderQuota; now: number }) {
  const autonomousUsed = Math.min(quota.used, 80);
  const reserveUsed = Math.max(0, quota.used - 80);
  return (
    <div className="soft-card rounded-[1.7rem] p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-center gap-3">
          <div className="grid size-11 place-items-center rounded-2xl text-white shadow-md" style={{ background: quota.color }}>
            <Gauge className="size-5" />
          </div>
          <div>
            <div className="text-base font-black text-slate-900">{quota.name}</div>
            <div className="text-xs font-bold text-slate-500">{quota.plan} · {quota.pooledAccounts} account{quota.pooledAccounts === 1 ? '' : 's'} pooled</div>
          </div>
        </div>
        <div className="text-right">
          <div className="text-xl font-black" style={{ color: mixColor(quota.used) }}>{quota.used}% used</div>
          <div className="text-xs font-bold text-slate-500">{100 - quota.used}% remaining</div>
        </div>
      </div>
      <div className="mt-4">
        <div className="relative h-5 overflow-hidden rounded-full bg-white/70 shadow-inner">
          <div className="absolute inset-y-0 left-0 rounded-l-full" style={{ width: `${autonomousUsed}%`, background: `linear-gradient(90deg, ${quota.color}, ${hexToRgba(quota.color, 0.72)})` }} />
          {reserveUsed > 0 && <div className="absolute inset-y-0 bg-rose-400/80" style={{ left: '80%', width: `${reserveUsed}%` }} />}
          <div className="absolute inset-y-0 right-0 w-[20%] border-l-2 border-dashed border-white/90 bg-[repeating-linear-gradient(135deg,rgba(56,189,248,0.12)_0_7px,rgba(255,255,255,0.42)_7px_14px)]" />
          <div className="absolute inset-y-0 left-[80%] w-0.5 bg-sky-700/50" />
        </div>
        <div className="mt-1 flex justify-between text-[10px] font-black text-slate-400 uppercase">
          <span>autonomous budget 80%</span>
          <span className="text-sky-600">striped 20% human reserve</span>
        </div>
      </div>
      <div className="mt-4 grid gap-2 text-xs font-bold text-slate-600 sm:grid-cols-3">
        <div className="flex items-center gap-2 rounded-2xl bg-white/55 p-2"><Clock3 className="size-4 text-sky-500" />Reset in {countdown(quota.resetMinutes, now)}</div>
        <div className="flex items-center gap-2 rounded-2xl bg-white/55 p-2"><TimerReset className="size-4 text-violet-500" />{quota.burnMinutes ? `Will hit limit in ~${quota.burnMinutes}m` : 'Burn projection stable'}</div>
        <div className="flex items-center gap-2 rounded-2xl bg-white/55 p-2"><BatteryCharging className="size-4 text-emerald-500" />{quota.refill}</div>
      </div>
      <div className="mt-2 text-[11px] font-black uppercase" style={{ color: quota.pace === 'ahead' ? '#e11d48' : quota.pace === 'under' ? '#059669' : '#0284c7' }}>
        pace: {quota.pace === 'ahead' ? 'ahead of window — throttle bulk work' : quota.pace === 'under' ? 'comfortably under pace' : 'on pace'}
      </div>
    </div>
  );
}

function mixColor(used: number): string {
  if (used >= 85) return '#e11d48';
  if (used >= 70) return '#d97706';
  return '#0891b2';
}

export function QuotaDashboard() {
  const { state } = useWorkspace();
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const weightedPool = useMemo(() => Math.round(quotas.reduce((sum, quota) => sum + quota.used, 0) / quotas.length), []);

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
            <span className="rounded-full bg-sky-50 px-3 py-1 text-sky-700">20% interactive human reserve enforced visually</span>
            <span className="rounded-full bg-violet-50 px-3 py-1 text-violet-700">{state.connectionMode === 'live' ? `${state.providers.length} provider capabilities detected` : 'demo telemetry seeded locally'}</span>
          </div>
        </header>
        <div className="grid gap-4 lg:grid-cols-2">
          {quotas.map((quota) => <QuotaBar key={quota.id} quota={quota} now={now} />)}
        </div>
        <section className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex items-center gap-2 text-lg font-black text-slate-900"><Coins className="size-5 text-amber-500" /> Cost-per-PR Scorecard</div>
          <div className="mt-4 grid gap-3 md:grid-cols-3">
            {costCards.map((card) => (
              <div key={card.title} className="rounded-3xl border bg-white/55 p-4" style={{ borderColor: hexToRgba(card.color, 0.28) }}>
                <div className="flex items-center justify-between gap-2">
                  <div className="text-sm font-black text-slate-800">{card.title}</div>
                  <Zap className="size-4" style={{ color: card.color }} />
                </div>
                <div className="mt-3 text-3xl font-black" style={{ color: card.color }}>{card.cost}</div>
                <div className="mt-1 text-xs font-bold text-slate-500">{card.tokens}</div>
                <div className="mt-3 rounded-2xl px-2 py-1 text-[11px] font-black" style={{ background: hexToRgba(card.color, 0.13), color: card.color }}>{card.evidence}</div>
              </div>
            ))}
          </div>
        </section>
        <section className="soft-card rounded-[1.8rem] p-4">
          <div className="flex items-start gap-3">
            <HeartHandshake className="mt-1 size-5 shrink-0 text-sky-500" />
            <div className="text-sm font-semibold text-slate-600">
              <b className="text-slate-800">Interactive reserve policy:</b> normal missions and background routines stop at 80%; only human interactive turns and explicitly marked mission-critical work may use the striped final 20%. Deferrable bulk work is reset-aware and pauses when a refill is near.
            </div>
          </div>
        </section>
      </div>
    </div>
  );
}
