import { useMemo, useRef, useState, type DragEvent, type ReactNode } from 'react';
import { BellRing, ChevronDown, ChevronRight, CirclePause, Folder, FolderInput, Pin, PinOff, Plus, RefreshCw, Settings, X } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { demoFolderTree } from '../../lib/demo-data';
import { sortAttention } from '../../lib/status';
import { cx, statusLabel, timeAgo } from '../../lib/utils';
import { effectivePinnedIds, useWorkspace, type WorkspaceState } from '../../state/workspace';
import type { Agent, AgentStatus } from '../../types/protocol';
import { DropletView, useDropletOccluder } from '../sui-droplet-3d';
import { PanelError } from '../ui/PanelError';
import { StatusDot } from '../ui/primitives';
import { ChannelsSection } from './ChannelsSection';
import { NewThreadControl } from './ChatThreadControls';
import { deriveWorkspaceFolders, findFolderForAgent, flattenFolders, moveAgentToFolder, type FlatFolder, type FolderNode } from './folders';
import { ThemeToggle } from './ThemeToggle';

export const WORKING_NOW_STATUSES: AgentStatus[] = [
  'CODING',
  'PLANNING',
  'VERIFYING',
  'SELF_HEALING',
  'WAITING_FOR_CHILDREN',
  'ROUTINE_CHECKING',
  'COMPACTING',
  'FAILOVER_SWITCHING',
  'RATE_LIMIT_WAITING',
  'WAITING_TEAMMATE',
];

export function isWorkingNow(agent: Agent): boolean {
  return WORKING_NOW_STATUSES.includes(agent.status);
}

function providerShortName(provider: string): string {
  return provider.replace('claude-code', 'claude');
}

function PinButton({ agent, pinned, className }: { agent: Agent; pinned: boolean; className?: string }) {
  const { togglePin } = useWorkspace();
  return (
    <button
      type="button"
      onClick={() => togglePin(agent.id)}
      aria-label={`${pinned ? 'Unpin' : 'Pin'} ${agent.name}`}
      aria-pressed={pinned}
      title={`${pinned ? 'Unpin' : 'Pin'} ${agent.name}`}
      className={cx(
        'absolute grid size-6 place-items-center rounded-md border border-line bg-raised text-ink-3 opacity-0 shadow-sm transition-opacity group-focus-within:opacity-100 group-hover:opacity-100 max-md:opacity-100 hover:text-ink focus-visible:opacity-100',
        className,
      )}
    >
      {pinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />}
    </button>
  );
}

const rowSkin = (selected: boolean) =>
  selected ? 'border-line bg-surface shadow-[0_1px_2px_rgba(15,23,42,0.06)]' : 'border-transparent hover:bg-hover';

