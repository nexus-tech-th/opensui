import { useState, type FormEvent } from 'react';
import { ArrowRight, CheckCircle2, CircleAlert, CirclePlay, GitBranch, Layers3, PauseCircle, Plus, RefreshCw, ShieldCheck, Workflow } from 'lucide-react';
import { cx, hexToRgba, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { MissionSummaryDto, PlaybookSummaryDto } from '../../types/protocol';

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

const missionModes = [
  'CROSS_PLATFORM_PARITY_SYNC',
  'AUTONOMOUS_SDLC',
  'PR_WATCH',
  'REPO_MAINTENANCE',
  'ZERO_TOKEN_WATCH',
  'CUSTOM',
];

function statusIcon(status: LayerNode['status']) {
  if (status === 'complete') return <CheckCircle2 className="size-4 text-emerald-500" />;
  if (status === 'blocked') return <CircleAlert className="size-4 text-rose-500" />;
  if (status === 'waiting') return <PauseCircle className="size-4 text-slate-400" />;
  return <CirclePlay className="size-4 text-sky-500 animate-pulse-soft" />;
}

function missionColor(status: MissionSummaryDto['status']): string {
  if (status === 'COMPLETE') return '#34d399';
  if (status === 'FAILED' || status === 'BLOCKED_NEEDS_HUMAN') return '#fb7185';
  if (status === 'PAUSED') return '#94a3b8';
  if (status === 'VERIFYING' || status === 'REVIEWING') return '#8b5cf6';
  if (status === 'WATCHING') return '#63e6be';
  return '#38bdf8';
}

function missionLabel(status: MissionSummaryDto['status']): string {
  return status.toLowerCase().replaceAll('_', ' ');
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

function MissionCard({ mission }: { mission: MissionSummaryDto }) {
  const { pauseMission, resumeMission } = useWorkspace();
  const [busy, setBusy] = useState(false);
  const color = missionColor(mission.status);
  const paused = mission.status === 'PAUSED';
  const terminal = mission.status === 'COMPLETE' || mission.status === 'FAILED';

  const toggle = async () => {
    setBusy(true);
    try {
      if (paused) await resumeMission(mission.id);
      else await pauseMission(mission.id);
    } finally {
      setBusy(false);
    }
  };

  return (
    <article className="soft-card rounded-[1.6rem] p-4" style={{ borderColor: hexToRgba(color, 0.34) }}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="rounded-full px-2 py-0.5 text-[10px] font-black uppercase" style={{ background: hexToRgba(color, 0.15), color }}>
              {missionLabel(mission.status)}
            </span>
            <span className="rounded-full bg-white/60 px-2 py-0.5 font-mono text-[10px] font-black text-slate-500">{mission.mode}</span>
            <span className="text-[11px] font-bold text-slate-400">updated {timeAgo(mission.updated_at)}</span>
          </div>
          <h3 className="mt-1 truncate text-base font-black text-slate-900">{mission.title}</h3>
        </div>
        {!terminal && (
          <button
            type="button"
            disabled={busy}
            onClick={() => void toggle()}
            className={cx(
              'rounded-full px-3 py-2 text-xs font-black transition',
              paused ? 'cute-button' : 'border border-white/60 bg-white/60 text-slate-600 hover:bg-white/85',
            )}
          >
            {paused ? <CirclePlay className="mr-1 inline size-4" /> : <PauseCircle className="mr-1 inline size-4" />}
            {paused ? 'Resume' : 'Pause'}
          </button>
        )}
      </div>
      <div className="mt-4 h-3 overflow-hidden rounded-full bg-white/75 shadow-inner">
        <div className="h-full rounded-full transition-all" style={{ width: `${Math.min(100, Math.max(0, mission.progress_pct))}%`, background: `linear-gradient(90deg,${color},${hexToRgba(color, 0.66)})` }} />
      </div>
      <div className="mt-3 grid gap-2 text-xs font-bold text-slate-600 sm:grid-cols-4">
        <div className="rounded-2xl bg-white/55 px-2 py-1.5"><b className="text-sky-600">{mission.progress_pct}%</b> progress</div>
        <div className="rounded-2xl bg-white/55 px-2 py-1.5"><b className="text-sky-600">{mission.active_items}</b> active</div>
        <div className="rounded-2xl bg-white/55 px-2 py-1.5"><b className="text-emerald-600">{mission.completed_items}</b> complete</div>
        <div className="rounded-2xl bg-white/55 px-2 py-1.5"><b className={mission.blocked_items > 0 ? 'text-rose-500' : 'text-slate-500'}>{mission.blocked_items}</b> blocked</div>
      </div>
    </article>
  );
}

function NewMissionCard() {
  const { createMission } = useWorkspace();
  const [title, setTitle] = useState('');
  const [mode, setMode] = useState(missionModes[0]);
  const [repoPath, setRepoPath] = useState('/workspace/opensui-mobile');
  const [goal, setGoal] = useState('');
  const [busy, setBusy] = useState(false);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!title.trim()) return;
    setBusy(true);
    try {
      const created = await createMission({
        title: title.trim(),
        mode,
        repo_path: repoPath.trim() || undefined,
        goal: goal.trim() || undefined,
      });
      if (created) {
        setTitle('');
        setGoal('');
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <form onSubmit={(event) => void submit(event)} className="soft-card rounded-[1.6rem] p-4">
      <div className="flex items-center gap-2 text-sm font-black text-slate-900"><Plus className="size-4 text-sky-500" /> Start a new mission</div>
      <div className="mt-3 grid gap-3 md:grid-cols-[1.4fr_1fr]">
        <label className="text-xs font-black text-slate-600">Mission title
          <input value={title} onChange={(event) => setTitle(event.target.value)} placeholder="Port the settings parity slice" className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none focus:border-sky-300" />
        </label>
        <label className="text-xs font-black text-slate-600">Mode
          <select value={mode} onChange={(event) => setMode(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none focus:border-sky-300">
            {missionModes.map((item) => <option key={item} value={item}>{item}</option>)}
          </select>
        </label>
        <label className="text-xs font-black text-slate-600">Repo path <span className="font-bold text-slate-400">(optional)</span>
          <input value={repoPath} onChange={(event) => setRepoPath(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 font-mono text-xs outline-none focus:border-sky-300" />
        </label>
        <label className="text-xs font-black text-slate-600">Goal <span className="font-bold text-slate-400">(optional)</span>
          <input value={goal} onChange={(event) => setGoal(event.target.value)} placeholder="Evidence-backed outcome" className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none focus:border-sky-300" />
        </label>
      </div>
      <button type="submit" disabled={busy || !title.trim()} className="cute-button mt-4 rounded-full px-4 py-2 text-xs font-black">
        {busy ? 'Creating…' : 'Create mission'}
      </button>
    </form>
  );
}

export function MissionsView() {
  const { state } = useWorkspace();
  const missions = state.missions;
  const aggregateProgress = missions.length ? Math.round(missions.reduce((sum, mission) => sum + mission.progress_pct, 0) / missions.length) : 0;
  const activeItems = missions.reduce((sum, mission) => sum + mission.active_items, 0);
  const completedItems = missions.reduce((sum, mission) => sum + mission.completed_items, 0);
  const blockedItems = missions.reduce((sum, mission) => sum + mission.blocked_items, 0);

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-6xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <div className="flex items-center gap-2 text-2xl font-black text-slate-900"><Layers3 className="size-6 text-sky-500" /> Missions & Tasks</div>
              <p className="mt-1 max-w-2xl text-sm font-semibold text-slate-500">Live mission outcomes with bottom-up ordering, explicit file-pair ledgers, parallel worktree fan-out, and deterministic verification gates.</p>
            </div>
            <div className="rounded-3xl bg-sky-50 px-4 py-2 text-center">
              <div className="text-2xl font-black text-sky-600">{aggregateProgress}%</div>
              <div className="text-[10px] font-black text-sky-500 uppercase">average progress</div>
            </div>
          </div>
          <div className="mt-4 flex flex-wrap gap-2 text-[11px] font-black">
            <span className="rounded-full bg-sky-50 px-2 py-1 text-sky-700">{activeItems} active items</span>
            <span className="rounded-full bg-emerald-50 px-2 py-1 text-emerald-700">{completedItems} completed</span>
            <span className="rounded-full bg-rose-50 px-2 py-1 text-rose-700">{blockedItems} blocked</span>
            <span className="rounded-full bg-violet-50 px-2 py-1 text-violet-700">{state.connectionMode === 'live' ? 'live server missions' : 'offline demo missions'}</span>
          </div>
        </header>

        <div className="grid gap-4 xl:grid-cols-[390px_1fr]">
          <NewMissionCard />
          <section className="space-y-3">
            {missions.map((mission) => <MissionCard key={mission.id} mission={mission} />)}
            {missions.length === 0 && <div className="soft-card rounded-[1.6rem] p-6 text-center text-sm font-bold text-slate-500">No missions returned yet. Create the first tiny outcome above. 💧</div>}
          </section>
        </div>

        <section className="glass-panel rounded-[1.8rem] p-4">
          <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
            <div>
              <div className="text-lg font-black text-slate-900">iOS ➔ Android Parity Matrix Blueprint</div>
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

function PlaybookCard({ playbook }: { playbook: PlaybookSummaryDto }) {
  const color = playbook.is_valid ? '#34d399' : '#f59e0b';
  return (
    <article className="soft-card rounded-[1.6rem] p-4" style={{ borderColor: hexToRgba(color, 0.32) }}>
      <div className="flex flex-wrap items-center gap-2">
        <span className="rounded-full px-2 py-0.5 text-[10px] font-black uppercase" style={{ background: hexToRgba(color, 0.15), color }}>
          {playbook.is_valid ? 'valid dag' : 'needs repair'}
        </span>
        <span className="rounded-full bg-white/60 px-2 py-0.5 font-mono text-[10px] font-black text-slate-500">{playbook.slug}</span>
        <span className="text-[11px] font-bold text-slate-400">updated {timeAgo(playbook.updated_at)}</span>
      </div>
      <h3 className="mt-2 text-base font-black text-slate-900">{playbook.title}</h3>
      <p className="mt-1 text-sm leading-relaxed font-semibold text-slate-600">{playbook.description}</p>
      <div className="mt-3 inline-flex rounded-full bg-sky-50 px-3 py-1 text-xs font-black text-sky-700">{playbook.node_count} typed nodes</div>
    </article>
  );
}

function NewPlaybookCard() {
  const { createPlaybook } = useWorkspace();
  const [slug, setSlug] = useState('pr-review-splash');
  const [title, setTitle] = useState('PR Review Splash');
  const [markdown, setMarkdown] = useState('# PR Review Splash\n\n## Watch PR\n## Build Review Guide\n## Ask Human');
  const [busy, setBusy] = useState(false);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!slug.trim() || !title.trim() || !markdown.trim()) return;
    setBusy(true);
    try {
      await createPlaybook({ slug: slug.trim(), title: title.trim(), markdown });
    } finally {
      setBusy(false);
    }
  };

  return (
    <form onSubmit={(event) => void submit(event)} className="soft-card rounded-[1.6rem] p-4">
      <div className="flex items-center gap-2 text-sm font-black text-slate-900"><Plus className="size-4 text-violet-500" /> Create playbook</div>
      <div className="mt-3 grid gap-3 md:grid-cols-2">
        <label className="text-xs font-black text-slate-600">Slug
          <input value={slug} onChange={(event) => setSlug(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 font-mono text-xs outline-none focus:border-violet-300" />
        </label>
        <label className="text-xs font-black text-slate-600">Title
          <input value={title} onChange={(event) => setTitle(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none focus:border-violet-300" />
        </label>
      </div>
      <label className="mt-3 block text-xs font-black text-slate-600">Markdown workflow
        <textarea value={markdown} onChange={(event) => setMarkdown(event.target.value)} rows={4} className="mt-1 w-full resize-none rounded-2xl border border-white/60 bg-white/65 px-3 py-2 font-mono text-xs outline-none focus:border-violet-300" />
      </label>
      <button type="submit" disabled={busy || !slug.trim() || !title.trim() || !markdown.trim()} className="cute-button mt-3 rounded-full px-4 py-2 text-xs font-black">
        {busy ? 'Saving…' : 'Save playbook'}
      </button>
    </form>
  );
}

export function PlaybooksView() {
  const { state } = useWorkspace();
  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-5xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex items-center gap-2 text-2xl font-black text-slate-900"><Workflow className="size-6 text-violet-500" /> Playbook Runtime (PIR)</div>
          <p className="mt-1 max-w-2xl text-sm font-semibold text-slate-500">Typed DAG ports (<span className="font-mono">text/json/diff/report/file/ref</span>), loops, retries, parallel fan-out, human approval gates, per-node sandbox tiers, and deterministic checkpointed replay.</p>
        </header>

        <div className="grid gap-4 lg:grid-cols-[390px_1fr]">
          <NewPlaybookCard />
          <section className="space-y-3">
            {state.playbooks.map((playbook) => <PlaybookCard key={playbook.id} playbook={playbook} />)}
            {state.playbooks.length === 0 && <div className="soft-card rounded-[1.6rem] p-6 text-center text-sm font-bold text-slate-500">No playbooks yet — compile one from Markdown to begin.</div>}
          </section>
        </div>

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
