import { useState } from 'react';
import { Bell, ChevronDown, ChevronRight, Folder, Pin, Plus, RefreshCw, Sparkles, X, Zap } from 'lucide-react';
import { cx, hexToRgba, isActiveStatus, statusLabel, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Agent } from '../../types/protocol';
import { DropletView } from '../sui-droplet-3d';

interface FolderNode {
  id: string;
  name: string;
  agentIds?: string[];
  children?: FolderNode[];
}

const folderTree: FolderNode[] = [
  {
    id: 'mobile-team',
    name: 'Mobile Parity Team',
    children: [
      {
        id: 'ios-android-sync',
        name: '# ios-android-sync',
        agentIds: ['agent_kori'],
        children: [
          { id: 'device-evidence', name: '# device-evidence', agentIds: ['agent_mizu'] },
          { id: 'ios-watchtower', name: '# ios-watchtower', agentIds: ['agent_aqua'] },
        ],
      },
    ],
  },
  {
    id: 'backend-team',
    name: 'Backend Team',
    children: [
      { id: 'control-plane', name: '# control-plane', agentIds: ['agent_sora'] },
      { id: 'quality-guild', name: '# quality-guild', children: [{ id: 'reviewers', name: '# reviewers', agentIds: ['agent_sora', 'agent_mizu'] }] },
    ],
  },
];

