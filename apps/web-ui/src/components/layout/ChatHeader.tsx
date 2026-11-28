import { Menu, Plus, ShieldCheck, Shrink, Sparkles } from 'lucide-react';
import { cx, percent, statusLabel } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import { DropletView } from '../sui-droplet-3d';

function sandboxLabel(connection: string, provider: string): string {
  if (connection === 'demo' || provider === 'mock') return 'Tier 2 demo sandbox';
  return 'Sandbox: server default';
}

export function ChatHeader() {
  const { state, selectThread, createSideThread, compactThread, openStudio, setSidebarOpen } = useWorkspace();
  const agent = state.agents.find((item) => item.id === state.selectedAgentId);
  const threads = state.threads
    .filter((thread) => thread.agent_id === agent?.id)
    .sort((a, b) => (a.relationship_to_parent === 'root' ? -1 : 1) - (b.relationship_to_parent === 'root' ? -1 : 1) || a.created_at.localeCompare(b.created_at));
  const thread = state.threads.find((item) => item.id === state.selectedThreadId) ?? threads[0];
  const utilization = thread ? percent(thread.context_tokens_used, thread.context_tokens_limit) : 0;

  if (!agent) {
    return (
      <header className="glass-panel z-20 flex min-h-24 items-center justify-center rounded-b-[1.6rem] px-4">
        <div className="text-sm font-bold text-slate-500">Summon your first droplet to begin.</div>
      </header>
    );
  }

  return (
    <header className="glass-panel z-20 shrink-0 rounded-b-[1.6rem] px-3 py-2.5 md:px-4">
      <div className="flex items-center gap-3">
        <button type="button" className="icon-button size-9 md:hidden" onClick={() => setSidebarOpen(true)} aria-label="Open sidebar">
          <Menu className="size-5" />
        </button>
        <button type="button" onClick={() => openStudio(agent.id)} className="relative size-14 shrink-0 rounded-3xl transition hover:scale-[1.03]" title="Open 3D Droplet Studio">
          <DropletView config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} living avatar`} />
        </button>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <h1 className="truncate text-lg font-black tracking-tight text-slate-900">{agent.name}</h1>
            <span className="text-sm font-bold text-slate-500">{agent.role_title}</span>
            <span className="rounded-full border border-sky-200 bg-sky-50/80 px-2 py-0.5 text-[11px] font-black text-sky-700">{agent.primary_model}</span>
            <span className="inline-flex items-center gap-1 rounded-full border border-emerald-200 bg-emerald-50/80 px-2 py-0.5 text-[11px] font-black text-emerald-700" title="The backend wire type does not yet expose a per-agent sandbox field; this label avoids overclaiming live deployments.">
              <ShieldCheck className="size-3.5" />
              {sandboxLabel(state.connectionMode, agent.primary_provider)}
            </span>
          </div>
          <div className="mt-1 flex items-center gap-2 text-[11px] font-bold text-slate-500">
            <span className="inline-flex items-center gap-1">
              <span className={cx('size-2 rounded-full', agent.status === 'PAUSED' ? 'bg-slate-300' : 'bg-emerald-400 animate-pulse-soft')} />
              {statusLabel(agent.status)}
            </span>
            <span>·</span>
            <span>{agent.access_policy.toLowerCase().replaceAll('_', ' ')}</span>
          </div>
        </div>
        <div className="hidden min-w-40 items-center gap-2 md:flex">
          <div className="min-w-0 flex-1">
            <div className="mb-1 flex items-center justify-between text-[10px] font-black text-slate-500 uppercase">
              <span>Context</span>
              <span>{utilization}%</span>
            </div>
            <div className="h-2.5 overflow-hidden rounded-full bg-white/70 shadow-inner">
              <div
                className={cx('h-full rounded-full transition-all', utilization > 75 ? 'bg-gradient-to-r from-amber-300 to-rose-400' : 'bg-gradient-to-r from-sky-300 to-cyan-400')}
                style={{ width: `${utilization}%` }}
              />
            </div>
          </div>
          <button type="button" onClick={() => void compactThread()} className="icon-button h-8 rounded-full px-2.5 text-[11px] font-black" title="Compact provider context while preserving human-visible history">
            <Shrink className="mr-1 size-3.5" />
            Compact Now
          </button>
        </div>
      </div>
      <div className="mt-2 flex items-center gap-1 overflow-x-auto pb-1">
        {threads.map((item) => (
          <button
            key={item.id}
            type="button"
            onClick={() => selectThread(item.id)}
            className={cx(
              'max-w-44 shrink-0 truncate rounded-full border px-3 py-1.5 text-xs font-black transition',
              item.id === thread?.id
                ? 'border-sky-300 bg-sky-100 text-sky-800 shadow-sm'
                : 'border-white/60 bg-white/35 text-slate-500 hover:bg-white/70',
            )}
          >
            {item.relationship_to_parent === 'root' ? 'Main Chat' : item.title}
          </button>
        ))}
        <button
          type="button"
          onClick={() => void createSideThread()}
          className="icon-button size-8 shrink-0"
          title="Branch a side thread in its own worktree"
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
