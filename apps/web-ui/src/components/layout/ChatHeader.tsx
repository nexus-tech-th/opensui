import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { CheckCircle2, Clock3, GitBranch, HeartHandshake, ListChecks, Loader2, Menu, PanelRight, Pin, ShieldCheck, ShieldQuestion, Shrink, Sparkles, Sunrise, X } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx, percent, statusLabel } from '../../lib/utils';
import { accessPolicyLabel, ACCESS_POLICY_LABELS, activeSandboxTierLabel, providerColor, sandboxTierShortName } from '../../lib/wire';
import { useWorkspace, type WorkspaceState } from '../../state/workspace';
import type { AccessPolicy, Thread } from '../../types/protocol';
import { DropletView } from '../sui-droplet-3d';
import { StatusDot } from '../ui/primitives';
import { threadUnread, useOrganizedThread, useOrganizedThreads, useThreadOrganizeActions } from './threadOrganization';
import { ThreadOrganizeMenu } from './ThreadOrganizeMenu';
import { isActiveWorkState, NewThreadControl, ProjectBadge, ThreadExecutionSwitcher, type ThreadMetaDensity } from './ChatThreadControls';

const ACTIVE_TAKEOVER_STATES = new Set(['HANDOFF_PENDING', 'HUMAN_CONTROL', 'RESUME_RECONCILIATION']);
const ACCESS_POLICY_RANK: Record<AccessPolicy, number> = {
  WORKSPACE_ONLY: 0,
  ASK_FIRST: 1,
  AUTONOMOUS_PR: 2,
  FULL_AUTO_MERGE: 3,
};

type HeaderTab = { thread: Thread; label: string };

/** Mirrors Rust `effective_thread_access_policy`: narrower of agent policy and thread ceiling, or WorkspaceOnly in Plan mode. */
export function effectiveAccessPolicy(agentPolicy: AccessPolicy, thread?: Thread | null): AccessPolicy {
  if (thread?.interaction_mode === 'plan') return 'WORKSPACE_ONLY';
  if (!thread?.permission_ceiling) return agentPolicy;
  return ACCESS_POLICY_RANK[agentPolicy] <= ACCESS_POLICY_RANK[thread.permission_ceiling]
    ? agentPolicy
    : thread.permission_ceiling;
}

/** What we actually know: a probe of the daemon host, not a per-turn guarantee. `short` fits a phone. */
export function sandboxBadge(
  state: Pick<WorkspaceState, 'connectionMode' | 'sandboxCapabilities'>,
): { text: string; short: string; title: string; known: boolean } {
  if (state.connectionMode === 'demo') {
    return { text: 'Demo · no real sandbox', short: 'No sandbox', title: 'The offline demo runs nothing, so nothing is sandboxed.', known: false };
  }
  const capabilities = state.sandboxCapabilities;
  if (!capabilities) {
    return { text: 'Sandbox: unknown', short: 'Sandbox ?', title: 'The daemon has not reported its sandbox capabilities.', known: false };
  }
  return {
    text: `Host sandbox: ${sandboxTierShortName(capabilities.active_tier)}`,
    short: `Host ${sandboxTierShortName(capabilities.active_tier)}`,
    title: `${activeSandboxTierLabel(capabilities)}. This is the daemon host’s capability probe; it does not prove which tier a given turn runs in.`,
    known: true,
  };
}

export function threadTabs(threads: Thread[], agentId: string): Array<{ thread: Thread; label: string }> {
  const mine = threads
    .filter((thread) => thread.agent_id === agentId && thread.relationship_to_parent !== 'subagent' && !thread.archived)
    .sort((a, b) => a.created_at.localeCompare(b.created_at));
  // Only the first root thread is the main chat; every other tab keeps its own title.
  const main = mine.find((thread) => thread.relationship_to_parent === 'root');
  return [
    ...(main ? [{ thread: main, label: 'Main chat' }] : []),
    ...mine
      .filter((thread) => thread.id !== main?.id)
      .sort((a, b) => Number(Boolean(b.pinned)) - Number(Boolean(a.pinned)) || a.created_at.localeCompare(b.created_at))
      .map((thread) => ({ thread, label: thread.title.trim() || 'Side thread' })),
  ];
}