function AgentRow({ agent, compact = false }: { agent: Agent; compact?: boolean }) {
  const { state, selectAgent } = useWorkspace();
  const selected = state.selectedAgentId === agent.id;
  return (
    <button
      type="button"
      onClick={() => selectAgent(agent.id)}
      className={cx(
        'group flex w-full items-center gap-2.5 rounded-2xl border px-2 py-1.5 text-left transition-all hover:-translate-y-0.5 hover:bg-white/70',
        selected ? 'border-sky-300 bg-white/80 shadow-md shadow-sky-200/40' : 'border-transparent bg-white/25',
        compact && 'py-1',
      )}
    >
      <div className="relative size-11 shrink-0">
        <DropletView config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} droplet`} />
        <span
          className={cx('absolute right-0 bottom-0 size-2.5 rounded-full ring-2 ring-white', isActiveStatus(agent.status) ? 'bg-emerald-400 animate-pulse-soft' : 'bg-sky-300')}
        />
      </div>
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-1.5">
          <span className="truncate text-sm font-black text-slate-800">{agent.name}</span>
          <span className="rounded-full px-1.5 py-0.5 text-[9px] font-black" style={{ background: hexToRgba(agent.droplet_config.primary_color, 0.18), color: '#27627f' }}>
            {agent.primary_provider.replace('claude-code', 'claude')}
          </span>
        </span>
        <span className="block truncate text-[11px] font-semibold text-slate-500">{compact ? statusLabel(agent.status) : agent.role_title}</span>
      </span>
    </button>
  );
}

function SectionTitle({ icon: Icon, label, count }: { icon: typeof Bell; label: string; count?: number }) {
  return (
    <div className="mt-4 mb-1.5 flex items-center gap-1.5 px-1 text-[11px] font-black tracking-[0.12em] text-sky-800/70 uppercase">
      <Icon className="size-3.5" />
      <span>{label}</span>
      {typeof count === 'number' && count > 0 && <span className="rounded-full bg-rose-400 px-1.5 py-0.5 text-[10px] text-white">{count}</span>}
    </div>
  );
}

function FolderNodeView({ node, depth, open, toggle }: { node: FolderNode; depth: number; open: Record<string, boolean>; toggle: (id: string, expanded: boolean) => void }) {
  const { state } = useWorkspace();
  const expanded = open[node.id] ?? depth < 2;
  const agents = (node.agentIds ?? [])
    .map((id) => state.agents.find((agent) => agent.id === id))
    .filter((agent): agent is Agent => Boolean(agent));
  const extraAgents = depth === 0 && node.id === 'mobile-team' ? state.agents.filter((agent) => !folderTree.some((root) => JSON.stringify(root).includes(agent.id))) : [];

  return (
    <div className="select-none">
      <button
        type="button"
        onClick={() => toggle(node.id, expanded)}
        className="flex w-full items-center gap-1.5 rounded-xl px-1.5 py-1 text-left text-xs font-black text-slate-600 transition hover:bg-white/55"
        style={{ paddingLeft: `${depth * 12 + 6}px` }}
      >
        {expanded ? <ChevronDown className="size-3.5 text-sky-500" /> : <ChevronRight className="size-3.5 text-sky-500" />}
        <Folder className="size-3.5 text-sky-400" />
        <span className="truncate">{node.name}</span>
      </button>
      {expanded && (
        <div className="space-y-1" style={{ marginLeft: `${depth * 8}px` }}>
          {[...agents, ...extraAgents].map((agent) => (
            <AgentRow key={`${node.id}-${agent.id}`} agent={agent} compact />
          ))}
          {node.children?.map((child) => <FolderNodeView key={child.id} node={child} depth={depth + 1} open={open} toggle={toggle} />)}
        </div>
      )}
    </div>
  );
}

export function Sidebar() {
  const { state, setActiveView, openStudio, setSidebarOpen, refreshWorkspace } = useWorkspace();
  const [openFolders, setOpenFolders] = useState<Record<string, boolean>>({ 'mobile-team': true, 'ios-android-sync': true, 'backend-team': true });
  const openAttention = state.attention.filter((item) => !item.resolved_at);
  const workingAgents = state.agents.filter((agent) => isActiveStatus(agent.status) || ['ROUTINE_CHECKING', 'PLANNING', 'COMPACTING', 'FAILOVER_SWITCHING', 'RATE_LIMIT_WAITING', 'WAITING_TEAMMATE'].includes(agent.status));
  const pinnedAgents = state.agents.filter((agent) => ['agent_kori', 'agent_sora'].includes(agent.id));

  const toggle = (id: string, expanded: boolean) => setOpenFolders((current) => ({ ...current, [id]: !expanded }));

  return (
    <>
      <div
        className={cx('fixed inset-0 z-40 bg-sky-950/25 backdrop-blur-sm transition-opacity md:hidden', state.sidebarOpen ? 'opacity-100' : 'pointer-events-none opacity-0')}
        onClick={() => setSidebarOpen(false)}
      />
      <aside
        className={cx(
          'glass-panel z-50 flex h-full w-[280px] shrink-0 flex-col overflow-hidden border-r border-white/50 transition-transform duration-300 md:relative md:z-20 md:translate-x-0',
          'fixed inset-y-0 left-14 rounded-r-[1.5rem] md:rounded-none',
          state.sidebarOpen ? 'translate-x-0' : '-translate-x-[calc(100%+3.5rem)] md:translate-x-0',
        )}
      >
        <div className="flex items-center justify-between border-b border-white/45 px-4 py-3">
          <div className="min-w-0">
            <div className="text-sm font-black text-slate-800">OpenSUI 水</div>
            <div className="mt-1 flex items-center gap-1.5">
              <span
                className={cx(
                  'inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-black uppercase',
                  state.connectionMode === 'live'
                    ? 'bg-emerald-100 text-emerald-700'
                    : state.connectionMode === 'demo'
                      ? 'bg-amber-100 text-amber-700'
                      : 'bg-sky-100 text-sky-700',
                )}
                title={state.connectionNote ?? 'Connection state'}
              >
                <span className={cx('size-1.5 rounded-full', state.connectionMode === 'live' ? 'bg-emerald-500 animate-pulse-soft' : state.connectionMode === 'demo' ? 'bg-amber-500' : 'bg-sky-500 animate-pulse-soft')} />
                {state.connectionMode === 'live' ? 'Live' : state.connectionMode === 'demo' ? 'Demo' : 'Linking'}
              </span>
              <span className="truncate text-[10px] font-bold text-sky-700/70">{state.connectionMode === 'live' ? 'daemon' : state.connectionMode === 'demo' ? 'rich offline' : 'connecting…'}</span>
            </div>
          </div>
          <div className="flex items-center gap-1">
            <button
              type="button"
              className="icon-button size-8"
              onClick={() => void refreshWorkspace()}
              disabled={state.refreshing}
              aria-label="Refresh live workspace data"
              title={state.lastRefreshAt ? `Last refreshed ${timeAgo(state.lastRefreshAt)}` : 'Refresh workspace data'}
            >
              <RefreshCw className={cx('size-4', state.refreshing && 'animate-spin')} />
            </button>
            <button type="button" className="icon-button size-8 md:hidden" onClick={() => setSidebarOpen(false)} aria-label="Close sidebar">
              <X className="size-4" />
            </button>
          </div>
        </div>
        <div className="sidebar-scroll min-h-0 flex-1 overflow-y-auto px-2.5 pb-3">
          <SectionTitle icon={Bell} label="Needs You" count={openAttention.length} />
          <button
            type="button"
            onClick={() => setActiveView('attention')}
            className={cx(
              'w-full rounded-2xl border p-2.5 text-left transition hover:-translate-y-0.5',
              state.activeView === 'attention' ? 'border-rose-300 bg-rose-50/90 shadow-md shadow-rose-100' : 'border-rose-100 bg-white/45',
            )}
          >
            <div className="flex items-center justify-between gap-2">
              <span className="text-sm font-black text-slate-800">🔔 Attention inbox</span>
              <span className="rounded-full bg-rose-400 px-2 py-0.5 text-xs font-black text-white">{openAttention.length}</span>
            </div>
            <div className="mt-1 line-clamp-2 text-xs font-semibold text-slate-500">
              {openAttention[0]?.title ?? 'Nothing needs you — the droplets are quietly working.'}
            </div>
          </button>

          <SectionTitle icon={Zap} label="Working Now" />
          <div className="space-y-1.5">
            {workingAgents.map((agent) => <AgentRow key={`working-${agent.id}`} agent={agent} />)}
            {workingAgents.length === 0 && <div className="rounded-2xl bg-white/35 p-3 text-xs font-bold text-slate-500">All droplets are resting.</div>}
          </div>

          <SectionTitle icon={Pin} label="Pinned Teammates" />
          <div className="space-y-1.5">
            {pinnedAgents.map((agent) => <AgentRow key={`pinned-${agent.id}`} agent={agent} compact />)}
          </div>

          <SectionTitle icon={Folder} label="Folders" />
          <div className="space-y-0.5">
            {folderTree.map((node) => <FolderNodeView key={node.id} node={node} depth={0} open={openFolders} toggle={toggle} />)}
          </div>
        </div>
        <div className="border-t border-white/45 p-3">
          <button type="button" onClick={() => openStudio(null)} className="cute-button flex w-full items-center justify-center gap-2 px-4 py-2.5 text-sm font-black">
            <Plus className="size-4" />
            Summon New Droplet
            <Sparkles className="size-4" />
          </button>
        </div>
      </aside>
    </>
  );
}
