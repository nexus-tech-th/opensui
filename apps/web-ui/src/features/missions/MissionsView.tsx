import { ArrowRight, CheckCircle2, CircleAlert, CirclePlay, GitBranch, Layers3, PauseCircle, RefreshCw, ShieldCheck, Workflow } from 'lucide-react';
import { cx, hexToRgba } from '../../lib/utils';

interface LayerNode {
  id: string;
  title: string;
  detail: string;
  status: 'complete' | 'active' | 'waiting' | 'blocked';
  progress: number;
  color: string;
  pairs: string[];
}

const layers: LayerNode[] = [
  {
    id: 'layer-0',
    title: 'Layer 0 · Scaffold',
    detail: 'Gradle, dependencies, theme tokens',
    status: 'complete',
    progress: 100,
    color: '#34d399',
    pairs: ['Theme.swift ↔ theme/tokens.kt', 'Package.swift ↔ build.gradle.kts'],
  },
  {
    id: 'layer-1',
    title: 'Layer 1 · Core Platform',
    detail: 'Networking, storage, auth session',
    status: 'active',
    progress: 82,
    color: '#38bdf8',
    pairs: ['APIClient.swift ↔ core/network/ApiClient.kt', 'Keychain.swift ↔ core/storage/SecureStore.kt'],
  },
  {
    id: 'layer-2',
    title: 'Layer 2 · Domain Models',
    detail: 'DTOs, repositories, mappers',
    status: 'active',
    progress: 67,
    color: '#8b5cf6',
    pairs: ['Models/Auth.swift ↔ domain/auth/Models.kt', 'Repositories.swift ↔ domain/repositories/'],
  },
  {
    id: 'layer-3',
    title: 'Layer 3 · Feature Screens',
    detail: 'Parallel worktree fan-out',
    status: 'active',
    progress: 41,
    color: '#f59e0b',
    pairs: ['LoginView.swift ↔ feature/auth/LoginScreen.kt', 'HomeView.swift ↔ feature/home/HomeScreen.kt'],
  },
  {
    id: 'layer-4',
    title: 'Layer 4 · Navigation + E2E',
    detail: 'Assembly, integration tests, release evidence',
    status: 'waiting',
    progress: 8,
    color: '#94a3b8',
    pairs: ['AppNavigation.swift ↔ navigation/AppNavGraph.kt', 'UITests ↔ androidTest/parity/'],
  },
];

const playbookNodes = [
  { id: 'watch', title: 'Zero-LLM Git Watcher', type: 'trigger', input: 'repo_ref', output: 'sha?', detail: '0 token when SHA unchanged', x: 'md:col-start-1', color: '#38bdf8' },
  { id: 'delta', title: 'Targeted Delta Mapper', type: 'pure rust', input: 'sha + diff', output: 'mission_items[]', detail: 'source_paths ledger match', x: 'md:col-start-2', color: '#63e6be' },
  { id: 'pack', title: 'Immutable Context Pack', type: 'knowledge', input: 'mission_items[]', output: 'context_pack', detail: 'wiki + symbols + recipes + rules', x: 'md:col-start-3', color: '#b69cff' },
  { id: 'fanout', title: 'Parallel Worktree Fan-out', type: 'delegate', input: 'context_pack', output: 'worker_results[]', detail: 'Claude × Codex × Gemini children', x: 'md:col-start-1', color: '#ff9f68' },
  { id: 'verify', title: 'Closed-loop Verify', type: 'control plane', input: 'worker_results[]', output: 'evidence_report', detail: 'tests + browser + emulator + review', x: 'md:col-start-2', color: '#34d399' },
  { id: 'human', title: 'Human Approval Gate', type: 'approval', input: 'evidence_report', output: 'approval|changes', detail: '60-second mobile guide', x: 'md:col-start-3', color: '#f9a8d4' },
];

function statusIcon(status: LayerNode['status']) {
  if (status === 'complete') return <CheckCircle2 className="size-4 text-emerald-500" />;
  if (status === 'blocked') return <CircleAlert className="size-4 text-rose-500" />;
  if (status === 'waiting') return <PauseCircle className="size-4 text-slate-400" />;
  return <CirclePlay className="size-4 text-sky-500 animate-pulse-soft" />;
}

function LayerCard({ node, index }: { node: LayerNode; index: number }) {
  return (
    <div className="relative min-w-64 flex-1">
      {index < layers.length - 1 && (
        <div className="absolute top-1/2 -right-5 z-10 hidden -translate-y-1/2 text-sky-400 lg:block">
          <ArrowRight className="size-5" />
        </div>
      )}
      <div className="soft-card h-full rounded-3xl p-4" style={{ borderColor: hexToRgba(node.color, 0.32) }}>
        <div className="flex items-center justify-between gap-2">
          <div className="text-sm font-black text-slate-800">{node.title}</div>
          {statusIcon(node.status)}
        </div>
        <div className="mt-1 text-xs font-bold text-slate-500">{node.detail}</div>
        <div className="mt-4 h-3 overflow-hidden rounded-full bg-white/75 shadow-inner">
          <div className="h-full rounded-full transition-all" style={{ width: `${node.progress}%`, background: `linear-gradient(90deg,${node.color},${hexToRgba(node.color, 0.68)})` }} />
        </div>
        <div className="mt-1 text-right text-xs font-black" style={{ color: node.color }}>{node.progress}%</div>
        <div className="mt-3 space-y-1.5">
          {node.pairs.map((pair) => (
            <div key={pair} className="rounded-xl bg-white/55 px-2 py-1 font-mono text-[10px] font-bold text-slate-500">{pair}</div>
          ))}
        </div>
      </div>
    </div>
  );
}

