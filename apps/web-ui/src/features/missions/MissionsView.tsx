import { useEffect, useRef, useState, type FormEvent, type ReactNode, type RefObject } from 'react';
import { CheckCircle2, CircleAlert, CirclePlay, PauseCircle, Plus, RotateCw } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { PanelError } from '../../components/ui/PanelError';
import { Page, PageHeader, Stat } from '../../components/ui/primitives';
import { buildPlaybookMarkdown } from '../../lib/playbook-template';
import type { Tone } from '../../lib/status';
import { cx, slugify, timeAgo } from '../../lib/utils';
import {
  isAbsoluteWorkspacePath,
  isTerminalMissionStatus,
  MISSION_KIND_LABELS,
  missionKindLabel,
  missionStatusLabel,
} from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import { MISSION_KINDS, type MissionKind, type MissionSummaryDto, type PlaybookSummaryDto } from '../../types/protocol';
import { HumanTakeoverBanner } from './HumanTakeoverBanner';
import { LiveMissionInspector } from './MissionDagPanel';
import { MissionProgressBar } from './MissionProgressBar';
import { PlaybookRunner } from './PlaybookRunner';

interface LayerNode {
  id: string;
  title: string;
  detail: string;
  status: 'complete' | 'active' | 'waiting' | 'blocked';
  progress: number;
  pairs: string[];
}

const layers: LayerNode[] = [
  {
    id: 'layer-0',
    title: 'Layer 0 · Scaffold',
    detail: 'Gradle, dependencies, theme tokens',
    status: 'complete',
    progress: 100,
    pairs: ['Theme.swift ↔ theme/tokens.kt', 'Package.swift ↔ build.gradle.kts'],
  },
  {
    id: 'layer-1',
    title: 'Layer 1 · Core Platform',
    detail: 'Networking, storage, auth session',
    status: 'active',
    progress: 82,
    pairs: ['APIClient.swift ↔ core/network/ApiClient.kt', 'Keychain.swift ↔ core/storage/SecureStore.kt'],
  },
  {
    id: 'layer-2',
    title: 'Layer 2 · Domain Models',
    detail: 'DTOs, repositories, mappers',
    status: 'active',
    progress: 67,
    pairs: ['Models/Auth.swift ↔ domain/auth/Models.kt', 'Repositories.swift ↔ domain/repositories/'],
  },
  {
    id: 'layer-3',
    title: 'Layer 3 · Feature Screens',
    detail: 'Parallel worktree fan-out',
    status: 'active',
    progress: 41,
    pairs: ['LoginView.swift ↔ feature/auth/LoginScreen.kt', 'HomeView.swift ↔ feature/home/HomeScreen.kt'],
  },
  {
    id: 'layer-4',
    title: 'Layer 4 · Navigation + E2E',
    detail: 'Assembly, integration tests, release evidence',
    status: 'waiting',
    progress: 8,
    pairs: ['AppNavigation.swift ↔ navigation/AppNavGraph.kt', 'UITests ↔ androidTest/parity/'],
  },
];

const playbookNodes = [
  { id: 'watch', title: 'Zero-LLM Git Watcher', type: 'trigger', input: 'repo_ref', output: 'sha?', detail: '0 token when SHA unchanged' },
  { id: 'delta', title: 'Targeted Delta Mapper', type: 'pure rust', input: 'sha + diff', output: 'mission_items[]', detail: 'source_paths ledger match' },
  { id: 'pack', title: 'Immutable Context Pack', type: 'knowledge', input: 'mission_items[]', output: 'context_pack', detail: 'wiki + symbols + recipes + rules' },
  { id: 'fanout', title: 'Parallel Worktree Fan-out', type: 'delegate', input: 'context_pack', output: 'worker_results[]', detail: 'Claude × Codex × Gemini children' },
  { id: 'verify', title: 'Closed-loop Verify', type: 'control plane', input: 'worker_results[]', output: 'evidence_report', detail: 'tests + browser + emulator + review' },
  { id: 'human', title: 'Human Approval Gate', type: 'approval', input: 'evidence_report', output: 'approval|changes', detail: '60-second mobile guide' },
];

