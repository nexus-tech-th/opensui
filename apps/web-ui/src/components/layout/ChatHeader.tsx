import { useEffect, useState } from 'react';
import { GitBranch, HeartHandshake, History, Menu, ShieldCheck, ShieldQuestion, Shrink, Sunrise, Wand2 } from 'lucide-react';
import { cx, percent, statusLabel } from '../../lib/utils';
import { accessPolicyLabel, ACCESS_POLICY_LABELS, activeSandboxTierLabel, providerColor, sandboxTierShortName } from '../../lib/wire';
import { useWorkspace, type WorkspaceState } from '../../state/workspace';
import type { AccessPolicy, DelegatedTask, Thread } from '../../types/protocol';
import { DropletView } from '../sui-droplet-3d';
import { StatusDot } from '../ui/primitives';
import { useOrganizedThread } from './threadOrganization';
import { PlanModeToggle, ThreadOrganizeMenu } from './ThreadOrganizeMenu';
import { NewThreadControl, ProjectBadge, ThreadExecutionSwitcher } from './ChatThreadControls';
import { CheckpointsRecoveryModal } from './CheckpointsRecoveryModal';

const RUNNING_STATES: DelegatedTask['work_state'][] = ['working', 'waiting_for_children', 'compacting', 'rate_limit_waiting'];
const ACTIVE_TAKEOVER_STATES = new Set(['HANDOFF_PENDING', 'HUMAN_CONTROL', 'RESUME_RECONCILIATION']);
const ACCESS_POLICY_RANK: Record<AccessPolicy, number> = {
  WORKSPACE_ONLY: 0,
  ASK_FIRST: 1,
  AUTONOMOUS_PR: 2,
  FULL_AUTO_MERGE: 3,
};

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
    .filter((thread) => thread.agent_id === agentId && thread.relationship_to_parent !== 'subagent')
    .sort((a, b) => a.created_at.localeCompare(b.created_at));
  // Only the first root thread is the main chat; every other tab keeps its own title.
  const main = mine.find((thread) => thread.relationship_to_parent === 'root');
  return [
    ...(main ? [{ thread: main, label: 'Main Chat' }] : []),
    ...mine
      .filter((thread) => thread.id !== main?.id)
      .map((thread) => ({ thread, label: thread.title.trim() || 'Side thread' })),
  ];
}