export function MissionsView() {
  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-6xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <div className="flex items-center gap-2 text-2xl font-black text-slate-900"><Layers3 className="size-6 text-sky-500" /> Missions & Tasks</div>
              <p className="mt-1 max-w-2xl text-sm font-semibold text-slate-500">Flagship <b>iOS ➔ Android Parity Matrix</b> with bottom-up 5-layer ordering, explicit file-pair ledger, parallel worktree fan-out, and deterministic verification gates.</p>
            </div>
            <div className="rounded-3xl bg-sky-50 px-4 py-2 text-center">
              <div className="text-2xl font-black text-sky-600">58%</div>
              <div className="text-[10px] font-black text-sky-500 uppercase">mission progress</div>
            </div>
          </div>
        </header>
        <section className="glass-panel rounded-[1.8rem] p-4">
          <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
            <div>
              <div className="text-lg font-black text-slate-900">iOS ➔ Android Parity Matrix</div>
              <div className="text-xs font-bold text-slate-500">Layer 0–2 must stabilize before feature-screen parallel fan-out.</div>
            </div>
            <div className="flex gap-2 text-[11px] font-black">
              <span className="rounded-full bg-emerald-50 px-2 py-1 text-emerald-700">27 complete</span>
              <span className="rounded-full bg-sky-50 px-2 py-1 text-sky-700">12 active</span>
              <span className="rounded-full bg-amber-50 px-2 py-1 text-amber-700">4 waiting</span>
            </div>
          </div>
          <div className="flex flex-col gap-4 lg:flex-row lg:gap-9">
            {layers.map((node, index) => <LayerCard key={node.id} node={node} index={index} />)}
          </div>
        </section>
        <section className="grid gap-3 md:grid-cols-3">
          {[
            { icon: GitBranch, title: 'Parallel worktrees', text: 'Layer 3 screens fan out without stepping on target paths.' },
            { icon: ShieldCheck, title: 'Verification evidence', text: 'No item becomes verified from a model claim alone.' },
            { icon: RefreshCw, title: 'Delta sync watcher', text: 'Zero-LLM SHA pre-check, targeted diff prompts only.' },
          ].map((item) => (
            <div key={item.title} className="soft-card rounded-3xl p-4">
              <item.icon className="size-5 text-sky-500" />
              <div className="mt-2 text-sm font-black text-slate-800">{item.title}</div>
              <div className="mt-1 text-xs font-semibold text-slate-500">{item.text}</div>
            </div>
          ))}
        </section>
      </div>
    </div>
  );
}

export function PlaybooksView() {
  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-5xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex items-center gap-2 text-2xl font-black text-slate-900"><Workflow className="size-6 text-violet-500" /> Playbook Runtime (PIR)</div>
          <p className="mt-1 max-w-2xl text-sm font-semibold text-slate-500">Typed DAG ports (<span className="font-mono">text/json/diff/report/file/ref</span>), loops, retries, parallel fan-out, human approval gates, per-node sandbox tiers, and deterministic checkpointed replay.</p>
        </header>
        <section className="glass-panel overflow-hidden rounded-[1.8rem] p-4">
          <div className="grid gap-4 md:grid-cols-3">
            {playbookNodes.map((node, index) => (
              <div key={node.id} className={cx('relative', node.x)}>
                {index % 3 !== 2 && <ArrowRight className="absolute top-1/2 -right-4 z-10 hidden -translate-y-1/2 text-sky-400 md:block" />}
                <div className="soft-card h-full rounded-3xl p-4" style={{ borderColor: hexToRgba(node.color, 0.34) }}>
                  <div className="flex items-center justify-between gap-2">
                    <span className="rounded-full px-2 py-0.5 text-[10px] font-black uppercase" style={{ background: hexToRgba(node.color, 0.15), color: node.color }}>{node.type}</span>
                    <span className="font-mono text-[10px] font-black text-slate-400">#{index + 1}</span>
                  </div>
                  <div className="mt-2 text-sm font-black text-slate-800">{node.title}</div>
                  <div className="mt-1 text-xs font-semibold text-slate-500">{node.detail}</div>
                  <div className="mt-4 grid gap-2 font-mono text-[10px] font-bold">
                    <div className="rounded-xl bg-white/60 px-2 py-1 text-sky-700">in: {node.input}</div>
                    <div className="rounded-xl bg-white/60 px-2 py-1 text-emerald-700">out: {node.output}</div>
                  </div>
                </div>
              </div>
            ))}
          </div>
          <div className="mt-5 rounded-3xl border border-dashed border-sky-200 bg-sky-50/50 p-3 text-xs font-bold text-slate-600">
            Retry loop: verify failure → self-heal worker (max 3) → verify again; deterministic stuck escalation raises a Needs You card instead of burning quota forever.
          </div>
        </section>
      </div>
    </div>
  );
}