function statusIcon(status: LayerNode['status']) {
  if (status === 'complete') return <CheckCircle2 className="size-4 shrink-0 text-good" />;
  if (status === 'blocked') return <CircleAlert className="size-4 shrink-0 text-bad" />;
  if (status === 'waiting') return <PauseCircle className="size-4 shrink-0 text-ink-3" />;
  return <CirclePlay className="size-4 shrink-0 text-accent" />;
}

function missionTone(status: MissionSummaryDto['status']): Tone {
  if (status === 'COMPLETE') return 'good';
  if (status === 'FAILED' || status === 'BLOCKED_NEEDS_HUMAN') return 'bad';
  if (status === 'PAUSED' || status === 'CANCELLED' || status === 'UNKNOWN') return 'idle';
  if (status === 'VERIFYING' || status === 'REVIEWING' || status === 'REPLANNING') return 'iris';
  return 'accent';
}


/** Missions and playbooks are two sides of long-running work, so they share one header. */
function WorkTabs({ children }: { children?: ReactNode }) {
  const { state, setActiveView } = useWorkspace();
  const current = state.activeView === 'playbooks' ? 'playbooks' : 'missions';
  return (
    <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-b border-line">
      <nav className="flex gap-4" aria-label="Missions and playbooks">
        {([
          ['missions', 'Missions'],
          ['playbooks', 'Playbooks'],
        ] as const).map(([key, text]) => (
          <button
            key={key}
            type="button"
            onClick={() => setActiveView(key)}
            aria-current={current === key ? 'page' : undefined}
            className={cx('relative h-10 text-[13.5px] transition-colors', current === key ? 'font-semibold text-ink' : 'font-medium text-ink-3 hover:text-ink')}
          >
            {text}
            {current === key && <span className="absolute inset-x-0 -bottom-px h-0.5 rounded-full bg-accent-bright" aria-hidden />}
          </button>
        ))}
      </nav>
      {children}
    </div>
  );
}

