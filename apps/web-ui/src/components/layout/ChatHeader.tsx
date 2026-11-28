import { Menu, Plus, ShieldCheck, ShieldQuestion, Shrink, Sparkles, Sunrise } from 'lucide-react';
import { cx, percent, statusLabel } from '../../lib/utils';
import { accessPolicyLabel, ACCESS_POLICY_LABELS, activeSandboxTierLabel, providerColor, sandboxTierShortName } from '../../lib/wire';
import { useWorkspace, type WorkspaceState } from '../../state/workspace';
import type { DelegatedTask, Thread } from '../../types/protocol';
import { DropletView } from '../sui-droplet-3d';

const RUNNING_STATES: DelegatedTask['work_state'][] = ['working', 'waiting_for_children', 'compacting', 'rate_limit_waiting'];

/** What we actually know: a probe of the daemon host, not a per-turn guarantee. */
export function sandboxBadge(state: Pick<WorkspaceState, 'connectionMode' | 'sandboxCapabilities'>): { text: string; title: string; known: boolean } {
  if (state.connectionMode === 'demo') {
    return { text: 'Demo · no real sandbox', title: 'The offline demo runs nothing, so nothing is sandboxed.', known: false };
  }
  const capabilities = state.sandboxCapabilities;
  if (!capabilities) {
    return { text: 'Sandbox: unknown', title: 'The daemon has not reported its sandbox capabilities.', known: false };
  }
  return {
    text: `Host sandbox: ${sandboxTierShortName(capabilities.active_tier)}`,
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
  const { state, selectThread, createSideThread, compactThread, openStudio, setSidebarOpen, updateAgent } = useWorkspace();
  const agent = state.agents.find((item) => item.id === state.selectedAgentId);

  if (!agent) {
    return (
      <header className="glass-panel z-20 flex min-h-20 items-center gap-3 rounded-b-[1.6rem] px-4">
        <button type="button" className="icon-button size-9 md:hidden" onClick={() => setSidebarOpen(true)} aria-label="Open sidebar">
          <Menu className="size-5" />
        </button>
        <div className="text-sm font-bold text-slate-500">Your team lives here once you summon a droplet.</div>
      </header>
    );
  }

  const tabs = threadTabs(state.threads, agent.id);
  const thread = state.threads.find((item) => item.id === state.selectedThreadId) ?? tabs[0]?.thread;
  const utilization = thread ? percent(thread.context_tokens_used, thread.context_tokens_limit) : 0;
  const sandbox = sandboxBadge(state);
  const running = (thread ? state.delegationsByThread[thread.id] ?? [] : []).filter((task) => RUNNING_STATES.includes(task.work_state));
  const widest = agent.access_policy === 'FULL_AUTO_MERGE';

  return (
    <header className="glass-panel z-20 shrink-0 rounded-b-[1.6rem] px-3 py-2.5 md:px-4">
      <div className="flex items-center gap-3">
        <button type="button" className="icon-button size-9 md:hidden" onClick={() => setSidebarOpen(true)} aria-label="Open sidebar">
          <Menu className="size-5" />
        </button>
        <button
          type="button"
          onClick={() => openStudio(agent.id)}
          className="relative size-14 shrink-0 rounded-3xl transition hover:scale-[1.03]"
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
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <h1 className="truncate text-lg font-black tracking-tight text-slate-900">{agent.name}</h1>
            <span className="text-sm font-bold text-slate-500">{agent.role_title}</span>
            <span className="rounded-full border border-sky-200 bg-sky-50/80 px-2 py-0.5 text-[11px] font-black text-sky-700">{agent.primary_model}</span>
            <span
              className={cx(
                'inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-black',
                sandbox.known ? 'border-sky-200 bg-white/70 text-sky-800' : 'border-slate-200 bg-slate-50/80 text-slate-500',
              )}
              title={sandbox.title}
            >
              {sandbox.known ? <ShieldCheck className="size-3.5" /> : <ShieldQuestion className="size-3.5" />}
              {sandbox.text}
            </span>
          </div>
          <div className="mt-1 flex flex-wrap items-center gap-2 text-[11px] font-bold text-slate-500">
            <span className="inline-flex items-center gap-1">
              <span className={cx('size-2 rounded-full', agent.status === 'PAUSED' ? 'bg-slate-300' : 'animate-pulse-soft bg-emerald-400')} />
              {statusLabel(agent.status)}
            </span>
            <span aria-hidden>·</span>
            <span
              className={cx(widest && 'rounded-full bg-amber-100 px-2 py-0.5 font-black text-amber-800')}
              title={ACCESS_POLICY_LABELS[agent.access_policy]?.hint}
            >
              Access: {accessPolicyLabel(agent.access_policy)}
            </span>
            {agent.status === 'PAUSED' && (
              <button
                type="button"
                disabled={Boolean(state.busy[`agent:${agent.id}`])}
                onClick={() => void updateAgent(agent.id, { status: 'IDLE' })}
                className="inline-flex items-center gap-1 rounded-full bg-sky-100 px-2 py-0.5 font-black text-sky-800 hover:bg-sky-200"
              >
                <Sunrise className="size-3" /> Wake
              </button>
            )}
          </div>
        </div>
        <div className="hidden min-w-40 items-center gap-2 md:flex">
          <div className="min-w-0 flex-1">
            <div className="mb-1 flex items-center justify-between gap-2 text-[10px] font-black text-slate-500 uppercase">
              <span>Context</span>
              <span>{utilization}%</span>
            </div>
            <div className="h-2.5 overflow-hidden rounded-full bg-white/70 shadow-inner" role="progressbar" aria-label="Context window used" aria-valuenow={utilization} aria-valuemin={0} aria-valuemax={100}>
              <div
                className={cx('h-full rounded-full transition-all', utilization > 75 ? 'bg-gradient-to-r from-amber-300 to-rose-400' : 'bg-gradient-to-r from-sky-300 to-cyan-400')}
                style={{ width: `${utilization}%` }}
              />
            </div>
          </div>
          <button
            type="button"
            onClick={() => void compactThread()}
            disabled={!thread || Boolean(state.busy.compact)}
            className="icon-button h-8 rounded-full px-2.5 text-[11px] font-black"
            title="Compact provider context while preserving human-visible history"
          >
            <Shrink className="mr-1 size-3.5" />
            {state.busy.compact ? 'Compacting…' : 'Compact Now'}
          </button>
        </div>
      </div>
      <div className="mt-2 flex items-center gap-1 overflow-x-auto px-0.5 py-0.5">
        <nav className="flex items-center gap-1" aria-label={`${agent.name} threads`}>
          {tabs.map((tab) => (
            <button
              key={tab.thread.id}
              type="button"
              onClick={() => selectThread(tab.thread.id)}
              aria-current={tab.thread.id === thread?.id ? 'page' : undefined}
              title={tab.thread.worktree_branch ?? tab.label}
              className={cx(
                'max-w-44 shrink-0 truncate rounded-full border px-3 py-1.5 text-xs font-black transition',
                tab.thread.id === thread?.id
                  ? 'border-sky-300 bg-sky-100 text-sky-800 shadow-sm'
                  : 'border-white/60 bg-white/35 text-slate-500 hover:bg-white/70',
              )}
            >
              {tab.label}
            </button>
          ))}
        </nav>
        <button
          type="button"
          onClick={() => void createSideThread()}
          disabled={Boolean(state.busy.fork)}
          className="icon-button size-8 shrink-0"
          aria-label="Branch a side thread"
          title="Branch a side thread from this chat"
        >
          <Plus className="size-4" />
        </button>
        <button type="button" onClick={() => openStudio(agent.id)} className="ml-auto hidden shrink-0 items-center gap-1 rounded-full bg-white/35 px-2.5 py-1 text-[11px] font-black text-sky-700 transition hover:bg-white/70 sm:flex">
          <Sparkles className="size-3.5" />
          Customize droplet
        </button>
      </div>
    </header>
  );
}
