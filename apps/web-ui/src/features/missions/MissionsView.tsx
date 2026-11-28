import { useRef, useState, type FormEvent, type RefObject } from 'react';
import { ArrowRight, CheckCircle2, CircleAlert, CirclePlay, GitBranch, Layers3, PauseCircle, Plus, RefreshCw, ShieldCheck, Workflow } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { PanelError } from '../../components/ui/PanelError';
import { buildPlaybookMarkdown } from '../../lib/playbook-template';
import { cx, hexToRgba, slugify, timeAgo } from '../../lib/utils';
import {
  isAbsoluteWorkspacePath,
  isTerminalMissionStatus,
  MISSION_KIND_LABELS,
  missionKindLabel,
  missionStatusLabel,
} from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import { MISSION_KINDS, type MissionKind, type MissionSummaryDto, type PlaybookSummaryDto } from '../../types/protocol';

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

function missionColor(status: MissionSummaryDto['status']): string {
  if (status === 'COMPLETE') return '#059669';
  if (status === 'FAILED' || status === 'BLOCKED_NEEDS_HUMAN') return '#e11d48';
  if (status === 'PAUSED' || status === 'CANCELLED' || status === 'UNKNOWN') return '#64748b';
  if (status === 'VERIFYING' || status === 'REVIEWING' || status === 'REPLANNING') return '#7c3aed';
  if (status === 'WATCHING') return '#0d9488';
  return '#0284c7';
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
  const { state, pauseMission, resumeMission } = useWorkspace();
  const busy = Boolean(state.busy[`mission:${mission.id}`]);
  const color = missionColor(mission.status);
  const paused = mission.status === 'PAUSED';
  const terminal = isTerminalMissionStatus(mission.status);

  return (
    <article className="soft-card rounded-[1.6rem] p-4" style={{ borderColor: hexToRgba(color, 0.34) }} aria-label={mission.title}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="rounded-full px-2 py-0.5 text-[10px] font-black uppercase" style={{ background: hexToRgba(color, 0.15), color }}>
              {missionStatusLabel(mission.status)}
            </span>
            <span className="rounded-full bg-white/60 px-2 py-0.5 text-[10px] font-black text-slate-500" title={mission.mode}>{missionKindLabel(mission.mode)}</span>
            <span className="text-[11px] font-bold text-slate-400">updated {timeAgo(mission.updated_at)}</span>
          </div>
          <h3 className="mt-1 truncate text-base font-black text-slate-900">{mission.title}</h3>
        </div>
        {!terminal && (
          <button
            type="button"
            disabled={busy}
            onClick={() => void (paused ? resumeMission(mission.id) : pauseMission(mission.id))}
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

function NewMissionCard({ titleRef }: { titleRef: RefObject<HTMLInputElement | null> }) {
  const { state, createMission } = useWorkspace();
  const selectedPath = state.agents.find((agent) => agent.id === state.selectedAgentId)?.workspace_path ?? '';
  const [title, setTitle] = useState('');
  const [mode, setMode] = useState<MissionKind>('GREENFIELD_BUILD');
  // `null` follows the selected droplet's real workspace until the viewer types their own.
  const [typedPath, setTypedPath] = useState<string | null>(null);
  const [goal, setGoal] = useState('');
  const [busy, setBusy] = useState(false);
  const repoPath = typedPath ?? selectedPath;
  const knownPaths = Array.from(new Set(state.agents.map((agent) => agent.workspace_path).filter(Boolean)));
  const badPath = repoPath.trim().length > 0 && !isAbsoluteWorkspacePath(repoPath);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!title.trim() || badPath) return;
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
    <form onSubmit={(event) => void submit(event)} className="soft-card self-start rounded-[1.6rem] p-4">
      <h2 className="flex items-center gap-2 text-sm font-black text-slate-900"><Plus className="size-4 text-sky-500" /> Start a new mission</h2>
      <div className="mt-3 grid gap-3">
        <label className="text-xs font-black text-slate-600">Mission title
          <input ref={titleRef} value={title} onChange={(event) => setTitle(event.target.value)} placeholder="Port the settings parity slice" className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 focus:border-sky-300" />
        </label>
        <label className="text-xs font-black text-slate-600">Mode
          <select value={mode} onChange={(event) => setMode(event.target.value as MissionKind)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 focus:border-sky-300">
            {MISSION_KINDS.map((item) => <option key={item} value={item}>{MISSION_KIND_LABELS[item].label}</option>)}
          </select>
          <span className="mt-1 block text-[11px] font-bold text-slate-400">{MISSION_KIND_LABELS[mode].hint}</span>
        </label>
        <label className="text-xs font-black text-slate-600">Repo path <span className="font-bold text-slate-400">(optional)</span>
          <input value={repoPath} onChange={(event) => setTypedPath(event.target.value)} list="mission-repo-paths" placeholder="/absolute/path/to/repo" aria-invalid={badPath} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 font-mono text-xs focus:border-sky-300" />
          <datalist id="mission-repo-paths">
            {knownPaths.map((path) => <option key={path} value={path} />)}
          </datalist>
          {badPath && <span className="mt-1 block text-[11px] font-black text-rose-600">Use an absolute path.</span>}
        </label>
        <label className="text-xs font-black text-slate-600">Goal <span className="font-bold text-slate-400">(optional)</span>
          <input value={goal} onChange={(event) => setGoal(event.target.value)} placeholder="Evidence-backed outcome" className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 focus:border-sky-300" />
        </label>
      </div>
      <button type="submit" disabled={busy || !title.trim() || badPath} className="cute-button mt-4 rounded-full px-4 py-2 text-xs font-black">
        {busy ? 'Creating…' : 'Create mission'}
      </button>
    </form>
  );
}

/** Sample data for the offline demo. A live daemon has no parity-matrix endpoint, so it shows none. */
function DemoParityBlueprint() {
  return (
    <>
      <section className="glass-panel rounded-[1.8rem] p-4">
        <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 className="text-lg font-black text-slate-900">iOS ➔ Android Parity Matrix <span className="rounded-full bg-amber-100 px-2 py-0.5 text-[10px] text-amber-800 uppercase">demo sample</span></h2>
            <div className="text-xs font-bold text-slate-500">An illustration of bottom-up ordering. The numbers are not real.</div>
          </div>
        </div>
        <div className="flex flex-col gap-4 lg:flex-row lg:gap-9">
          {layers.map((node, index) => <LayerCard key={node.id} node={node} index={index} />)}
        </div>
      </section>
      <section className="grid gap-3 md:grid-cols-3">
        {[
          { icon: GitBranch, title: 'Parallel worktrees', text: 'Feature screens can fan out without sharing target paths.' },
          { icon: ShieldCheck, title: 'Verification evidence', text: 'A model’s claim alone should never mark an item verified.' },
          { icon: RefreshCw, title: 'Delta sync watcher', text: 'A cheap SHA check comes before any model call.' },
        ].map((item) => (
          <div key={item.title} className="soft-card rounded-3xl p-4">
            <item.icon className="size-5 text-sky-500" />
            <div className="mt-2 text-sm font-black text-slate-800">{item.title}</div>
            <div className="mt-1 text-xs font-semibold text-slate-500">{item.text}</div>
          </div>
        ))}
      </section>
    </>
  );
}

export function MissionsView() {
  const { state } = useWorkspace();
  const titleRef = useRef<HTMLInputElement>(null);
  const missions = state.missions;
  const aggregateProgress = missions.length ? Math.round(missions.reduce((sum, mission) => sum + mission.progress_pct, 0) / missions.length) : null;
  const activeItems = missions.reduce((sum, mission) => sum + mission.active_items, 0);
  const completedItems = missions.reduce((sum, mission) => sum + mission.completed_items, 0);
  const blockedItems = missions.reduce((sum, mission) => sum + mission.blocked_items, 0);

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-6xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <h1 className="flex items-center gap-2 text-2xl font-black text-slate-900"><Layers3 className="size-6 text-sky-500" /> Missions & Tasks</h1>
              <p className="mt-1 max-w-2xl text-sm font-semibold text-slate-500">Longer outcomes your droplets keep working toward, with progress you can pause at any time.</p>
            </div>
            <div className="rounded-3xl bg-sky-50 px-4 py-2 text-center">
              <div className="text-2xl font-black text-sky-600">{aggregateProgress === null ? '—' : `${aggregateProgress}%`}</div>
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

        <PanelError panel="missions" />
        <div className="grid gap-4 xl:grid-cols-[390px_1fr]">
          <NewMissionCard titleRef={titleRef} />
          <section className="space-y-3">
            {missions.map((mission) => <MissionCard key={mission.id} mission={mission} />)}
            {missions.length === 0 && !state.panelErrors.missions && (
              <EmptyState
                title="No missions yet"
                mascot="curious"
                mood="PLANNING"
                action={
                  <button type="button" onClick={() => titleRef.current?.focus()} className="cute-button rounded-full px-4 py-2 text-xs font-black">
                    Create your first mission
                  </button>
                }
              >
                Start with one tiny outcome. Your droplet will happily take it from there. 💧
              </EmptyState>
            )}
          </section>
        </div>

        {state.connectionMode === 'demo' && <DemoParityBlueprint />}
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

const DEFAULT_PLAYBOOK = { slug: 'pr-review-splash', title: 'PR Review Splash' };

function NewPlaybookCard({ slugRef }: { slugRef: RefObject<HTMLInputElement | null> }) {
  const { createPlaybook } = useWorkspace();
  const [slug, setSlug] = useState(DEFAULT_PLAYBOOK.slug);
  const [title, setTitle] = useState(DEFAULT_PLAYBOOK.title);
  // `null` keeps the generated template in step with slug and title until it is hand-edited.
  const [edited, setEdited] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const markdown = edited ?? buildPlaybookMarkdown(slugify(slug, DEFAULT_PLAYBOOK.slug), title.trim() || DEFAULT_PLAYBOOK.title);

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
    <form onSubmit={(event) => void submit(event)} className="soft-card self-start rounded-[1.6rem] p-4">
      <h2 className="flex items-center gap-2 text-sm font-black text-slate-900"><Plus className="size-4 text-violet-500" /> Create playbook</h2>
      <div className="mt-3 grid gap-3 sm:grid-cols-2">
        <label className="text-xs font-black text-slate-600">Slug
          <input ref={slugRef} value={slug} onChange={(event) => setSlug(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 font-mono text-xs focus:border-violet-300" />
        </label>
        <label className="text-xs font-black text-slate-600">Title
          <input value={title} onChange={(event) => setTitle(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 focus:border-violet-300" />
        </label>
      </div>
      <label className="mt-3 block text-xs font-black text-slate-600">PLAYBOOK.md
        <textarea value={markdown} onChange={(event) => setEdited(event.target.value)} rows={10} spellCheck={false} className="mt-1 w-full resize-y rounded-2xl border border-white/60 bg-white/65 px-3 py-2 font-mono text-[11px] leading-relaxed focus:border-violet-300" />
      </label>
      <p className="mt-1 text-[11px] font-bold text-slate-400">The workflow itself is the <span className="font-mono">json opensui-pir</span> block.</p>
      <div className="mt-3 flex flex-wrap gap-2">
        <button type="submit" disabled={busy || !slug.trim() || !title.trim() || !markdown.trim()} className="cute-button rounded-full px-4 py-2 text-xs font-black">
          {busy ? 'Saving…' : 'Save playbook'}
        </button>
        {edited !== null && (
          <button type="button" onClick={() => setEdited(null)} className="icon-button h-8 rounded-full px-3 text-xs font-black">
            Reset to template
          </button>
        )}
      </div>
    </form>
  );
}

export function PlaybooksView() {
  const { state } = useWorkspace();
  const slugRef = useRef<HTMLInputElement>(null);
  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-5xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <h1 className="flex items-center gap-2 text-2xl font-black text-slate-900"><Workflow className="size-6 text-violet-500" /> Playbook Runtime (PIR)</h1>
          <p className="mt-1 max-w-2xl text-sm font-semibold text-slate-500">Reusable workflows as typed graphs, with ports of type <span className="font-mono">text/json/diff/report/file/ref</span>. The daemon validates each one when you save it.</p>
        </header>

        <PanelError panel="playbooks" />
        <div className="grid gap-4 lg:grid-cols-[430px_1fr]">
          <NewPlaybookCard slugRef={slugRef} />
          <section className="space-y-3">
            {state.playbooks.map((playbook) => <PlaybookCard key={playbook.id} playbook={playbook} />)}
            {state.playbooks.length === 0 && !state.panelErrors.playbooks && (
              <EmptyState
                title="No playbooks yet"
                mascot="cozy"
                action={
                  <button type="button" onClick={() => slugRef.current?.focus()} className="cute-button rounded-full px-4 py-2 text-xs font-black">
                    Start from the template
                  </button>
                }
              >
                The starter playbook is ready on the form — name it and save.
              </EmptyState>
            )}
          </section>
        </div>

        {state.connectionMode === 'demo' && (
        <section className="glass-panel overflow-hidden rounded-[1.8rem] p-4">
          <h2 className="mb-3 text-sm font-black text-slate-800">Example pipeline <span className="rounded-full bg-amber-100 px-2 py-0.5 text-[10px] text-amber-800 uppercase">demo sample</span></h2>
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
            Retry loop: verify failure → self-heal worker (max 3) → verify again, then ask a human instead of looping forever.
          </div>
        </section>
        )}
      </div>
    </div>
  );
}