/** A teammate: living droplet, name, one line of role, and a quiet status light. */
function AgentRow({ agent, pinned = false }: { agent: Agent; pinned?: boolean }) {
  const { state, selectAgent } = useWorkspace();
  const selected = state.selectedAgentId === agent.id && state.activeView === 'home';
  return (
    <div className="group relative" data-agent-row={agent.id}>
      <button
        type="button"
        onClick={() => selectAgent(agent.id)}
        aria-current={selected ? 'true' : undefined}
        className={cx('flex h-[54px] w-full items-center gap-2.5 rounded-[10px] border pr-3 pl-1.5 text-left transition-colors', rowSkin(selected))}
      >
        <span className="relative block size-10 shrink-0">
          <DropletView size="sm" config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} droplet`} />
        </span>
        <span className="min-w-0 flex-1">
          <span className="flex items-baseline gap-1.5">
            <span className="truncate text-[13.5px] leading-tight font-semibold text-ink">{agent.name}</span>
            {pinned && <Pin className="size-3 shrink-0 text-ink-3" aria-hidden />}
            <span className="shrink-0 font-mono text-[10px] text-ink-3">{providerShortName(agent.primary_provider)}</span>
          </span>
          <span className="mt-0.5 block truncate text-xs leading-tight text-ink-3">{agent.role_title}</span>
        </span>
        <span className="flex shrink-0 items-center transition-opacity group-focus-within:opacity-0 group-hover:opacity-0">
          <StatusDot status={agent.status} />
          <span className="sr-only">{statusLabel(agent.status)}</span>
        </span>
      </button>
      <PinButton agent={agent} pinned={pinned} className="top-1/2 right-2 -translate-y-1/2" />
    </div>
  );
}

/** Pinned teammates stay one tap away in a compact two-up grid. */
function PinnedTile({ agent }: { agent: Agent }) {
  const { state, selectAgent } = useWorkspace();
  const selected = state.selectedAgentId === agent.id && state.activeView === 'home';
  return (
    <div className="group relative min-w-0" data-agent-row={agent.id}>
      <button
        type="button"
        onClick={() => selectAgent(agent.id)}
        aria-current={selected ? 'true' : undefined}
        title={`${agent.name} · ${agent.role_title} · ${statusLabel(agent.status)}`}
        className={cx(
          'flex h-11 w-full items-center gap-1.5 rounded-[10px] border pr-2 pl-1 text-left transition-colors',
          selected ? rowSkin(true) : 'border-line bg-surface/60 hover:bg-surface',
        )}
      >
        <span className="relative block size-8 shrink-0">
          <DropletView size="sm" config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} droplet`} />
        </span>
        <span className="min-w-0 flex-1 truncate text-[13px] font-semibold text-ink">{agent.name}</span>
        <StatusDot status={agent.status} />
        <span className="sr-only">{statusLabel(agent.status)}</span>
      </button>
      <PinButton agent={agent} pinned className="-top-1.5 -right-1 size-5" />
    </div>
  );
}

function SectionHeading({ children, aside }: { children: ReactNode; aside?: ReactNode }) {
  return (
    <div className="mt-4 mb-1.5 flex items-center justify-between gap-2 px-1.5">
      <h2 className="eyebrow">{children}</h2>
      {aside}
    </div>
  );
}

function Hint({ children }: { children: ReactNode }) {
  return <p className="hint px-1.5 py-1">{children}</p>;
}

interface FolderTreeInteractions {
  dragAgentId: string | null;
  dropFolderId: string | null;
  moveOpenAgentId: string | null;
  options: FlatFolder[];
  onDragStart: (agentId: string, event: DragEvent<HTMLElement>) => void;
  onDragEnd: () => void;
  onFolderDragOver: (folderId: string, event: DragEvent<HTMLElement>) => void;
  onFolderDragLeave: (event: DragEvent<HTMLElement>) => void;
  onFolderDrop: (folderId: string, event: DragEvent<HTMLElement>) => void;
  onMoveOpen: (agentId: string | null) => void;
  onMoveAgent: (agentId: string, folderId: string) => void;
}

