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
import { RsiEvolutionPanel } from './RsiEvolutionPanel';
import { humanizeWireStatus } from './mission-dag-utils';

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
  if (status === 'NEEDS_INPUT' || status === 'PLAN_READY' || status === 'AWAITING_APPROVAL') return 'warn';
  if (status === 'PAUSED' || status === 'CANCELLED' || status === 'UNKNOWN') return 'idle';
  if (status === 'VERIFYING' || status === 'REVIEWING' || status === 'REPLANNING') return 'iris';
  return 'accent';
}

function missionStatusText(status: MissionSummaryDto['status']): string {
  return status === 'UNKNOWN' ? 'Status unknown' : humanizeWireStatus(missionStatusLabel(status));
}

function MissionCount({ value, label, suffix = '', danger = false }: { value: number; label: string; suffix?: string; danger?: boolean }) {
  return (
    <span className={cx('inline-flex items-baseline gap-1 whitespace-nowrap', danger && value > 0 && 'text-bad')}>
      <b className={cx('font-mono font-medium', danger && value > 0 ? 'text-bad' : 'text-ink')}>{value}{suffix}</b>
      <span>{label}</span>
    </span>
  );
}

/** Missions, playbooks, and RSI evolution share one header. */
function WorkTabs({ children }: { children?: ReactNode }) {
  const { state, setActiveView } = useWorkspace();
  const current = state.activeView === 'playbooks' ? 'playbooks' : state.activeView === 'rsi' ? 'rsi' : 'missions';
  return (
    <div className="mt-3 flex flex-wrap items-end justify-between gap-x-4 gap-y-1 border-b border-line">
      <nav className="flex gap-4" aria-label="Missions and playbooks">
        {([
          ['missions', 'Missions'],
          ['playbooks', 'Playbooks'],
          ['rsi', 'RSI Evolution'],
        ] as const).map(([key, text]) => (
          <button
            key={key}
            type="button"
            onClick={() => setActiveView(key)}
            aria-current={current === key ? 'page' : undefined}
            className={cx('relative min-h-11 px-1 text-[13.5px] transition-colors', current === key ? 'font-semibold text-ink' : 'font-medium text-ink-3 hover:text-ink')}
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
  const live = state.connectionMode === 'live';
  const detailId = `mission-detail-${mission.id}`;

  return (
    <article className={cx('card p-3.5', selected && 'ring-2 ring-accent-line')} aria-label={mission.title} data-selected={selected || undefined}>
      <div className="flex flex-wrap items-start justify-between gap-x-3 gap-y-2">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1">
            <span className="chip" data-tone={tone === 'idle' ? undefined : tone}>
              {missionStatusText(mission.status)}
            </span>
            <span className="chip max-w-full" title={mission.mode}>{missionKindLabel(mission.mode)}</span>
            <time className="text-[11.5px] text-ink-3" dateTime={mission.updated_at}>Updated {timeAgo(mission.updated_at)}</time>
          </div>
          <h3 className="mt-2 break-words text-sm font-semibold text-ink">{mission.title}</h3>
        </div>
        <div className="flex max-w-full flex-wrap justify-end gap-1.5 max-sm:w-full">
          <button
            type="button"
            onClick={() => selectMission(selected ? null : mission.id)}
            aria-expanded={selected}
            aria-controls={detailId}
            className="ghost-button h-9 px-2.5"
          >
            {selected ? (live ? 'Hide DAG' : 'Hide details') : (live ? 'Inspect DAG' : 'View details')}
          </button>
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
        <MissionProgressBar value={mission.progress_pct} tone={tone} label={`Progress for ${mission.title}`} />
      </div>
      <div className="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-xs text-ink-3 tabular-nums">
        <MissionCount value={mission.progress_pct} suffix="%" label="progress" />
        <MissionCount value={mission.active_items} label="active" />
        <MissionCount value={mission.completed_items} label="complete" />
        <MissionCount value={mission.blocked_items} label="blocked" danger />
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
      <div className="mt-3 grid gap-3 md:grid-cols-2">
        <label className="field-label">Mission title
          <input ref={titleRef} value={title} onChange={(event) => setTitle(event.target.value)} placeholder="Port the settings parity slice" className="field" />
        </label>
        <label className="field-label">Mode
          <select value={mode} onChange={(event) => setMode(event.target.value as MissionKind)} className="field">
            {MISSION_KINDS.map((item) => <option key={item} value={item}>{MISSION_KIND_LABELS[item].label}</option>)}
          </select>
          <span className="font-normal text-ink-3">{MISSION_KIND_LABELS[mode].hint}</span>
        </label>
        <div className="grid gap-1">
          <label className="field-label">
            <span>Repo path{' '}<span className="font-normal text-ink-3">(optional)</span></span>
            <input value={repoPath} onChange={(event) => setTypedPath(event.target.value)} list="mission-repo-paths" placeholder="/absolute/path/to/repo" aria-invalid={badPath} aria-describedby="mission-repo-path-hint" className="field font-mono md:text-[12.5px]!" />
          </label>
          {badPath ? (
            <p id="mission-repo-path-hint" className="text-xs text-bad">Use an absolute path.</p>
          ) : (
            <p id="mission-repo-path-hint" className="text-xs text-ink-3">Defaults to the selected droplet’s workspace.</p>
          )}
        </div>
        <label className="field-label">
          <span>Goal{' '}<span className="font-normal text-ink-3">(optional)</span></span>
          <input value={goal} onChange={(event) => setGoal(event.target.value)} placeholder="Evidence-backed outcome" className="field" />
        </label>
      </div>
      <datalist id="mission-repo-paths">
        {knownPaths.map((path) => <option key={path} value={path} />)}
      </datalist>
      <div className="mt-4 flex flex-wrap items-center justify-end gap-2">
        <p className="hint mr-auto">Only a title is required.</p>
        <button type="submit" disabled={busy || !title.trim() || badPath} className="cute-button max-md:min-h-11 max-md:w-full disabled:cursor-not-allowed disabled:opacity-60 disabled:saturate-50 disabled:shadow-none">
          {busy ? 'Creating…' : 'Create mission'}
        </button>
      </div>
    </form>
  );
}

function DemoMissionDetail({ mission }: { mission: MissionSummaryDto }) {
  const tone = missionTone(mission.status);
  return (
    <section id={`mission-detail-${mission.id}`} className="card p-4" aria-label={`Demo mission detail for ${mission.title}`}>
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div>
          <h2 className="section-title">Mission detail</h2>
          <p className="hint mt-0.5">Offline demo summary. Connect to the live daemon for the bottom-up DAG, workers, and evidence.</p>
        </div>
        <span className="chip" data-tone="warn">Demo snapshot</span>
      </div>
      <div className="mt-3 flex flex-wrap items-center gap-x-1.5 gap-y-1">
        <span className="chip" data-tone={tone === 'idle' ? undefined : tone}>{missionStatusText(mission.status)}</span>
        <span className="chip" title={mission.mode}>{missionKindLabel(mission.mode)}</span>
      </div>
      <h3 className="mt-2 break-words text-base font-semibold text-ink">{mission.title}</h3>
      <div className="mt-3">
        <MissionProgressBar value={mission.progress_pct} tone={tone} label={`Progress for ${mission.title}`} />
      </div>
      <dl className="mt-3 grid gap-2 sm:grid-cols-2 xl:grid-cols-4">
        <div className="inset min-w-0 p-2.5">
          <dt className="eyebrow">Mission ID</dt>
          <dd className="mt-1 break-all font-mono text-[11.5px] text-ink-2">{mission.id}</dd>
        </div>
        <div className="inset p-2.5">
          <dt className="eyebrow">Progress</dt>
          <dd className="mt-1 font-mono text-[12px] text-ink-2 tabular-nums">{mission.progress_pct}%</dd>
        </div>
        <div className="inset p-2.5">
          <dt className="eyebrow">Items</dt>
          <dd className="mt-1 flex flex-wrap gap-x-3 gap-y-1 text-xs text-ink-3 tabular-nums">
            <MissionCount value={mission.active_items} label="active" />
            <MissionCount value={mission.completed_items} label="complete" />
            <MissionCount value={mission.blocked_items} label="blocked" danger />
          </dd>
        </div>
        <div className="inset p-2.5">
          <dt className="eyebrow">Updated</dt>
          <dd className="mt-1 text-xs text-ink-2"><time dateTime={mission.updated_at}>{timeAgo(mission.updated_at)}</time></dd>
        </div>
      </dl>
    </section>
  );
}

/** Sample data for the offline demo only; live mode renders the real daemon DAG in the inspector. */
function DemoParityBlueprint() {
  return (
    <section className="card overflow-hidden">
      <div className="flex flex-wrap items-start justify-between gap-2 px-4 pt-3.5 pb-3">
        <div>
          <h2 className="section-title">iOS ➔ Android parity matrix</h2>
          <div className="hint mt-0.5">An illustration of bottom-up ordering. The numbers are not real.</div>
        </div>
        <span className="chip" data-tone="warn">Demo sample</span>
      </div>
      {/* A ladder, bottom layer first: it fits any width without a sideways scroll. */}
      <ol className="divide-y divide-line border-t border-line">
        {layers.map((node) => (
          <li key={node.id} className="grid gap-x-5 gap-y-2 px-4 py-3 md:grid-cols-[minmax(0,1fr)_10rem] md:items-center xl:grid-cols-[minmax(0,15rem)_9rem_minmax(0,1fr)]">
            <div className="flex min-w-0 items-start gap-2">
              <span className="mt-0.5" aria-hidden>{statusIcon(node.status)}</span>
              <div className="min-w-0">
                <div className="break-words text-[13px] font-semibold text-ink">{node.title}</div>
                <div className="break-words text-xs text-ink-3">{node.detail}</div>
              </div>
            </div>
            <div className="flex items-center gap-2">
              <div className="flex-1">
                <MissionProgressBar value={node.progress} tone={node.status === 'complete' ? 'good' : node.status === 'waiting' ? 'idle' : 'accent'} label={`Progress for ${node.title}`} />
              </div>
              <span className="w-9 text-right font-mono text-[11.5px] text-ink-2 tabular-nums">{node.progress}%</span>
            </div>
            <div className="min-w-0 font-mono text-[11px] leading-5 text-ink-3 md:col-span-2 xl:col-span-1">
              {node.pairs.map((pair) => (
                <div key={pair} className="break-all" title={pair}>{pair}</div>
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
  const missionDetailRef = useRef<HTMLDivElement>(null);
  // On phones the detail renders below every mission card, so a deep link or a tap would look like
  // nothing happened. Bring the selected mission's detail into view there.
  useEffect(() => {
    if (!selectedMission?.id || typeof window.matchMedia !== 'function' || !window.matchMedia('(max-width: 767px)').matches) return;
    const detail = missionDetailRef.current?.firstElementChild;
    if (detail instanceof HTMLElement && typeof detail.scrollIntoView === 'function') detail.scrollIntoView({ block: 'start' });
  }, [selectedMission?.id]);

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
          <div className="hint flex flex-wrap items-center gap-x-3 gap-y-1 pb-1.5 tabular-nums">
            <MissionCount value={activeItems} label="active" />
            <MissionCount value={completedItems} label="complete" />
            <MissionCount value={blockedItems} label="blocked" danger />
            <span className="chip" data-tone={state.connectionMode === 'live' ? 'good' : 'accent'}>{state.connectionMode === 'live' ? 'Live server' : 'Offline demo'}</span>
          </div>
        </WorkTabs>
      </PageHeader>

      <PanelError panel="missions" />
      <HumanTakeoverBanner />
      <section className="flex min-w-0 flex-col gap-3" aria-label="Missions">
        <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-2">
          <h2 className="eyebrow">In flight</h2>
          <div className="flex flex-wrap items-center gap-2 max-sm:w-full max-sm:justify-between">
            {missions.length > 0 && <Stat value={aggregateProgress === null ? '—' : `${aggregateProgress}%`} label="average progress" />}
            <button
              type="button"
              onClick={() => (missionComposerOpen ? setMissionComposerOpen(false) : openMissionComposer())}
              aria-expanded={missionComposerOpen}
              aria-controls="mission-composer-panel"
              className={missionComposerOpen ? 'outline-button max-md:min-h-11' : 'cute-button max-md:min-h-11'}
            >
              <Plus className={cx('size-4 transition-transform', missionComposerOpen && 'rotate-45')} />
              {missionComposerOpen ? 'Hide mission form' : 'New mission'}
            </button>
          </div>
        </div>
        <div
          id="mission-composer-panel"
          aria-hidden={!missionComposerOpen}
          className={cx(
            'transition-opacity duration-150 ease-out',
            missionComposerOpen ? 'opacity-100' : 'pointer-events-none hidden opacity-0',
          )}
        >
          <div inert={!missionComposerOpen}>
            <NewMissionCard titleRef={titleRef} />
          </div>
        </div>
        {missions.length > 0 ? (
          <ul className="grid gap-3">
            {missions.map((mission) => <li key={mission.id}><MissionCard mission={mission} /></li>)}
          </ul>
        ) : !state.panelErrors.missions && (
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

      <div ref={missionDetailRef} className="contents">
        {state.connectionMode === 'live' && selectedMission && <LiveMissionInspector mission={selectedMission} />}
        {state.connectionMode === 'demo' && selectedMission && <DemoMissionDetail mission={selectedMission} />}
      </div>
      {state.connectionMode === 'demo' && <DemoParityBlueprint />}
    </Page>
  );
}

function PlaybookCard({ playbook }: { playbook: PlaybookSummaryDto }) {
  return (
    <article className="card flex h-full min-w-0 flex-col p-3.5">
      <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1">
        <span className="chip" data-tone={playbook.is_valid ? 'good' : 'warn'}>
          {playbook.is_valid ? 'Valid DAG' : 'Needs repair'}
        </span>
        <span className="chip max-w-full break-all font-mono text-[10.5px]!" title={playbook.slug}>{playbook.slug}</span>
        <time className="text-[11.5px] text-ink-3" dateTime={playbook.updated_at}>Updated {timeAgo(playbook.updated_at)}</time>
      </div>
      <h3 className="mt-2 break-words text-sm font-semibold text-ink">{playbook.title}</h3>
      <p className="mt-1 break-words text-[13px] leading-relaxed text-ink-2">{playbook.description}</p>
      <div className="mt-2 text-xs text-ink-3 tabular-nums"><MissionCount value={playbook.node_count} label="typed nodes" /></div>
      <div className="flex-1" />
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
  const canonicalSlug = slugify(slug, DEFAULT_PLAYBOOK.slug);
  const markdown = edited ?? buildPlaybookMarkdown(canonicalSlug, title.trim() || DEFAULT_PLAYBOOK.title);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!slug.trim() || !title.trim() || !markdown.trim()) return;
    setBusy(true);
    try {
      await createPlaybook({ slug: canonicalSlug, title: title.trim(), markdown });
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
          {canonicalSlug !== slug.trim() && <span className="font-normal text-ink-3">Saved as{' '}<span className="font-mono text-[11px]">{canonicalSlug}</span></span>}
        </label>
        <label className="field-label">Title
          <input value={title} onChange={(event) => setTitle(event.target.value)} className="field" />
        </label>
      </div>
      <label className="field-label mt-3">PLAYBOOK.md
        <textarea value={markdown} onChange={(event) => setEdited(event.target.value)} rows={11} spellCheck={false} className="field resize-y font-mono leading-relaxed md:text-[11.5px]!" />
      </label>
      <p className="hint mt-1.5">The workflow itself is the{' '}<span className="font-mono text-[11px]">json opensui-pir</span>{' '}block.</p>
      <div className="mt-3 flex flex-wrap gap-2">
        <button type="submit" disabled={busy || !slug.trim() || !title.trim() || !markdown.trim()} className="cute-button max-md:min-h-11 disabled:cursor-not-allowed disabled:opacity-60 disabled:saturate-50 disabled:shadow-none">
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
        subtitle={<>Playbooks are reusable workflows as typed graphs, with ports of type{' '}<span className="font-mono text-xs">text/json/diff/report/file/ref</span>. The daemon validates each one when you save it.</>}
      >
        <WorkTabs />
      </PageHeader>

      <PanelError panel="playbooks" />
      <section className="flex min-w-0 flex-col gap-3" aria-label="Playbooks">
        <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-2">
          <h2 className="eyebrow">Saved playbooks</h2>
          <button
            type="button"
            onClick={() => (playbookComposerOpen ? setPlaybookComposerOpen(false) : openPlaybookComposer())}
            aria-expanded={playbookComposerOpen}
            aria-controls="playbook-composer-panel"
            className={playbookComposerOpen ? 'outline-button max-md:min-h-11' : 'cute-button max-md:min-h-11'}
          >
            <Plus className={cx('size-4 transition-transform', playbookComposerOpen && 'rotate-45')} />
            {playbookComposerOpen ? 'Hide playbook form' : 'New playbook'}
          </button>
        </div>
        <div
          id="playbook-composer-panel"
          aria-hidden={!playbookComposerOpen}
          className={cx(
            'transition-opacity duration-150 ease-out',
            playbookComposerOpen ? 'opacity-100' : 'pointer-events-none hidden opacity-0',
          )}
        >
          <div inert={!playbookComposerOpen}>
            <NewPlaybookCard slugRef={slugRef} />
          </div>
        </div>
        {state.playbooks.length > 0 ? (
          <ul className={cx('grid items-stretch gap-3', state.playbooks.length > 1 && 'xl:grid-cols-2')}>
            {state.playbooks.map((playbook) => <li key={playbook.id} className="min-w-0"><PlaybookCard playbook={playbook} /></li>)}
          </ul>
        ) : !state.panelErrors.playbooks && (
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

      {state.connectionMode === 'demo' && (
        <section className="card p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 className="section-title">Example pipeline</h2>
            <span className="chip" data-tone="warn">Demo sample</span>
          </div>
          <ol className="mt-3 grid gap-2.5 lg:grid-cols-2 xl:grid-cols-3">
            {playbookNodes.map((node, index) => (
              <li key={node.id} className="inset min-w-0 p-3">
                <div className="flex items-center justify-between gap-2">
                  <span className="eyebrow">{humanizeWireStatus(node.type)}</span>
                  <span className="grid size-5 place-items-center rounded-full bg-surface font-mono text-[10.5px] text-ink-3 ring-1 ring-line" aria-hidden>{index + 1}</span>
                </div>
                <div className="mt-1.5 break-words text-[13px] font-semibold text-ink">{node.title}</div>
                <div className="break-words text-xs text-ink-3">{node.detail}</div>
                <div className="mt-2 grid gap-1 font-mono text-[11px] leading-5">
                  <div className="flex min-w-0 gap-1.5 text-ink-2">
                    <span className="w-8 shrink-0 text-ink-3">in</span>
                    <span className="min-w-0 break-all" title={node.input}>{node.input}</span>
                  </div>
                  <div className="flex min-w-0 gap-1.5 text-accent">
                    <span className="w-8 shrink-0 text-ink-3">out</span>
                    <span className="min-w-0 break-all" title={node.output}>{node.output}</span>
                  </div>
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

export function RsiEvolutionView() {
  const { state } = useWorkspace();
  return (
    <Page>
      <PageHeader
        title="Missions & Playbooks"
        subtitle="Recursive self-improvement with SHA-256 pinned evaluators, frozen TCB guards, and Wiki-backed lineage."
      >
        <WorkTabs>
          <span className="chip mb-1.5" data-tone={state.connectionMode === 'live' ? 'good' : 'accent'}>
            {state.connectionMode === 'live' ? 'Live server' : 'Offline demo'}
          </span>
        </WorkTabs>
      </PageHeader>
      <RsiEvolutionPanel />
    </Page>
  );
}
