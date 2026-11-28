import { useMemo, useRef, useState } from 'react';
import { Bell, ChevronDown, ChevronRight, Folder, Moon, Pin, PinOff, Plus, RefreshCw, Sparkles, X, Zap } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { demoFolderTree } from '../../lib/demo-data';
import { cx, hexToRgba, isActiveStatus, statusLabel, timeAgo } from '../../lib/utils';
import { effectivePinnedIds, useWorkspace, type WorkspaceState } from '../../state/workspace';
import type { Agent, AgentStatus } from '../../types/protocol';
import { DropletView, useDropletOccluder } from '../sui-droplet-3d';
import { PanelError } from '../ui/PanelError';
import { deriveWorkspaceFolders, type FolderNode } from './folders';

const BUSY_STATUSES: AgentStatus[] = [
  'ROUTINE_CHECKING',
  'PLANNING',
  'COMPACTING',
  'FAILOVER_SWITCHING',
  'RATE_LIMIT_WAITING',
  'WAITING_TEAMMATE',
];

function AgentRow({ agent, compact = false, pinned }: { agent: Agent; compact?: boolean; pinned: boolean }) {
  const { state, selectAgent, togglePin } = useWorkspace();
  const selected = state.selectedAgentId === agent.id;
  return (
    <div className="group relative">
      <button
        type="button"
        onClick={() => selectAgent(agent.id)}
        aria-current={selected ? 'true' : undefined}
        className={cx(
          'flex w-full items-center gap-2.5 rounded-2xl border py-1.5 pr-8 pl-2 text-left transition-all hover:-translate-y-0.5 hover:bg-white/70',
          selected ? 'border-sky-300 bg-white/80 shadow-md shadow-sky-200/40' : 'border-transparent bg-white/25',
          compact && 'py-1',
        )}
      >
        <span className="relative block size-11 shrink-0">
          <DropletView size="sm" config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} droplet`} />
          <span
            className={cx('absolute right-0 bottom-0 size-2.5 rounded-full ring-2 ring-white', isActiveStatus(agent.status) ? 'animate-pulse-soft bg-emerald-400' : 'bg-sky-300')}
          />
        </span>
        <span className="min-w-0 flex-1">
          <span className="flex items-center gap-1.5">
            <span className="truncate text-sm font-black text-slate-800">{agent.name}</span>
            <span className="shrink-0 rounded-full px-1.5 py-0.5 text-[9px] font-black" style={{ background: hexToRgba(agent.droplet_config.primary_color, 0.18), color: '#27627f' }}>
              {agent.primary_provider.replace('claude-code', 'claude')}
            </span>
          </span>
          <span className="block truncate text-[11px] font-semibold text-slate-500">{compact ? statusLabel(agent.status) : agent.role_title}</span>
        </span>
      </button>
      <button
        type="button"
        onClick={() => togglePin(agent.id)}
        aria-label={`${pinned ? 'Unpin' : 'Pin'} ${agent.name}`}
        aria-pressed={pinned}
        className={cx(
          'absolute top-1/2 right-1.5 grid size-6 -translate-y-1/2 place-items-center rounded-full text-sky-600 transition hover:bg-white focus-visible:opacity-100',
          pinned ? 'opacity-70' : 'opacity-0 group-focus-within:opacity-100 group-hover:opacity-100',
        )}
      >
        {pinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />}
      </button>
    </div>
  );
}

function SectionTitle({ icon: Icon, label, count }: { icon: typeof Bell; label: string; count?: number }) {
  return (
    <h2 className="mt-4 mb-1.5 flex items-center gap-1.5 px-1 text-[11px] font-black tracking-[0.12em] text-sky-800/70 uppercase">
      <Icon className="size-3.5" aria-hidden />
      <span>{label}</span>
      {typeof count === 'number' && count > 0 && <span className="rounded-full bg-rose-400 px-1.5 py-0.5 text-[10px] text-white">{count}</span>}
    </h2>
  );
}

function Hint({ children }: { children: React.ReactNode }) {
  return <div className="rounded-2xl bg-white/35 p-3 text-xs font-bold text-slate-500">{children}</div>;
}

function FolderNodeView({
  node,
  depth,
  open,
  toggle,
  pinnedIds,
}: {
  node: FolderNode;
  depth: number;
  open: Record<string, boolean>;
  toggle: (id: string, expanded: boolean) => void;
  pinnedIds: string[];
}) {
  const { state } = useWorkspace();
  const expanded = open[node.id] ?? depth < 2;
  const agents = node.agentIds
    .map((id) => state.agents.find((agent) => agent.id === id))
    .filter((agent): agent is Agent => Boolean(agent));

  return (
    <div className="select-none">
      <button
        type="button"
        onClick={() => toggle(node.id, expanded)}
        aria-expanded={expanded}
        className="flex w-full items-center gap-1.5 rounded-xl px-1.5 py-1 text-left text-xs font-black text-slate-600 transition hover:bg-white/55"
        style={{ paddingLeft: `${depth * 12 + 6}px` }}
      >
        {expanded ? <ChevronDown className="size-3.5 text-sky-500" /> : <ChevronRight className="size-3.5 text-sky-500" />}
        <Folder className="size-3.5 text-sky-400" />
        <span className="truncate">{node.name}</span>
      </button>
      {expanded && (
        <div className="space-y-1" style={{ marginLeft: `${depth * 8}px` }}>
          {agents.map((agent) => (
            <AgentRow key={`${node.id}-${agent.id}`} agent={agent} compact pinned={pinnedIds.includes(agent.id)} />
          ))}
          {node.children.map((child) => (
            <FolderNodeView key={child.id} node={child} depth={depth + 1} open={open} toggle={toggle} pinnedIds={pinnedIds} />
          ))}
        </div>
      )}
    </div>
  );
}

function connectionChip(state: WorkspaceState): { label: string; detail: string; tone: string; dot: string } {
  if (state.connectionMode === 'live') {
    if (!state.daemonReachable) return { label: 'Offline', detail: 'last known data', tone: 'bg-rose-100 text-rose-700', dot: 'bg-rose-500' };
    if (state.liveSocket === 'reconnecting') {
      return { label: 'Live', detail: 'reconnecting updates…', tone: 'bg-amber-100 text-amber-700', dot: 'bg-amber-500 animate-pulse-soft' };
    }
    return { label: 'Live', detail: 'daemon', tone: 'bg-emerald-100 text-emerald-700', dot: 'bg-emerald-500 animate-pulse-soft' };
  }
  if (state.connectionMode === 'demo') return { label: 'Demo', detail: 'rich offline', tone: 'bg-amber-100 text-amber-700', dot: 'bg-amber-500' };
  if (state.connectionMode === 'locked') return { label: 'Locked', detail: 'token needed', tone: 'bg-rose-100 text-rose-700', dot: 'bg-rose-500' };
  return { label: 'Linking', detail: 'connecting…', tone: 'bg-sky-100 text-sky-700', dot: 'bg-sky-500 animate-pulse-soft' };
}

function PauseAllControl() {
  const { state, pauseAllAgents } = useWorkspace();
  const [confirming, setConfirming] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  useDismissable(confirming, () => setConfirming(false), panelRef, triggerRef);
  useDropletOccluder(panelRef, confirming);

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className="icon-button size-8"
        onClick={() => setConfirming((value) => !value)}
        disabled={state.agents.length === 0 || Boolean(state.busy['pause-all'])}
        aria-expanded={confirming}
        aria-haspopup="dialog"
        aria-label="Pause all agents"
        title="Pause all agents"
      >
        <Moon className="size-4" />
      </button>
      {confirming && (
        <div ref={panelRef} role="dialog" aria-label="Confirm pause all" className="popover-panel absolute top-14 right-3 left-3 z-50 rounded-3xl p-3">
          <div className="text-sm font-black text-slate-800">Put every droplet down for a nap?</div>
          <p className="mt-1 text-xs font-semibold text-slate-500">Asks the daemon to pause all active agents.</p>
          <div className="mt-2 flex gap-2">
            <button
              type="button"
              className="cute-button rounded-full px-3 py-1.5 text-xs font-black"
              onClick={() => {
                setConfirming(false);
                void pauseAllAgents();
              }}
            >
              Pause all
            </button>
            <button type="button" className="icon-button h-8 rounded-full px-3 text-xs font-black" onClick={() => setConfirming(false)}>
              Keep working
            </button>
          </div>
        </div>
      )}
    </>
  );
}

export function Sidebar() {
  const { state, setActiveView, openStudio, setSidebarOpen, refreshWorkspace } = useWorkspace();
  const [openFolders, setOpenFolders] = useState<Record<string, boolean>>({});
  const asideRef = useRef<HTMLElement>(null);
  useDismissable(state.sidebarOpen, () => setSidebarOpen(false), asideRef);
  // On phones the sidebar slides over the stage, so droplets underneath must stand down.
  useDropletOccluder(asideRef, state.sidebarOpen);

  const openAttention = state.attention.filter((item) => !item.resolved_at);
  const workingAgents = state.agents.filter((agent) => isActiveStatus(agent.status) || BUSY_STATUSES.includes(agent.status));
  const pinnedIds = effectivePinnedIds(state);
  const pinnedAgents = state.agents.filter((agent) => pinnedIds.includes(agent.id));
  const folders = useMemo(
    () => (state.connectionMode === 'demo' ? demoFolderTree : deriveWorkspaceFolders(state.agents)),
    [state.connectionMode, state.agents],
  );
  const chip = connectionChip(state);
  const attentionUnknown = Boolean(state.panelErrors.attention) && openAttention.length === 0;

  const toggle = (id: string, expanded: boolean) => setOpenFolders((current) => ({ ...current, [id]: !expanded }));

  return (
    <>
      <div
        className={cx('fixed inset-0 z-40 bg-sky-950/25 backdrop-blur-sm transition-opacity md:hidden', state.sidebarOpen ? 'opacity-100' : 'pointer-events-none opacity-0')}
        onClick={() => setSidebarOpen(false)}
        aria-hidden
      />
      <aside
        ref={asideRef}
        aria-label="Teammates"
        className={cx(
          // `md:left-0` matters: without it the phone drawer's `left-14` shifts the desktop sidebar over the chat.
          'glass-panel z-50 flex h-full w-[280px] shrink-0 flex-col overflow-hidden border-r border-white/50 transition-[transform,visibility] duration-300 md:visible md:relative md:left-0 md:z-20 md:translate-x-0',
          'fixed inset-y-0 left-14 rounded-r-[1.5rem] md:rounded-none',
          // Hidden, not merely off-screen, so a closed drawer drops out of the tab order.
          state.sidebarOpen ? 'visible translate-x-0' : 'invisible -translate-x-[calc(100%+3.5rem)] md:translate-x-0',
        )}
      >
        <div className="relative flex items-center justify-between gap-1 border-b border-white/45 px-4 py-3">
          <div className="min-w-0">
            <div className="text-sm font-black text-slate-800">OpenSUI 水</div>
            <div className="mt-1 flex items-center gap-1.5" role="status">
              <span className={cx('inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-black uppercase', chip.tone)} title={state.connectionNote ?? 'Connection state'}>
                <span className={cx('size-1.5 rounded-full', chip.dot)} />
                {chip.label}
              </span>
              <span className="truncate text-[10px] font-bold text-sky-700/70">{chip.detail}</span>
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <PauseAllControl />
            <button
              type="button"
              className="icon-button size-8"
              onClick={() => void refreshWorkspace()}
              disabled={state.refreshing}
              aria-label="Refresh workspace data"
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
          <PanelError panel="attention" className="mb-1.5" />
          <button
            type="button"
            onClick={() => setActiveView('attention')}
            className={cx(
              'w-full rounded-2xl border p-2.5 text-left transition hover:-translate-y-0.5',
              state.activeView === 'attention' ? 'border-rose-300 bg-rose-50/90 shadow-md shadow-rose-100' : 'border-rose-100 bg-white/45',
            )}
          >
            <span className="flex items-center justify-between gap-2">
              <span className="text-sm font-black text-slate-800">🔔 Attention inbox</span>
              <span className="rounded-full bg-rose-400 px-2 py-0.5 text-xs font-black text-white">{attentionUnknown ? '?' : openAttention.length}</span>
            </span>
            <span className="mt-1 line-clamp-2 block text-xs font-semibold text-slate-500">
              {openAttention[0]?.title ?? (attentionUnknown ? 'The inbox could not be loaded — it may not be empty.' : 'Nothing needs you right now.')}
            </span>
          </button>

          <PanelError panel="agents" className="mt-3" />
          <PanelError panel="threads" className="mt-3" />

          <SectionTitle icon={Zap} label="Working Now" />
          <div className="space-y-1.5">
            {workingAgents.map((agent) => (
              <AgentRow key={`working-${agent.id}`} agent={agent} pinned={pinnedIds.includes(agent.id)} />
            ))}
            {workingAgents.length === 0 && !state.panelErrors.agents && (
              <Hint>{state.agents.length === 0 ? 'No droplets yet — summon one below. 💧' : 'All droplets are resting.'}</Hint>
            )}
          </div>

          <SectionTitle icon={Pin} label="Pinned Teammates" />
          <div className="space-y-1.5">
            {pinnedAgents.map((agent) => (
              <AgentRow key={`pinned-${agent.id}`} agent={agent} compact pinned />
            ))}
            {pinnedAgents.length === 0 && <Hint>Hover a droplet and tap the pin to keep it close. 📌</Hint>}
          </div>

          <SectionTitle icon={Folder} label={state.connectionMode === 'demo' ? 'Folders (demo)' : 'Workspaces'} />
          <div className="space-y-0.5">
            {folders.map((node) => (
              <FolderNodeView key={node.id} node={node} depth={0} open={openFolders} toggle={toggle} pinnedIds={pinnedIds} />
            ))}
            {folders.length === 0 && <Hint>Folders appear from your droplets’ real workspace paths.</Hint>}
          </div>
        </div>
        <div className="border-t border-white/45 p-3">
          <button
            type="button"
            onClick={() => openStudio(null)}
            disabled={state.connectionMode === 'locked' || state.connectionMode === 'connecting'}
            className="cute-button flex w-full items-center justify-center gap-2 px-3 py-2.5 text-sm font-black whitespace-nowrap"
          >
            <Plus className="size-4" />
            Summon New Droplet
            <Sparkles className="size-4" />
          </button>
        </div>
      </aside>
    </>
  );
}