export function ChatHeader() {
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
  const [recoveryOpen, setRecoveryOpen] = useState(false);
  const agent = state.agents.find((item) => item.id === state.selectedAgentId);
  const tabs = agent ? threadTabs(state.threads, agent.id) : [];
  const canonicalThread = agent ? state.threads.find((item) => item.id === state.selectedThreadId) ?? tabs[0]?.thread : undefined;
  const thread = useOrganizedThread(canonicalThread);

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
  const running = (thread ? state.delegationsByThread[thread.id] ?? [] : []).filter((task) => RUNNING_STATES.includes(task.work_state));
  const effectivePolicy = effectiveAccessPolicy(agent.access_policy, thread);
  const widest = effectivePolicy === 'FULL_AUTO_MERGE';
  const policyHint = thread?.interaction_mode === 'plan'
    ? 'Plan mode narrows this thread to Workspace only in Rust.'
    : thread && thread.permission_ceiling !== agent.access_policy
      ? `${ACCESS_POLICY_LABELS[effectivePolicy]?.hint ?? ''} Effective ceiling combines agent policy (${accessPolicyLabel(agent.access_policy)}) and thread ceiling (${accessPolicyLabel(thread.permission_ceiling)}).`.trim()
      : ACCESS_POLICY_LABELS[effectivePolicy]?.hint;

  return (
    <header className="z-20 shrink-0 border-b border-line">
      <div className="flex h-[52px] items-center gap-2.5 px-3 md:h-14 md:px-4">
        {menu}
        <button
          type="button"
          onClick={() => openStudio(agent.id)}
          className="relative size-10 shrink-0 rounded-xl hover:bg-hover"
          aria-label={`Customize ${agent.name} in the 3D Droplet Studio`}
          title="Open 3D Droplet Studio"
        >
          <DropletView
            size="md"
            config={agent.droplet_config}
            status={agent.status}
            orbitColors={running.map((task) => providerColor(task.provider ?? state.threads.find((item) => item.id === task.child_thread_id)?.provider))}
            className="absolute inset-0"
            label={`${agent.name} living avatar`}
          />
        </button>
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-baseline gap-2">
            <h1 className="min-w-0 truncate text-[15px] leading-tight font-semibold tracking-[-0.01em] text-ink" title={agent.name}>{agent.name}</h1>
            <span className="min-w-0 flex-1 truncate text-[13px] leading-tight text-ink-3" title={agent.role_title}>{agent.role_title}</span>
          </div>
          <div className="mt-0.5 flex min-w-0 items-center gap-1.5 overflow-hidden text-[11.5px] leading-tight whitespace-nowrap text-ink-3">
            <StatusDot status={agent.status} />
            <span className="text-ink-2">{statusLabel(agent.status)}</span>
            <span aria-hidden>·</span>
            <span className="truncate font-mono text-[11px] max-md:hidden" title={agent.primary_model}>{agent.primary_model}</span>
            {/* On a phone the access ceiling matters more than the model name. */}
            <span className={cx('truncate md:hidden', widest && 'font-semibold text-warn')} title={policyHint ?? accessPolicyLabel(effectivePolicy)}>{accessPolicyLabel(effectivePolicy)}</span>
            {agent.status === 'PAUSED' && (
              <button
                type="button"
                disabled={Boolean(state.busy[`agent:${agent.id}`])}
                onClick={() => void updateAgent(agent.id, { status: 'IDLE' })}
                className="chip shrink-0 cursor-pointer"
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
            className="ghost-button size-8 shrink-0 max-md:size-11"
            aria-label={`Take control of ${thread.title || 'thread'}`}
            title="Take human control; Rust holds agent writes while you edit"
          >
            <HeartHandshake className="size-4" />
          </button>
        )}
        {thread && <PlanModeToggle thread={thread} className="max-[419px]:hidden" />}
        <div className="hidden shrink-0 items-center gap-2 md:flex" title="How full the model’s context window is">
          <span className="eyebrow hidden lg:inline">Context</span>
          <div className="hidden h-1.5 w-16 overflow-hidden rounded-full bg-sunken ring-1 ring-line ring-inset lg:block" role="progressbar" aria-label="Context window used" aria-valuenow={utilization} aria-valuemin={0} aria-valuemax={100}>
            <div className={cx('h-full rounded-full transition-all', utilization > 75 ? 'bg-[var(--warn-dot)]' : 'bg-accent-bright')} style={{ width: `${utilization}%` }} />
          </div>
          <span className="font-mono text-[11.5px] text-ink-2 tabular-nums lg:w-8">
            {utilization}%<span className="sr-only"> of context used</span>
          </span>
          <button
            type="button"
            onClick={() => void compactThread()}
            disabled={!thread || Boolean(state.busy.compact)}
            className="icon-button h-8 min-w-8 px-2 lg:px-2.5"
            title="Compact provider context while preserving human-visible history"
          >
            <Shrink className="size-3.5" />
            <span className="max-lg:sr-only">{state.busy.compact ? 'Compacting…' : 'Compact'}</span>
          </button>
        </div>
        <button type="button" onClick={() => openStudio(agent.id)} className="ghost-button size-8 shrink-0 max-md:hidden" aria-label="Customize droplet" title="Customize droplet">
          <Wand2 className="size-4" />
        </button>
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

      <div className="flex h-10 items-stretch gap-2 px-3 md:h-9 md:px-4">
        <div className="tab-strip flex min-w-0 flex-1 items-stretch gap-1 overflow-x-auto">
          <nav className="flex shrink-0 items-stretch gap-1" aria-label={`${agent.name} threads`}>
            {tabs.map((tab) => {
              const selected = tab.thread.id === thread?.id;
              return (
                <button
                  key={tab.thread.id}
                  type="button"
                  onClick={() => selectThread(tab.thread.id)}
                  aria-current={selected ? 'page' : undefined}
                  title={tab.thread.worktree_branch ? `${tab.label} — ${tab.thread.worktree_branch}` : tab.label}
                  className={cx(
                    'relative flex max-w-48 shrink-0 items-center gap-1.5 px-2 text-[12.5px] transition-colors',
                    selected ? 'font-semibold text-ink' : 'font-medium text-ink-3 hover:text-ink',
                  )}
                >
                  {tab.thread.relationship_to_parent === 'fork' && <GitBranch className="size-3 shrink-0 text-ink-3" aria-hidden />}
                  <span className="truncate">{tab.label}</span>
                  {selected && <span className="absolute inset-x-1 bottom-0 h-0.5 rounded-full bg-accent-bright" aria-hidden />}
                </button>
              );
            })}
          </nav>
          <div className="my-auto flex shrink-0 items-center"><NewThreadControl agent={agent} /></div>
        </div>
        {/* Outside the scrolling strip, so the trust badge can never be swiped or clipped away. */}
        <div className="my-auto flex shrink-0 items-center gap-1.5">
          {thread && <ProjectBadge projectId={thread.project_id} />}
          {thread && <ThreadExecutionSwitcher thread={thread} agent={agent} />}
          {thread && (
            <button type="button" onClick={() => setRecoveryOpen(true)} className="ghost-button size-7 max-md:size-11" aria-label="Open checkpoints and worktree recovery" title="Checkpoints & worktree recovery">
              <History className="size-4" />
            </button>
          )}
          <span className="chip whitespace-nowrap" data-tone={sandbox.known ? 'accent' : undefined} title={sandbox.title}>
            {sandbox.known ? <ShieldCheck className="size-3" /> : <ShieldQuestion className="size-3" />}
            <span className="max-lg:sr-only">{sandbox.text}</span>
            <span className="lg:hidden" aria-hidden>{sandbox.short}</span>
          </span>
          <span className="chip whitespace-nowrap max-md:hidden" data-tone={widest ? 'warn' : undefined} title={policyHint}>
            Access: {accessPolicyLabel(effectivePolicy)}
          </span>
        </div>
      </div>
    {thread && <CheckpointsRecoveryModal thread={thread} open={recoveryOpen} onClose={() => setRecoveryOpen(false)} />}
    </header>
  );
}