function MissionCard({ mission }: { mission: MissionSummaryDto }) {
  const { state, pauseMission, resumeMission, selectMission } = useWorkspace();
  const busy = Boolean(state.busy[`mission:${mission.id}`]);
  const tone = missionTone(mission.status);
  const paused = mission.status === 'PAUSED';
  const terminal = isTerminalMissionStatus(mission.status);
  const selected = state.selectedMissionId === mission.id;

  return (
    <article className={cx('card p-3.5', selected && 'ring-2 ring-accent-line')} aria-label={mission.title} data-selected={selected || undefined}>
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="chip" data-tone={tone === 'idle' ? undefined : tone}>
              {missionStatusLabel(mission.status)}
            </span>
            <span className="chip" title={mission.mode}>{missionKindLabel(mission.mode)}</span>
            <span className="text-[11.5px] text-ink-3">updated {timeAgo(mission.updated_at)}</span>
          </div>
          <h3 className="mt-2 text-sm font-semibold text-ink">{mission.title}</h3>
        </div>
        <div className="flex shrink-0 flex-wrap justify-end gap-1.5">
          {state.connectionMode === 'live' && (
            <button
              type="button"
              onClick={() => selectMission(selected ? null : mission.id)}
              aria-expanded={selected}
              className="ghost-button h-9 px-2.5"
            >
              {selected ? 'Hide DAG' : 'Inspect DAG'}
            </button>
          )}
          {!terminal && (
            <button
              type="button"
              disabled={busy}
              onClick={() => void (paused ? resumeMission(mission.id) : pauseMission(mission.id))}
              className={cx(paused ? 'cute-button' : 'outline-button', 'max-md:min-h-10')}
            >
              {paused ? <CirclePlay className="size-4" /> : <PauseCircle className="size-4" />}
              {paused ? 'Resume' : 'Pause'}
            </button>
          )}
        </div>
      </div>
      <div className="mt-3">
        <MissionProgressBar value={mission.progress_pct} tone={tone} />
      </div>
      <div className="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-xs text-ink-3 tabular-nums">
        <span><b className="font-mono font-medium text-ink">{mission.progress_pct}%</b> progress</span>
        <span><b className="font-mono font-medium text-ink">{mission.active_items}</b> active</span>
        <span><b className="font-mono font-medium text-ink">{mission.completed_items}</b> complete</span>
        <span className={mission.blocked_items > 0 ? 'text-bad' : undefined}><b className={cx('font-mono font-medium', mission.blocked_items > 0 ? 'text-bad' : 'text-ink')}>{mission.blocked_items}</b> blocked</span>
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
    <form onSubmit={(event) => void submit(event)} className="card p-4">
      <h2 className="section-title flex items-center gap-2"><Plus className="size-4 text-accent" /> Start a new mission</h2>
      <div className="mt-3 grid gap-3">
        <label className="field-label">Mission title
          <input ref={titleRef} value={title} onChange={(event) => setTitle(event.target.value)} placeholder="Port the settings parity slice" className="field" />
        </label>
        <label className="field-label">Mode
          <select value={mode} onChange={(event) => setMode(event.target.value as MissionKind)} className="field">
            {MISSION_KINDS.map((item) => <option key={item} value={item}>{MISSION_KIND_LABELS[item].label}</option>)}
          </select>
          <span className="font-normal text-ink-3">{MISSION_KIND_LABELS[mode].hint}</span>
        </label>
        <label className="field-label">
          <span>Repo path <span className="font-normal text-ink-3">(optional)</span></span>
          <input value={repoPath} onChange={(event) => setTypedPath(event.target.value)} list="mission-repo-paths" placeholder="/absolute/path/to/repo" aria-invalid={badPath} className="field font-mono md:text-[12.5px]!" />
        </label>
        <datalist id="mission-repo-paths">
          {knownPaths.map((path) => <option key={path} value={path} />)}
        </datalist>
        {badPath && <p className="-mt-2 text-xs text-bad">Use an absolute path.</p>}
        <label className="field-label">
          <span>Goal <span className="font-normal text-ink-3">(optional)</span></span>
          <input value={goal} onChange={(event) => setGoal(event.target.value)} placeholder="Evidence-backed outcome" className="field" />
        </label>
      </div>
      <button type="submit" disabled={busy || !title.trim() || badPath} className="cute-button mt-4 w-full max-md:min-h-11">
        {busy ? 'Creating…' : 'Create mission'}
      </button>
    </form>
  );
}

/** Sample data for the offline demo only; live mode renders the real daemon DAG in the inspector. */
function DemoParityBlueprint() {
  return (
    <section className="card overflow-hidden">
      <div className="flex flex-wrap items-start justify-between gap-2 px-4 pt-3.5 pb-3">
        <div>
          <h2 className="section-title">iOS ➔ Android Parity Matrix</h2>
          <div className="hint mt-0.5">An illustration of bottom-up ordering. The numbers are not real.</div>
        </div>
        <span className="chip" data-tone="warn">demo sample</span>
      </div>
      {/* A ladder, bottom layer first: it fits any width without a sideways scroll. */}
      <ol className="divide-y divide-line border-t border-line">
        {layers.map((node) => (
          <li key={node.id} className="grid gap-x-5 gap-y-2 px-4 py-3 md:grid-cols-[minmax(0,15rem)_9rem_minmax(0,1fr)] md:items-center">
            <div className="flex min-w-0 items-start gap-2">
              <span className="mt-0.5">{statusIcon(node.status)}</span>
              <div className="min-w-0">
                <div className="text-[13px] font-semibold text-ink">{node.title}</div>
                <div className="text-xs text-ink-3">{node.detail}</div>
              </div>
            </div>
            <div className="flex items-center gap-2">
              <div className="flex-1">
                <MissionProgressBar value={node.progress} tone={node.status === 'complete' ? 'good' : node.status === 'waiting' ? 'idle' : 'accent'} />
              </div>
              <span className="w-9 text-right font-mono text-[11.5px] text-ink-2 tabular-nums">{node.progress}%</span>
            </div>
            <div className="min-w-0 font-mono text-[11px] leading-5 text-ink-3">
              {node.pairs.map((pair) => (
                <div key={pair} className="truncate" title={pair}>{pair}</div>
              ))}
            </div>
          </li>
        ))}
      </ol>
      <p className="hint border-t border-line bg-sunken/60 px-4 py-2.5">
        Parallel worktrees never share target paths. A model’s claim alone never marks an item verified. A cheap SHA check runs before any model call.
      </p>
    </section>
  );
}