function FolderAgentRow({ agent, depth, folderId, interactions }: { agent: Agent; depth: number; folderId: string; interactions: FolderTreeInteractions }) {
  const { selectAgent, togglePin } = useWorkspace();
  const open = interactions.moveOpenAgentId === agent.id;
  return (
    <div
      draggable
      onDragStart={(event) => interactions.onDragStart(agent.id, event)}
      onDragEnd={interactions.onDragEnd}
      data-drag-agent={agent.id}
      data-agent-row={agent.id}
      className="group rounded-md"
    >
      <div className="flex items-center">
        <button
          type="button"
          onClick={() => selectAgent(agent.id)}
          className="ghost-button h-7 min-w-0 flex-1 justify-start gap-2 pr-1 text-ink-2 max-md:min-h-11"
          style={{ paddingLeft: `${depth * 14 + 28}px` }}
          title={`Open ${agent.name}`}
        >
          <span className="size-2 shrink-0 rounded-full" style={{ background: agent.droplet_config.primary_color }} aria-hidden />
          <span className="truncate">{agent.name}</span>
          <StatusDot status={agent.status} className="ml-auto" />
        </button>
        <button
          type="button"
          onClick={() => togglePin(agent.id)}
          aria-label={`Pin ${agent.name}`}
          title={`Pin ${agent.name}`}
          className="ghost-button size-6 shrink-0 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 focus-visible:opacity-100 max-md:size-11 max-md:opacity-100"
        >
          <Pin className="size-3.5" />
        </button>
        <button
          type="button"
          onClick={() => interactions.onMoveOpen(open ? null : agent.id)}
          aria-label={`Move ${agent.name} to folder`}
          aria-expanded={open}
          title={`Move ${agent.name} to folder`}
          className="ghost-button mr-1 size-6 shrink-0 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 focus-visible:opacity-100 max-md:size-11 max-md:opacity-100"
        >
          <FolderInput className="size-3.5" />
        </button>
      </div>
      {open && (
        <div role="group" aria-label={`Move ${agent.name} to folder`} className="card mx-1 mb-1 p-1">
          <div className="eyebrow px-1.5 py-1">Move to folder</div>
          {interactions.options.map(({ node: target, depth: targetDepth }) => {
            const current = target.id === folderId;
            return (
              <button
                key={target.id}
                type="button"
                disabled={current}
                onClick={() => interactions.onMoveAgent(agent.id, target.id)}
                className="ghost-button h-7 w-full justify-start pr-2 text-xs text-ink-2 disabled:opacity-45 max-md:min-h-11"
                style={{ paddingLeft: `${targetDepth * 12 + 6}px` }}
                title={target.id}
              >
                <Folder className="size-3 shrink-0 text-ink-3" />
                <span className="truncate">{target.name}</span>
                {current && <span className="ml-auto text-[10px] text-ink-3">current</span>}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

function visibleAgentCountInFolder(node: FolderNode, hiddenAgentIds: ReadonlySet<string>, knownAgentIds: ReadonlySet<string>): number {
  const own = node.agentIds.filter((id) => !hiddenAgentIds.has(id) && knownAgentIds.has(id)).length;
  return own + node.children.reduce((count, child) => count + visibleAgentCountInFolder(child, hiddenAgentIds, knownAgentIds), 0);
}

function FolderNodeView({ node, depth, open, toggle, interactions, hiddenAgentIds }: { node: FolderNode; depth: number; open: Record<string, boolean>; toggle: (id: string, expanded: boolean) => void; interactions: FolderTreeInteractions; hiddenAgentIds: ReadonlySet<string> }) {
  const { state } = useWorkspace();
  // The first two levels start open, so the workspace leaf is visible while grandchildren stay tucked away.
  const expanded = open[node.id] ?? (depth < 2 || node.agentIds.length > 0);
  const knownAgentIds = useMemo(() => new Set(state.agents.map((agent) => agent.id)), [state.agents]);
  const visibleCount = visibleAgentCountInFolder(node, hiddenAgentIds, knownAgentIds);
  const agents = node.agentIds
    .filter((id) => !hiddenAgentIds.has(id))
    .map((id) => state.agents.find((agent) => agent.id === id))
    .filter((agent): agent is Agent => Boolean(agent));
  const Chevron = expanded ? ChevronDown : ChevronRight;

  if (visibleCount === 0) return null;

  return (
    <div
      className={cx('select-none rounded-lg transition-colors', interactions.dropFolderId === node.id && 'bg-accent-soft ring-1 ring-accent-line ring-inset')}
      data-folder-drop-target={node.id}
      onDragOver={(event) => interactions.onFolderDragOver(node.id, event)}
      onDragLeave={interactions.onFolderDragLeave}
      onDrop={(event) => interactions.onFolderDrop(node.id, event)}
    >
      <button
        type="button"
        onClick={() => toggle(node.id, expanded)}
        aria-expanded={expanded}
        className="ghost-button h-7 w-full justify-start gap-1.5 pr-2 text-ink-2 max-md:min-h-11"
        style={{ paddingLeft: `${depth * 14 + 6}px` }}
      >
        <Chevron className="size-3.5 shrink-0 text-ink-3" />
        <Folder className="size-3.5 shrink-0 text-ink-3" />
        <span className="truncate">{node.name}</span>
        <span className="ml-auto text-[10.5px] text-ink-3 tabular-nums" aria-hidden>
          {visibleCount}
        </span>
      </button>
      {expanded && (
        <div>
          {agents.map((agent) => (
            <FolderAgentRow key={`${node.id}-${agent.id}`} agent={agent} depth={depth} folderId={node.id} interactions={interactions} />
          ))}
          {node.children.map((child) => (
            <FolderNodeView key={child.id} node={child} depth={depth + 1} open={open} toggle={toggle} interactions={interactions} hiddenAgentIds={hiddenAgentIds} />
          ))}
        </div>
      )}
    </div>
  );
}

function connectionChip(state: WorkspaceState): { label: string; detail: string; tone: 'good' | 'warn' | 'bad' | 'accent' } {
  if (state.connectionMode === 'live') {
    if (!state.daemonReachable) return { label: 'Offline', detail: 'last known data', tone: 'bad' };
    if (state.liveSocket === 'reconnecting') return { label: 'Live', detail: 'reconnecting updates…', tone: 'warn' };
    return { label: 'Live', detail: 'daemon', tone: 'good' };
  }
  if (state.connectionMode === 'demo') return { label: 'Demo', detail: 'offline sample', tone: 'warn' };
  if (state.connectionMode === 'locked') return { label: 'Locked', detail: 'token needed', tone: 'bad' };
  return { label: 'Linking', detail: 'connecting…', tone: 'accent' };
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
        className="ghost-button size-8 max-md:size-11"
        onClick={() => setConfirming((value) => !value)}
        disabled={state.agents.length === 0 || Boolean(state.busy['pause-all'])}
        aria-expanded={confirming}
        aria-haspopup="dialog"
        aria-label="Pause all agents"
        title="Pause all agents"
      >
        <CirclePause className="size-4" />
      </button>
      {confirming && (
        <div ref={panelRef} role="dialog" aria-label="Confirm pause all" className="popover-panel absolute top-12 right-2 left-2 z-50 p-3">
          <div className="text-[13.5px] font-semibold">Put every droplet down for a nap?</div>
          <p className="hint mt-1">Asks the daemon to pause all active agents.</p>
          <div className="mt-2.5 flex gap-2">
            <button
              type="button"
              className="cute-button"
              onClick={() => {
                setConfirming(false);
                void pauseAllAgents();
              }}
            >
              Pause all
            </button>
            <button type="button" className="outline-button" onClick={() => setConfirming(false)}>
              Keep working
            </button>
          </div>
        </div>
      )}
    </>
  );
}

function NeedsYouPill() {
  const { state, setActiveView } = useWorkspace();
  const open = sortAttention(state.attention.filter((item) => !item.resolved_at));
  const unknown = Boolean(state.panelErrors.attention) && open.length === 0;
  const waiting = open.length > 0 || unknown;
  const current = state.activeView === 'attention';
  return (
    <button
      type="button"
      onClick={() => setActiveView('attention')}
      aria-current={current ? 'true' : undefined}
      className={cx(
        'flex w-full items-center gap-2.5 rounded-[12px] border p-2 text-left transition-colors',
        waiting
          ? 'border-[color-mix(in_srgb,var(--bad-dot)_28%,transparent)] bg-[color-mix(in_srgb,var(--bad-dot)_6%,var(--surface))] hover:bg-[color-mix(in_srgb,var(--bad-dot)_10%,var(--surface))]'
          : 'border-line bg-surface hover:bg-hover',
        current && 'ring-2 ring-[color-mix(in_srgb,var(--bad-dot)_30%,transparent)]',
      )}
    >
      <span className={cx('grid size-8 shrink-0 place-items-center rounded-lg', waiting ? 'bg-bad-soft text-bad' : 'bg-sunken text-ink-3')}>
        <BellRing className="size-4" />
      </span>
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-1.5">
          <span className="text-[13px] leading-tight font-semibold text-ink">Needs You</span>
          {waiting && (
            <span className="grid h-4 min-w-4 place-items-center rounded-full bg-rose-700 px-1 text-[10px] leading-none font-semibold text-white tabular-nums">
              {unknown ? '?' : open.length}
            </span>
          )}
        </span>
        <span className="mt-0.5 block truncate text-xs leading-tight text-ink-3">
          {open[0]?.title ?? (unknown ? 'The inbox could not be loaded — it may not be empty.' : 'Nothing needs you right now.')}
        </span>
      </span>
      <ChevronRight className="size-4 shrink-0 text-ink-3" />
    </button>
  );
}

const FOLDER_OVERRIDES_KEY = 'opensui.folderAssignments';
export const FOLDER_DRAG_MIME = 'application/x-opensui-agent-id';

function readFolderOverrides(): Record<string, string> {
  try {
    const parsed: unknown = JSON.parse(window.localStorage.getItem(FOLDER_OVERRIDES_KEY) ?? '{}');
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return {};
    return Object.fromEntries(Object.entries(parsed).filter((entry): entry is [string, string] => typeof entry[0] === 'string' && typeof entry[1] === 'string'));
  } catch {
    return {};
  }
}

function writeFolderOverrides(overrides: Record<string, string>): void {
  try {
    window.localStorage.setItem(FOLDER_OVERRIDES_KEY, JSON.stringify(overrides));
  } catch {
    // Folder placement is a convenience preference; a full or unavailable store must not break the roster.
  }
}

export function Sidebar() {
  const { state, setActiveView, openStudio, setSidebarOpen, refreshWorkspace } = useWorkspace();
  const [openFolders, setOpenFolders] = useState<Record<string, boolean>>({});
  const [treeOpen, setTreeOpen] = useState(true);
  const asideRef = useRef<HTMLElement>(null);
  useDismissable(state.sidebarOpen, () => setSidebarOpen(false), asideRef);
  // On phones the sidebar slides over the stage, so droplets underneath must stand down.
  useDropletOccluder(asideRef, state.sidebarOpen);

  const pinnedIds = effectivePinnedIds(state);
  const pinnedIdSet = new Set(pinnedIds);
  const workingAgents = state.agents.filter(isWorkingNow);
  const workingAgentIds = new Set(workingAgents.map((agent) => agent.id));
  // Pinned is a quiet long-lived shortcut, while Working Now is transient presence. A droplet in both
  // appears only in Working Now and carries a small pin marker there instead of duplicating the tile.
  const pinnedAgents = state.agents.filter((agent) => pinnedIdSet.has(agent.id) && !workingAgentIds.has(agent.id));
  const sectionedAgentIds = new Set([...workingAgentIds, ...pinnedAgents.map((agent) => agent.id)]);
  const remainingTeammateCount = state.agents.filter((agent) => !sectionedAgentIds.has(agent.id)).length;
  const [folderOverrides, setFolderOverrides] = useState<Record<string, string>>(readFolderOverrides);
  const [dragAgentId, setDragAgentId] = useState<string | null>(null);
  const [dropFolderId, setDropFolderId] = useState<string | null>(null);
  const [moveOpenAgentId, setMoveOpenAgentId] = useState<string | null>(null);
  const baseFolders = useMemo(
    () => (state.connectionMode === 'demo' ? demoFolderTree : deriveWorkspaceFolders(state.agents)),
    [state.connectionMode, state.agents],
  );
  const folders = useMemo(() => {
    let tree = baseFolders;
    Object.entries(folderOverrides).forEach(([agentId, folderId]) => {
      tree = moveAgentToFolder(tree, agentId, folderId);
    });
    return tree;
  }, [baseFolders, folderOverrides]);
  const folderOptions = useMemo(() => flattenFolders(folders), [folders]);
  const chip = connectionChip(state);
  const treeLabel = state.connectionMode === 'demo' ? 'Folders (demo)' : 'Workspaces';
  const toggle = (id: string, expanded: boolean) => setOpenFolders((current) => ({ ...current, [id]: !expanded }));

  const moveAgentTo = (agentId: string, folderId: string) => {
    const original = findFolderForAgent(baseFolders, agentId);
    const next = { ...folderOverrides };
    if (original?.id === folderId) delete next[agentId];
    else next[agentId] = folderId;
    writeFolderOverrides(next);
    setFolderOverrides(next);
    setMoveOpenAgentId(null);
    setDropFolderId(null);
    setDragAgentId(null);
  };

  const folderInteractions: FolderTreeInteractions = {
    dragAgentId,
    dropFolderId,
    moveOpenAgentId,
    options: folderOptions,
    onDragStart: (agentId, event) => {
      setDragAgentId(agentId);
      if (event.dataTransfer) {
        event.dataTransfer.effectAllowed = 'move';
        event.dataTransfer.setData(FOLDER_DRAG_MIME, agentId);
        event.dataTransfer.setData('text/plain', agentId);
      }
    },
    onDragEnd: () => {
      setDragAgentId(null);
      setDropFolderId(null);
    },
    onFolderDragOver: (folderId, event) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
      if (dropFolderId !== folderId) setDropFolderId(folderId);
    },
    onFolderDragLeave: (event) => {
      const related = event.relatedTarget;
      if (!(related instanceof Node) || !event.currentTarget.contains(related)) setDropFolderId(null);
    },
    onFolderDrop: (folderId, event) => {
      event.preventDefault();
      event.stopPropagation();
      const agentId = event.dataTransfer?.getData(FOLDER_DRAG_MIME) || event.dataTransfer?.getData('text/plain') || dragAgentId;
      if (agentId) moveAgentTo(agentId, folderId);
      setDragAgentId(null);
      setDropFolderId(null);
    },
    onMoveOpen: setMoveOpenAgentId,
    onMoveAgent: moveAgentTo,
  };

  return (
    <>
      <div
        className={cx('fixed inset-0 z-40 bg-slate-950/40 transition-opacity md:hidden', state.sidebarOpen ? 'opacity-100' : 'pointer-events-none opacity-0')}
        onClick={() => setSidebarOpen(false)}
        aria-hidden
      />
      <aside
        ref={asideRef}
        aria-label="Teammates"
        className={cx(
          'z-50 flex h-full w-[min(300px,86vw)] shrink-0 flex-col overflow-hidden border-r border-line bg-shell transition-[transform,visibility] duration-300 md:visible md:relative md:z-20 md:w-[264px] md:translate-x-0',
          // Phones have no rail, so the drawer starts at the very edge.
          'fixed inset-y-0 left-0 max-md:shadow-pop',
          // Hidden, not merely off-screen, so a closed drawer drops out of the tab order.
          state.sidebarOpen ? 'visible translate-x-0' : 'invisible -translate-x-full md:translate-x-0',
        )}
      >
        <div className="relative flex h-14 shrink-0 items-center justify-between gap-1 border-b border-line pr-2 pl-3.5">
          <div className="min-w-0">
            <div className="text-[15px] leading-tight font-semibold tracking-[-0.02em] text-ink">
              OpenSUI <span className="font-normal text-ink-3">水</span>
            </div>
            <div className="mt-0.5 flex min-w-0 items-center gap-1.5 text-[11px] leading-tight" role="status" title={state.connectionNote ?? 'Connection state'}>
              <span className="status-dot size-1.5!" data-tone={chip.tone} aria-hidden />
              <span className="font-semibold text-ink-2">{chip.label}</span>
              <span className="truncate text-ink-3">{chip.detail}</span>
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-0.5">
            <PauseAllControl />
            <button
              type="button"
              className="ghost-button size-8 max-md:size-11"
              onClick={() => void refreshWorkspace()}
              disabled={state.refreshing}
              aria-label="Refresh workspace data"
              title={state.lastRefreshAt ? `Last refreshed ${timeAgo(state.lastRefreshAt)}` : 'Refresh workspace data'}
            >
              <RefreshCw className={cx('size-4', state.refreshing && 'animate-spin')} />
            </button>
            <button type="button" className="ghost-button size-11 md:hidden" onClick={() => setSidebarOpen(false)} aria-label="Close sidebar">
              <X className="size-4" />
            </button>
          </div>
        </div>

        <div className="sidebar-scroll min-h-0 flex-1 overflow-y-auto px-2.5 pt-2.5 pb-3">
          <PanelError panel="attention" className="mb-2" />
          <NeedsYouPill />

          <PanelError panel="agents" className="mt-3" />
          <PanelError panel="threads" className="mt-3" />

          <SectionHeading aside={workingAgents.length > 0 ? <span className="text-[11px] text-ink-3 tabular-nums">{workingAgents.length} active</span> : undefined}>Working Now</SectionHeading>
          {workingAgents.length > 0 ? (
            <div className="flex flex-col gap-0.5">
              {workingAgents.map((agent) => (
                <AgentRow key={agent.id} agent={agent} pinned={pinnedIdSet.has(agent.id)} />
              ))}
            </div>
          ) : (
            <Hint>No droplets are actively working right now.</Hint>
          )}

          <SectionHeading>Pinned</SectionHeading>
          {pinnedAgents.length > 0 ? (
            <div className="grid grid-cols-2 gap-1.5">
              {pinnedAgents.map((agent) => (
                <PinnedTile key={agent.id} agent={agent} />
              ))}
            </div>
          ) : state.agents.some((agent) => pinnedIdSet.has(agent.id) && workingAgentIds.has(agent.id)) ? (
            <Hint>Pinned droplets that are working appear above with a pin marker.</Hint>
          ) : (
            <Hint>Hover a teammate and tap the pin to keep it close.</Hint>
          )}

          <div className="mt-4 mb-1 flex items-center gap-1 px-1.5">
            <button type="button" onClick={() => setTreeOpen((value) => !value)} aria-expanded={treeOpen} className="flex min-w-0 flex-1 items-center gap-1 rounded-md py-0.5 text-left hover:bg-hover">
              <span className="eyebrow">{treeLabel}</span>
              {treeOpen ? <ChevronDown className="size-3 text-ink-3" /> : <ChevronRight className="size-3 text-ink-3" />}
            </button>
            {remainingTeammateCount > 0 && <span className="text-[11px] text-ink-3 tabular-nums">{remainingTeammateCount}</span>}
          </div>
          {treeOpen && (
            <div>
              {folders.map((node) => (
                <FolderNodeView key={node.id} node={node} depth={0} open={openFolders} toggle={toggle} interactions={folderInteractions} hiddenAgentIds={sectionedAgentIds} />
              ))}
              {remainingTeammateCount === 0 && (
                <Hint>{state.agents.length === 0 ? 'Folders appear from your droplets’ real workspace paths.' : 'Every teammate is already represented above.'}</Hint>
              )}
            </div>
          )}

          <ChannelsSection />
        </div>

        <div className="flex shrink-0 items-center gap-1.5 border-t border-line p-2.5 max-md:pb-[max(0.625rem,env(safe-area-inset-bottom))]">
          <button
            type="button"
            onClick={() => openStudio(null)}
            disabled={state.connectionMode === 'locked' || state.connectionMode === 'connecting'}
            className="outline-button h-9 flex-1 max-md:h-11"
          >
            <Plus className="size-4" />
            New Droplet
          </button>
          {(() => {
            const selectedAgent = state.agents.find((agent) => agent.id === state.selectedAgentId);
            return selectedAgent ? <NewThreadControl agent={selectedAgent} compact /> : null;
          })()}
          {/* The phone tab bar has no room for these, so they live with the drawer. */}
          <button type="button" onClick={() => setActiveView('settings')} className="icon-button size-11 md:hidden" aria-label="Open settings" title="Settings">
            <Settings className="size-[18px]" />
          </button>
          <ThemeToggle className="size-11 border border-line md:hidden" />
        </div>
      </aside>
    </>
  );
}