function initialStageWidth(): number {
  if (typeof window === 'undefined') return 1024;
  // At md and up the rail and sidebar take about 320px before the tab row even starts.
  return window.innerWidth >= 768 ? Math.max(320, window.innerWidth - 320) : window.innerWidth;
}

function densityForWidth(width: number): ThreadMetaDensity {
  if (width < 430) return 'compact';
  if (width < 900) return 'reduced';
  return 'full';
}

function useElementWidth<T extends HTMLElement>(fallback: number) {
  const ref = useRef<T>(null);
  const [width, setWidth] = useState(fallback);

  useEffect(() => {
    const node = ref.current;
    if (!node) return;
    const measure = () => {
      const next = node.getBoundingClientRect().width;
      if (next > 0) setWidth(next);
    };
    measure();
    if (typeof ResizeObserver === 'undefined') {
      window.addEventListener('resize', measure);
      return () => window.removeEventListener('resize', measure);
    }
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  return [ref, width] as const;
}

function ThreadTrustBadge({
  sandbox,
  effectivePolicy,
  policyHint,
  widest,
  projectId,
  density,
}: {
  sandbox: ReturnType<typeof sandboxBadge>;
  effectivePolicy: AccessPolicy;
  policyHint?: string;
  widest: boolean;
  projectId?: string | null;
  density: ThreadMetaDensity;
}) {
  const [open, setOpen] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  useDismissable(open, () => setOpen(false), panelRef, triggerRef);

  const SandboxIcon = sandbox.known ? ShieldCheck : ShieldQuestion;
  const accessLabel = accessPolicyLabel(effectivePolicy);
  const tone = !sandbox.known || widest ? 'warn' : 'accent';
  const summary = `Thread trust: ${sandbox.text}; access ${accessLabel}`;

  return (
    <div className="relative shrink-0">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((value) => !value)}
        className={cx(
          'chip-button h-9 whitespace-nowrap px-2 max-md:min-h-11',
          density === 'compact' ? 'size-9 px-0 max-md:size-11' : density === 'reduced' ? 'max-w-36' : 'max-w-72',
        )}
        data-tone={tone}
        aria-expanded={open}
        aria-label={summary}
        title={`${summary}. ${sandbox.title}`}
      >
        <SandboxIcon className="size-3.5 shrink-0" />
        {density !== 'compact' && <span className="min-w-0 truncate">{sandbox.short}</span>}
        {density === 'full' && <span className={cx('hidden truncate text-[10px] text-ink-3 xl:inline', widest && 'text-warn')}>· {accessLabel}</span>}
        {density !== 'full' && <span className="sr-only">Access: {accessLabel}</span>}
      </button>
      {open && (
        <div ref={panelRef} role="group" aria-label="Thread trust details" className="popover-panel absolute top-[calc(100%+6px)] right-0 z-50 w-[min(19rem,calc(100vw-1.5rem))] p-3 max-md:fixed max-md:top-24 max-md:right-3 max-md:left-3 max-md:w-auto">
          <div className="text-[13px] font-semibold text-ink">Thread trust</div>
          <div className="mt-2 flex items-start gap-2.5">
            <SandboxIcon className={cx('mt-0.5 size-4 shrink-0', sandbox.known ? 'text-accent' : 'text-warn')} />
            <div className="min-w-0">
              <div className="text-[12.5px] font-medium text-ink">{sandbox.text}</div>
              <p className="mt-0.5 text-xs leading-relaxed text-ink-3">{sandbox.title}</p>
            </div>
          </div>
          <div className="mt-3 flex items-start gap-2.5 border-t border-line pt-3">
            <ShieldCheck className={cx('mt-0.5 size-4 shrink-0', widest ? 'text-warn' : 'text-accent')} />
            <div className="min-w-0">
              <div className="text-[12.5px] font-medium text-ink">Access: {accessLabel}</div>
              {policyHint && <p className="mt-0.5 text-xs leading-relaxed text-ink-3">{policyHint}</p>}
            </div>
          </div>
          {projectId && (
            <div className="mt-3 border-t border-line pt-3">
              <div className="mb-1.5 text-[11px] font-medium text-ink-3">Project</div>
              <ProjectBadge projectId={projectId} />
            </div>
          )}
        </div>
      )}
    </div>
  );
}

function ThreadTabs({
  agentName,
  tabs,
  selectedThreadId,
  closingThreadId,
  onSelect,
  onClose,
}: {
  agentName: string;
  tabs: HeaderTab[];
  selectedThreadId?: string;
  closingThreadId: string | null;
  onSelect: (threadId: string) => void;
  onClose: (tab: HeaderTab) => void;
}) {
  const tabRefs = useRef(new Map<string, HTMLButtonElement>());

  useEffect(() => {
    if (!selectedThreadId) return;
    tabRefs.current.get(selectedThreadId)?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [selectedThreadId]);

  const activate = (index: number) => {
    const tab = tabs[index];
    if (!tab) return;
    onSelect(tab.thread.id);
    const button = tabRefs.current.get(tab.thread.id);
    button?.focus();
    button?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  };

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const keys = ['ArrowLeft', 'ArrowRight', 'Home', 'End'];
    if (!keys.includes(event.key)) return;
    const activeElement = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    let current = tabs.findIndex((tab) => tabRefs.current.get(tab.thread.id) === activeElement);
    if (current < 0) {
      const ownerId = activeElement?.closest<HTMLElement>('[data-tab-owner]')?.dataset.tabOwner;
      current = tabs.findIndex((tab) => tab.thread.id === ownerId);
    }
    if (current < 0) return;
    event.preventDefault();
    const next = event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? tabs.length - 1
        : (current + (event.key === 'ArrowRight' ? 1 : -1) + tabs.length) % tabs.length;
    activate(next);
  };

  return (
    <div className="tab-strip flex min-w-0 flex-1 items-stretch overflow-x-auto">
      <div role="tablist" aria-label={`${agentName} threads`} onKeyDown={onKeyDown} className="flex min-w-max items-stretch gap-1 pr-2">
        {tabs.map((tab) => {
          const selected = tab.thread.id === selectedThreadId;
          const closeable = tab.thread.relationship_to_parent !== 'root';
          const unread = threadUnread(tab.thread);
          const states = [
            tab.thread.pinned ? 'pinned' : null,
            tab.thread.snoozed_until ? 'snoozed' : null,
            tab.thread.settled_at ? 'settled' : null,
            unread ? 'unread' : null,
            tab.thread.archived ? 'archived' : null,
          ].filter(Boolean).join(', ');
          const title = `${tab.label}${tab.thread.worktree_branch ? ` — ${tab.thread.worktree_branch}` : ''}${states ? ` — ${states}` : ''}`;
          const closing = closingThreadId === tab.thread.id;
          return (
            <div key={tab.thread.id} data-tab-owner={tab.thread.id} className="group relative flex shrink-0 items-stretch" role="presentation">
              <button
                ref={(node) => {
                  if (node) tabRefs.current.set(tab.thread.id, node);
                  else tabRefs.current.delete(tab.thread.id);
                }}
                type="button"
                role="tab"
                aria-selected={selected}
                aria-label={`${tab.label}${states ? `, ${states}` : ''}`}
                tabIndex={selected ? 0 : -1}
                onClick={() => onSelect(tab.thread.id)}
                title={title}
                className={cx(
                  'relative flex min-h-10 shrink-0 items-center gap-1.5 rounded-t-lg px-2.5 text-[12.5px] whitespace-nowrap transition-colors max-md:min-h-11',
                  closeable && 'pr-8 max-md:pr-10 pointer-coarse:pr-10',
                  selected ? 'bg-surface font-semibold text-ink' : 'font-medium text-ink-3 hover:bg-hover hover:text-ink',
                )}
              >
                {tab.thread.relationship_to_parent === 'fork' && <GitBranch className="size-3 shrink-0 text-ink-3" aria-hidden />}
                <span>{tab.label}</span>
                {tab.thread.pinned && <Pin className="size-3 shrink-0 text-accent" aria-hidden />}
                {tab.thread.snoozed_until && <Clock3 className="size-3 shrink-0 text-ink-3" aria-hidden />}
                {tab.thread.settled_at && <CheckCircle2 className="size-3 shrink-0 text-good" aria-hidden />}
                {unread && <span className="size-1.5 shrink-0 rounded-full bg-accent-bright" aria-hidden />}
                {tab.thread.archived && <span className="chip ml-0.5" data-tone="warn">Archived</span>}
                {selected && <span className="absolute inset-x-1 bottom-0 h-0.5 rounded-full bg-accent-bright" aria-hidden />}
              </button>
              {closeable && (
                <button
                  type="button"
                  onClick={() => onClose(tab)}
                  disabled={closingThreadId !== null}
                  aria-label={`Close ${tab.label}`}
                  title="Archive this side thread; reopen it from thread actions"
                  className="absolute inset-y-0 right-0 z-10 flex w-7 items-center justify-center max-md:w-11 pointer-coarse:w-11 text-ink-3 opacity-0 pointer-events-none transition-opacity group-hover:pointer-events-auto group-hover:opacity-100 group-focus-within:pointer-events-auto group-focus-within:opacity-100 focus-visible:pointer-events-auto focus-visible:opacity-100 max-md:pointer-events-auto max-md:opacity-100 pointer-coarse:pointer-events-auto pointer-coarse:opacity-100"
                >
                  <span className="grid size-5 place-items-center rounded-full border border-line bg-raised shadow-sm transition-colors hover:text-ink">
                    {closing ? <Loader2 className="size-3 animate-spin" /> : <X className="size-3" />}
                  </span>
                </button>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}

/** Put focus back on a tab after the focused control disappeared (an archived tab takes its close
 * button with it). Never steals focus from somewhere the user has already moved it. */
function rescueTabFocus(threadId: string | null | undefined) {
  if (!threadId) return;
  window.setTimeout(() => {
    if (document.activeElement && document.activeElement !== document.body) return;
    const owner = Array.from(document.querySelectorAll<HTMLElement>('[data-tab-owner]')).find((node) => node.dataset.tabOwner === threadId);
    owner?.querySelector<HTMLElement>('[role="tab"]')?.focus();
  }, 0);
}

export function ChatHeader({
  inspectorOpen = false,
  onToggleInspector,
}: {
  inspectorOpen?: boolean;
  onToggleInspector?: () => void;
} = {}) {
  const {
    state,
    selectThread,
    compactThread,
    openStudio,
    setSidebarOpen,
    updateAgent,
    createTakeover,
    releaseTakeover,
    loadTakeovers,
    notify,
  } = useWorkspace();
  const [takeoverBusy, setTakeoverBusy] = useState(false);
  const [closingThreadId, setClosingThreadId] = useState<string | null>(null);
  // An archive request is async: read the selection after it settles, so a tab the user picked in
  // the meantime is never overridden by a fallback computed from the render that started it.
  const selectedThreadRef = useRef(state.selectedThreadId);
  selectedThreadRef.current = state.selectedThreadId;
  const organizedThreads = useOrganizedThreads(state.threads);
  const agent = state.agents.find((item) => item.id === state.selectedAgentId);
  const activeTabs = agent ? threadTabs(organizedThreads, agent.id) : [];
  const selectedForAgent = agent ? organizedThreads.find((item) => item.id === state.selectedThreadId && item.agent_id === agent.id) : undefined;
  const tabs = selectedForAgent && !activeTabs.some((tab) => tab.thread.id === selectedForAgent.id)
    ? [...activeTabs, { thread: selectedForAgent, label: selectedForAgent.title.trim() || 'Archived thread' }]
    : activeTabs;
  const canonicalThread = selectedForAgent ?? activeTabs[0]?.thread;
  const thread = useOrganizedThread(canonicalThread);
  const [tabRowRef, tabRowWidth] = useElementWidth<HTMLDivElement>(initialStageWidth());
  const density = densityForWidth(tabRowWidth);
  const { organize } = useThreadOrganizeActions();

  useEffect(() => {
    if (state.connectionMode === 'live' && thread) void loadTakeovers(thread.id);
  }, [state.connectionMode, thread, loadTakeovers]);

  const activeTakeover = thread
    ? state.takeovers
        .filter((takeover) => takeover.thread_id === thread.id && ACTIVE_TAKEOVER_STATES.has(takeover.status))
        .sort((a, b) => b.started_at.localeCompare(a.started_at))[0]
    : undefined;

  const startTakeover = async () => {
    if (!thread) return;
    if (state.connectionMode !== 'live') {
      notify('Demo preview: human takeover is available when connected to a live daemon.', 'info');
      return;
    }
    setTakeoverBusy(true);
    try {
      await createTakeover(thread.id);
    } finally {
      setTakeoverBusy(false);
    }
  };

  const releaseActiveTakeover = async () => {
    if (!activeTakeover) return;
    setTakeoverBusy(true);
    try {
      await releaseTakeover(activeTakeover.id);
    } finally {
      setTakeoverBusy(false);
    }
  };

  const closeSideThread = async (tab: HeaderTab) => {
    if (closingThreadId || tab.thread.relationship_to_parent === 'root') return;
    const visible = tabs.filter((candidate) => !candidate.thread.archived);
    const index = visible.findIndex((candidate) => candidate.thread.id === tab.thread.id);
    const fallback = visible[index + 1] ?? visible[index - 1] ?? visible.find((candidate) => candidate.thread.relationship_to_parent === 'root');
    setClosingThreadId(tab.thread.id);
    try {
      const updated = await organize(tab.thread, { action: 'archive' }, `Closed “${tab.label}”. Reopen it from thread actions.`);
      if (!updated) return;
      if (selectedThreadRef.current === tab.thread.id && fallback && fallback.thread.id !== tab.thread.id) {
        selectThread(fallback.thread.id);
        rescueTabFocus(fallback.thread.id);
      } else {
        rescueTabFocus(selectedThreadRef.current);
      }
    } finally {
      setClosingThreadId(null);
    }
  };

  const menu = (
    <button type="button" className="ghost-button -ml-1.5 size-11 shrink-0 md:hidden" onClick={() => setSidebarOpen(true)} aria-label="Open sidebar">
      <Menu className="size-5" />
    </button>
  );

  if (!agent) {
    return (
      <header className="z-20 flex h-[52px] shrink-0 items-center gap-2.5 border-b border-line px-3 md:h-14 md:px-4">
        {menu}
        <div className="truncate text-[13px] text-ink-3">Your team lives here once you summon a droplet.</div>
      </header>
    );
  }

  const utilization = thread ? percent(thread.context_tokens_used, thread.context_tokens_limit) : 0;
  const sandbox = sandboxBadge(state);
  const running = (thread ? state.delegationsByThread[thread.id] ?? [] : []).filter((task) => isActiveWorkState(task.work_state));
  const effectivePolicy = effectiveAccessPolicy(agent.access_policy, thread);
  const widest = effectivePolicy === 'FULL_AUTO_MERGE';
  const policyHint = thread?.interaction_mode === 'plan'
    ? 'Plan mode narrows this thread to Workspace only in Rust.'
    : thread && thread.permission_ceiling !== agent.access_policy
      ? `${ACCESS_POLICY_LABELS[effectivePolicy]?.hint ?? ''} Effective ceiling combines agent policy (${accessPolicyLabel(agent.access_policy)}) and thread ceiling (${accessPolicyLabel(thread.permission_ceiling)}).`.trim()
      : ACCESS_POLICY_LABELS[effectivePolicy]?.hint;
  const currentThreadLabel = thread ? (tabs.find((tab) => tab.thread.id === thread.id)?.label ?? (thread.title.trim() || 'thread')) : 'thread';

  return (
    <header className="z-30 shrink-0 border-b border-line">
      <div className="flex h-[52px] items-center gap-2.5 px-3 md:h-14 md:px-4">
        {menu}
        <button
          type="button"
          onClick={() => openStudio(agent.id)}
          className="group relative size-11 shrink-0 rounded-2xl transition-colors hover:bg-accent-soft md:size-12"
          aria-label={`Customize ${agent.name} in the 3D Droplet Studio`}
          title={`Open 3D Droplet Studio — customize ${agent.name}`}
        >
          <DropletView
            size="md"
            config={agent.droplet_config}
            status={agent.status}
            orbitColors={running.map((task) => providerColor(task.provider ?? state.threads.find((item) => item.id === task.child_thread_id)?.provider))}
            className="absolute inset-0"
            label={`${agent.name} living avatar`}
          />
          <span className="pointer-events-none absolute -right-0.5 -bottom-0.5 grid size-4 place-items-center rounded-full border border-line bg-raised text-accent opacity-0 shadow-sm transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100 max-md:hidden" aria-hidden>
            <Sparkles className="size-2.5" />
          </span>
        </button>
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-baseline gap-2">
            <h1 className="min-w-0 truncate text-[15px] leading-tight font-semibold tracking-[-0.01em] text-ink" title={agent.name}>{agent.name}</h1>
            <span className="min-w-0 flex-1 truncate text-[13px] leading-tight text-ink-3" title={agent.role_title}>{agent.role_title}</span>
          </div>
          <div className="mt-0.5 flex min-w-0 items-center gap-1.5 overflow-hidden text-[11.5px] leading-tight whitespace-nowrap text-ink-3">
            <StatusDot status={agent.status} />
            <span className="min-w-0 truncate text-ink-2" title={statusLabel(agent.status)}>{statusLabel(agent.status)}</span>
            {thread?.interaction_mode === 'plan' && (
              <span className="chip shrink-0" data-tone="iris" title="Plan mode is on: read-only planning and architecture; write and shell tools are held back in Rust">
                <ListChecks className="size-3" /> Plan
              </span>
            )}
            <span className="truncate font-mono text-[11px] max-md:hidden" title={agent.primary_model}>· {agent.primary_model}</span>
            {agent.status === 'PAUSED' && (
              <button
                type="button"
                disabled={Boolean(state.busy[`agent:${agent.id}`])}
                onClick={() => void updateAgent(agent.id, { status: 'IDLE' })}
                className="chip-button shrink-0"
                data-tone="accent"
              >
                <Sunrise className="size-3" /> Wake
              </button>
            )}
          </div>
        </div>

        {thread && !activeTakeover && (
          <button
            type="button"
            onClick={() => void startTakeover()}
            disabled={takeoverBusy}
            className="ghost-button size-9 shrink-0 max-md:size-11"
            aria-label={`Take control of ${thread.title.trim() || currentThreadLabel}`}
            title="Take human control; Rust holds agent writes while you edit"
          >
            <HeartHandshake className="size-4" />
          </button>
        )}
        {thread && density !== 'compact' && (
          <div className="flex shrink-0 items-center gap-2" title="How full the model’s context window is">
            {density === 'full' && <span className="text-[11px] font-medium text-ink-3">Context</span>}
            {density === 'full' && (
              <div className="h-1.5 w-16 overflow-hidden rounded-full bg-sunken ring-1 ring-line ring-inset" role="progressbar" aria-label="Context window used" aria-valuenow={utilization} aria-valuemin={0} aria-valuemax={100}>
                <div className={cx('h-full rounded-full transition-all', utilization > 75 ? 'bg-[var(--warn-dot)]' : 'bg-accent-bright')} style={{ width: `${utilization}%` }} />
              </div>
            )}
            <span className="font-mono text-[11.5px] text-ink-2 tabular-nums">
              {utilization}%<span className="sr-only"> of context used</span>
            </span>
            <button
              type="button"
              onClick={() => void compactThread()}
              disabled={!thread || Boolean(state.busy.compact)}
              className="icon-button h-9 min-w-9 px-2"
              title="Compact provider context while preserving human-visible history"
            >
              <Shrink className="size-3.5" />
              {density === 'full' && <span>{state.busy.compact ? 'Compacting…' : 'Compact'}</span>}
            </button>
          </div>
        )}
        {thread && onToggleInspector && (
          <button
            type="button"
            onClick={onToggleInspector}
            aria-pressed={inspectorOpen}
            aria-label={inspectorOpen ? 'Hide workspace inspector' : 'Show workspace inspector'}
            title="Workspace inspector: Diff, Files & Checks (⌘I / Ctrl+I)"
            className={cx(
              'ghost-button size-9 shrink-0 max-md:size-11',
              inspectorOpen && 'bg-accent-soft text-accent',
            )}
          >
            <PanelRight className="size-4" />
          </button>
        )}
        {thread && <ThreadOrganizeMenu thread={thread} />}
      </div>

      {activeTakeover && (
        <div role="status" className="flex min-h-10 items-center gap-2 border-t border-line bg-warn-soft px-3 py-1.5 text-[12px] text-warn md:px-4">
          <HeartHandshake className="size-4 shrink-0" />
          <span className="min-w-0 flex-1 truncate font-medium">
            {activeTakeover.status === 'HUMAN_CONTROL' ? 'You have control — agent writes are held back in Rust.' : 'Human takeover is handshaking — agent writes are being held back.'}
          </span>
          <button type="button" onClick={() => void releaseActiveTakeover()} disabled={takeoverBusy} className="outline-button h-7 shrink-0 px-2 text-[11.5px] max-md:min-h-11 max-md:px-3">
            {takeoverBusy ? 'Releasing…' : 'Release control'}
          </button>
        </div>
      )}

      <div ref={tabRowRef} className={cx('flex min-h-11 items-stretch gap-1.5 px-2 md:min-h-10 md:px-4', density === 'compact' && 'flex-wrap gap-y-1 pb-1')}>
        <div className={cx('flex min-w-0 flex-1 items-stretch gap-1', density === 'compact' && 'min-w-full')}>
          <ThreadTabs
            agentName={agent.name}
            tabs={tabs}
            selectedThreadId={thread?.id}
            closingThreadId={closingThreadId}
            onSelect={selectThread}
            onClose={(tab) => void closeSideThread(tab)}
          />
          <div className="my-auto flex shrink-0 items-center"><NewThreadControl agent={agent} /></div>
        </div>
        <div className={cx('my-auto flex shrink-0 items-center gap-1 sm:gap-1.5', density === 'compact' && 'ml-auto')}>
          {thread && tabRowWidth >= 1000 && <ProjectBadge projectId={thread.project_id} />}
          {thread && <ThreadExecutionSwitcher thread={thread} density={density} />}
          {thread && <ThreadTrustBadge sandbox={sandbox} effectivePolicy={effectivePolicy} policyHint={policyHint} widest={widest} projectId={thread.project_id} density={density} />}
        </div>
      </div>
    </header>
  );
}