function isMissionActiveForInspector(mission: MissionSummaryDto): boolean {
  return ['ACTIVE', 'EXECUTING', 'WAITING_FOR_WORKERS', 'VERIFYING', 'REVIEWING', 'LEARNING', 'WATCHING', 'REPLANNING', 'COMPLETING'].includes(mission.status);
}

export function MissionsView() {
  const { state, selectMission, loadTakeovers } = useWorkspace();
  const titleRef = useRef<HTMLInputElement>(null);
  const autoSelectedRef = useRef(false);
  const [missionComposerOpen, setMissionComposerOpen] = useState(false);
  const missions = state.missions;
  const aggregateProgress = missions.length ? Math.round(missions.reduce((sum, mission) => sum + mission.progress_pct, 0) / missions.length) : null;
  const activeItems = missions.reduce((sum, mission) => sum + mission.active_items, 0);
  const completedItems = missions.reduce((sum, mission) => sum + mission.completed_items, 0);
  const blockedItems = missions.reduce((sum, mission) => sum + mission.blocked_items, 0);
  const selectedMission = state.selectedMissionId ? missions.find((mission) => mission.id === state.selectedMissionId) ?? null : null;

  useEffect(() => {
    if (state.connectionMode === 'live') void loadTakeovers();
  }, [loadTakeovers, state.connectionMode]);

  useEffect(() => {
    if (state.connectionMode !== 'live' || missions.length === 0) return;
    const stillExists = Boolean(state.selectedMissionId && missions.some((mission) => mission.id === state.selectedMissionId));
    if (stillExists) {
      autoSelectedRef.current = true;
      return;
    }
    // Auto-select initially OR recover cleanly whenever a previously selected mission disappears.
    if (!autoSelectedRef.current || state.selectedMissionId !== null) {
      const next =
        missions.find(isMissionActiveForInspector)
        ?? missions.find((mission) => !isTerminalMissionStatus(mission.status))
        ?? missions[0];
      if (next) selectMission(next.id);
      autoSelectedRef.current = true;
    }
  }, [missions, selectMission, state.connectionMode, state.selectedMissionId]);

  const openMissionComposer = () => {
    setMissionComposerOpen(true);
    window.setTimeout(() => titleRef.current?.focus(), 0);
  };

  return (
    <Page>
      <PageHeader title="Missions & Playbooks" subtitle="Longer outcomes your droplets keep working toward, with progress you can pause at any time.">
        <WorkTabs>
          <div className="hint flex flex-wrap items-center gap-x-3 pb-1.5 tabular-nums">
            <span>{activeItems} active items</span>
            <span>{completedItems} completed</span>
            <span className={blockedItems > 0 ? 'text-bad' : undefined}>{blockedItems} blocked</span>
            <span className="chip">{state.connectionMode === 'live' ? 'live server missions' : 'offline demo missions'}</span>
          </div>
        </WorkTabs>
      </PageHeader>

      <PanelError panel="missions" />
      <HumanTakeoverBanner />
      <div className="grid items-start gap-4 lg:grid-cols-[minmax(0,1fr)_340px]">
        <section className="flex min-w-0 flex-col gap-3">
          {missions.length > 0 && (
            <div className="flex items-center justify-between gap-2">
              <h2 className="eyebrow">In flight</h2>
              <Stat value={aggregateProgress === null ? '—' : `${aggregateProgress}%`} label="average progress" />
            </div>
          )}
          {missions.map((mission) => <MissionCard key={mission.id} mission={mission} />)}
          {missions.length === 0 && !state.panelErrors.missions && (
            <EmptyState
              title="No missions yet"
              mascot="curious"
              mood="PLANNING"
              action={
                <button type="button" onClick={openMissionComposer} className="cute-button">
                  Create your first mission
                </button>
              }
            >
              Start with one tiny outcome. Your droplet will happily take it from there.
            </EmptyState>
          )}
        </section>
        <section className="grid min-w-0 gap-2" aria-label="Mission authoring">
          <button type="button" onClick={() => (missionComposerOpen ? setMissionComposerOpen(false) : openMissionComposer())} aria-expanded={missionComposerOpen} className={missionComposerOpen ? 'outline-button justify-self-start max-md:min-h-11' : 'cute-button justify-self-start max-md:min-h-11'}>
            <Plus className="size-4" /> {missionComposerOpen ? 'Hide mission form' : '+ New Mission'}
          </button>
          <div inert={!missionComposerOpen} className={cx(!missionComposerOpen && 'max-h-0 overflow-hidden opacity-0 pointer-events-none')}>
            <NewMissionCard titleRef={titleRef} />
          </div>
        </section>
      </div>

      {state.connectionMode === 'live' && selectedMission && <LiveMissionInspector mission={selectedMission} />}
      {state.connectionMode === 'demo' && <DemoParityBlueprint />}
    </Page>
  );
}

function PlaybookCard({ playbook }: { playbook: PlaybookSummaryDto }) {
  return (
    <article className="card p-3.5">
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="chip" data-tone={playbook.is_valid ? 'good' : 'warn'}>
          {playbook.is_valid ? 'valid dag' : 'needs repair'}
        </span>
        <span className="chip font-mono text-[10.5px]!">{playbook.slug}</span>
        <span className="text-[11.5px] text-ink-3">updated {timeAgo(playbook.updated_at)}</span>
      </div>
      <h3 className="mt-2 text-sm font-semibold text-ink">{playbook.title}</h3>
      <p className="mt-1 text-[13px] leading-relaxed text-ink-2">{playbook.description}</p>
      <div className="mt-2 font-mono text-[11px] text-ink-3 tabular-nums">{playbook.node_count} typed nodes</div>
      <PlaybookRunner playbook={playbook} />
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
    <form onSubmit={(event) => void submit(event)} className="card p-4">
      <h2 className="section-title flex items-center gap-2"><Plus className="size-4 text-iris" /> Create playbook</h2>
      <div className="mt-3 grid gap-3 sm:grid-cols-2">
        <label className="field-label">Slug
          <input ref={slugRef} value={slug} onChange={(event) => setSlug(event.target.value)} className="field font-mono md:text-[12.5px]!" />
        </label>
        <label className="field-label">Title
          <input value={title} onChange={(event) => setTitle(event.target.value)} className="field" />
        </label>
      </div>
      <label className="field-label mt-3">PLAYBOOK.md
        <textarea value={markdown} onChange={(event) => setEdited(event.target.value)} rows={11} spellCheck={false} className="field resize-y font-mono leading-relaxed md:text-[11.5px]!" />
      </label>
      <p className="hint mt-1.5">The workflow itself is the <span className="font-mono text-[11px]">json opensui-pir</span> block.</p>
      <div className="mt-3 flex flex-wrap gap-2">
        <button type="submit" disabled={busy || !slug.trim() || !title.trim() || !markdown.trim()} className="cute-button max-md:min-h-11">
          {busy ? 'Saving…' : 'Save playbook'}
        </button>
        {edited !== null && (
          <button type="button" onClick={() => setEdited(null)} className="ghost-button h-8 px-2.5">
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
  const [playbookComposerOpen, setPlaybookComposerOpen] = useState(false);
  const openPlaybookComposer = () => {
    setPlaybookComposerOpen(true);
    window.setTimeout(() => slugRef.current?.focus(), 0);
  };
  return (
    <Page>
      <PageHeader
        title="Missions & Playbooks"
        subtitle={<>Playbooks are reusable workflows as typed graphs, with ports of type <span className="font-mono text-xs">text/json/diff/report/file/ref</span>. The daemon validates each one when you save it.</>}
      >
        <WorkTabs />
      </PageHeader>

      <PanelError panel="playbooks" />
      <div className="grid items-start gap-4 lg:grid-cols-[minmax(0,1fr)_430px]">
        <section className="flex min-w-0 flex-col gap-3">
          {state.playbooks.map((playbook) => <PlaybookCard key={playbook.id} playbook={playbook} />)}
          {state.playbooks.length === 0 && !state.panelErrors.playbooks && (
            <EmptyState
              title="No playbooks yet"
              mascot="cozy"
              action={
                <button type="button" onClick={openPlaybookComposer} className="cute-button">
                  Start from the template
                </button>
              }
            >
              The starter playbook is ready on the form — name it and save.
            </EmptyState>
          )}
        </section>
        <section className="grid min-w-0 gap-2" aria-label="Playbook authoring">
          <button type="button" onClick={() => (playbookComposerOpen ? setPlaybookComposerOpen(false) : openPlaybookComposer())} aria-expanded={playbookComposerOpen} className={playbookComposerOpen ? 'outline-button justify-self-start max-md:min-h-11' : 'cute-button justify-self-start max-md:min-h-11'}>
            <Plus className="size-4" /> {playbookComposerOpen ? 'Hide playbook form' : '+ New Playbook'}
          </button>
          <div inert={!playbookComposerOpen} className={cx(!playbookComposerOpen && 'max-h-0 overflow-hidden opacity-0 pointer-events-none')}>
            <NewPlaybookCard slugRef={slugRef} />
          </div>
        </section>
      </div>

      {state.connectionMode === 'demo' && (
        <section className="card p-4">
          <div className="flex items-center justify-between gap-2">
            <h2 className="section-title">Example pipeline</h2>
            <span className="chip" data-tone="warn">demo sample</span>
          </div>
          <ol className="mt-3 grid gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
            {playbookNodes.map((node, index) => (
              <li key={node.id} className="inset p-3">
                <div className="flex items-center justify-between gap-2">
                  <span className="eyebrow">{node.type}</span>
                  <span className="grid size-5 place-items-center rounded-full bg-surface font-mono text-[10.5px] text-ink-3 ring-1 ring-line">{index + 1}</span>
                </div>
                <div className="mt-1.5 text-[13px] font-semibold text-ink">{node.title}</div>
                <div className="text-xs text-ink-3">{node.detail}</div>
                <div className="mt-2 font-mono text-[11px] leading-5">
                  <div className="truncate text-ink-2">in: {node.input}</div>
                  <div className="truncate text-accent">out: {node.output}</div>
                </div>
              </li>
            ))}
          </ol>
          <p className="hint mt-3 flex items-start gap-1.5">
            <RotateCw className="mt-0.5 size-3.5 shrink-0" />
            Retry loop: verify failure → self-heal worker (max 3) → verify again, then ask a human instead of looping forever.
          </p>
        </section>
      )}
    </Page>
  );
}
