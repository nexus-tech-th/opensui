import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from 'react';
import { BellRing, ChevronRight, CirclePause, PanelLeftOpen, Pin, PinOff, Plus, RefreshCw, Settings, Users, X } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { demoFolderTree } from '../../lib/demo-data';
import { sortAttention } from '../../lib/status';
import { cx, statusLabel, timeAgo } from '../../lib/utils';
import { effectivePinnedIds, useWorkspace, type WorkspaceState } from '../../state/workspace';
import type { Agent, AgentStatus, ProviderCapability } from '../../types/protocol';
import { DropletView, useDropletOccluder } from '../sui-droplet-3d';
import { PanelError } from '../ui/PanelError';
import { StatusDot } from '../ui/primitives';
import { ChannelsSection } from './ChannelsSection';
import { NewThreadControl } from './ChatThreadControls';
import { annotateProjectFolders, deriveWorkspaceFolders, type FolderNode } from './folders';
import { SidebarFolders } from './SidebarFolders';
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

const PROVIDER_FALLBACKS: Record<string, string> = {
  'claude-code': 'Claude Code',
  codex: 'Codex',
  gemini: 'Gemini CLI',
  opencode: 'OpenCode',
  local: 'Local',
  mock: 'Demo Droplet',
};

export function providerDisplayName(provider: string, providers: ProviderCapability[]): string {
  const known = providers.find((item) => item.provider_id === provider)?.display_name;
  if (known) return known;
  if (PROVIDER_FALLBACKS[provider]) return PROVIDER_FALLBACKS[provider];
  return provider
    .split(/[-_]+/)
    .filter(Boolean)
    .map((part) => (part.length <= 3 ? part.toUpperCase() : part.charAt(0).toUpperCase() + part.slice(1)))
    .join(' ') || provider;
}


function removeRepresentedAgents(nodes: FolderNode[], representedIds: ReadonlySet<string>): FolderNode[] {
  return nodes.map((node) => ({
    ...node,
    agentIds: node.agentIds.filter((id) => !representedIds.has(id)),
    children: removeRepresentedAgents(node.children, representedIds),
  }));
}

function collectAgentIds(nodes: FolderNode[], into = new Set<string>()): Set<string> {
  for (const node of nodes) {
    node.agentIds.forEach((id) => into.add(id));
    collectAgentIds(node.children, into);
  }
  return into;
}

const DRAWER_MEDIA_QUERY = 'not all and (min-width: 1100px)';

function useMediaQuery(query: string): boolean {
  const [matches, setMatches] = useState(() =>
    typeof window !== 'undefined' && typeof window.matchMedia === 'function' ? window.matchMedia(query).matches : false,
  );

  useEffect(() => {
    if (typeof window.matchMedia !== 'function') return;
    const media = window.matchMedia(query);
    const update = () => setMatches(media.matches);
    update();
    media.addEventListener('change', update);
    return () => media.removeEventListener('change', update);
  }, [query]);

  return matches;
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
        'absolute grid size-7 place-items-center rounded-full text-ink-3 opacity-0 transition-[opacity,background-color,color] group-focus-within:opacity-100 group-hover:opacity-100 hover:bg-hover hover:text-ink focus-visible:opacity-100 max-md:size-11 max-md:opacity-100',
        pinned && 'text-accent',
        className,
      )}
    >
      {pinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />}
    </button>
  );
}

const rowSkin = (selected: boolean) =>
  selected ? 'border-accent-line bg-accent-soft shadow-[0_1px_2px_rgba(15,23,42,0.06)]' : 'border-transparent hover:bg-hover';

/** A working teammate: living droplet, name, role, provider, and a status that can be read. */
function AgentRow({ agent, pinned = false }: { agent: Agent; pinned?: boolean }) {
  const { state, selectAgent } = useWorkspace();
  const selected = state.selectedAgentId === agent.id && state.activeView === 'home';
  const provider = providerDisplayName(agent.primary_provider, state.providers);
  const fullStatus = statusLabel(agent.status);
  return (
    <div className="group relative" data-agent-row={agent.id}>
      <button
        type="button"
        onClick={() => selectAgent(agent.id)}
        aria-current={selected ? 'true' : undefined}
        title={`${agent.name} — ${agent.role_title} — ${provider} — ${fullStatus}`}
        className={cx('flex min-h-[64px] w-full items-center gap-2.5 rounded-[12px] border py-1.5 pr-10 pl-1.5 text-left transition-colors max-md:pr-12', rowSkin(selected))}
      >
        <span className="relative block size-10 shrink-0">
          <DropletView size="sm" config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} droplet`} />
        </span>
        <span className="min-w-0 flex-1">
          <span className="flex items-baseline gap-1.5">
            <span className="truncate text-[13.5px] leading-tight font-semibold text-ink" title={agent.name}>{agent.name}</span>
            {pinned && (
              <>
                <Pin className="size-3 shrink-0 self-center text-accent" aria-hidden />
                <span className="sr-only">pinned</span>
              </>
            )}
          </span>
          <span className="mt-0.5 flex min-w-0 items-center gap-1 text-xs leading-tight text-ink-3">
            <span className="min-w-0 truncate" title={agent.role_title}>{agent.role_title}</span>
            <span aria-hidden>·</span>
            <span className="max-w-[92px] shrink-0 truncate" title={provider}>{provider}</span>
          </span>
          <span className="mt-1 flex min-w-0">
            <span className="inline-flex min-w-0 items-center gap-1 rounded-full bg-sunken px-1.5 py-0.5 text-[10.5px] leading-none font-medium text-ink-2 ring-1 ring-line ring-inset" title={fullStatus}>
              <StatusDot status={agent.status} />
              <span className="truncate">{fullStatus}</span>
            </span>
          </span>
        </span>
      </button>
      <PinButton agent={agent} pinned={pinned} className="top-1/2 right-2 -translate-y-1/2" />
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

function connectionChip(state: WorkspaceState): { label: string; detail: string; tone: 'good' | 'warn' | 'bad' | 'accent' } {
  if (state.connectionMode === 'live') {
    if (!state.daemonReachable) return { label: 'Offline', detail: 'last known data', tone: 'bad' };
    if (state.liveSocket === 'reconnecting') return { label: 'Live', detail: 'reconnecting updates…', tone: 'warn' };
    return { label: 'Live', detail: 'daemon', tone: 'good' };
  }
  if (state.connectionMode === 'demo') return { label: 'Demo', detail: 'offline sample', tone: 'warn' };
  if (state.connectionMode === 'locked') return { label: 'Locked', detail: 'sign-in needed', tone: 'bad' };
  return { label: 'Linking', detail: 'connecting…', tone: 'accent' };
}

function PauseAllControl() {
  const { state, pauseAllAgents } = useWorkspace();
  const [confirming, setConfirming] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  useDismissable(confirming, () => setConfirming(false), panelRef, triggerRef);
  useDropletOccluder(panelRef, confirming);

  useEffect(() => {
    if (confirming) panelRef.current?.querySelector<HTMLButtonElement>('button')?.focus();
  }, [confirming]);

  const disabled = state.agents.length === 0 || Boolean(state.busy['pause-all']);
  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className="ghost-button size-8 max-md:size-11"
        onClick={() => setConfirming((value) => !value)}
        disabled={disabled}
        aria-expanded={confirming}
        aria-haspopup="dialog"
        aria-label="Pause all agents"
        title={state.agents.length === 0 ? 'No droplets to pause yet' : 'Pause all agents'}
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
  const first = open[0]?.title;
  const preview = open.length > 1
    ? `${first} · +${open.length - 1} more waiting`
    : first ?? (unknown ? 'The inbox could not be loaded — it may not be empty.' : 'All clear — nothing is waiting.');
  return (
    <button
      type="button"
      onClick={() => setActiveView('attention')}
      aria-current={current ? 'true' : undefined}
      title={preview}
      className={cx(
        'flex min-h-[66px] w-full items-center gap-2.5 rounded-[12px] border p-2 text-left transition-colors',
        waiting
          ? 'border-[color-mix(in_srgb,var(--bad-dot)_28%,transparent)] bg-[color-mix(in_srgb,var(--bad-dot)_6%,var(--surface))] hover:bg-[color-mix(in_srgb,var(--bad-dot)_10%,var(--surface))]'
          : 'border-line bg-surface hover:bg-hover',
        current && 'ring-2 ring-accent-line',
      )}
    >
      <span className={cx('grid size-9 shrink-0 place-items-center rounded-[10px]', waiting ? 'bg-bad-soft text-bad' : 'bg-sunken text-ink-3')}>
        <BellRing className="size-4" />
      </span>
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-1.5">
          <span className="text-[13px] leading-tight font-semibold text-ink">Needs You</span>
          {waiting && (
            <span className="grid h-4 min-w-4 place-items-center rounded-full bg-bad-soft px-1 text-[10px] leading-none font-bold text-bad tabular-nums ring-1 ring-current/20">
              {unknown ? '?' : open.length}
            </span>
          )}
        </span>
        <span className="mt-1 line-clamp-2 block text-xs leading-snug text-ink-2" title={preview}>
          {preview}
        </span>
      </span>
      <ChevronRight className="size-4 shrink-0 text-ink-3" />
    </button>
  );
}

function CollapsedTeamRail({ openerRef, onOpen, agents, attentionCount }: { openerRef: RefObject<HTMLButtonElement | null>; onOpen: () => void; agents: Agent[]; attentionCount: number }) {
  const previewAgents = agents.filter((agent) => !agent.hidden_at).slice(0, 3);
  return (
    <nav className="relative z-20 hidden h-full w-12 shrink-0 border-r border-line bg-shell md:max-[1100px]:block" aria-label="Collapsed teammate sidebar">
      <button
        ref={openerRef}
        type="button"
        onClick={onOpen}
        aria-label={`Open teammate sidebar${attentionCount ? `, ${attentionCount} need you` : ''}`}
        title="Open teammate sidebar"
        className="relative flex min-h-36 w-full flex-col items-center gap-1.5 px-1 py-2.5 text-ink-3 transition-colors hover:bg-hover hover:text-ink"
      >
        {attentionCount > 0 && (
          <span className="absolute top-1.5 right-1 grid h-4 min-w-4 place-items-center rounded-full bg-bad-soft px-1 text-[10px] font-bold text-bad ring-1 ring-current/20" aria-hidden>
            {attentionCount}
          </span>
        )}
        <PanelLeftOpen className="size-4" />
        <span className="text-[9.5px] leading-none font-semibold tracking-[0.04em]">Team</span>
        <span className="mt-1 flex flex-col items-center" aria-hidden>
          {previewAgents.length > 0 ? previewAgents.map((agent, index) => (
            <span key={agent.id} className={cx('relative block size-5 rounded-full ring-2 ring-shell', index > 0 && '-mt-1')}>
              <DropletView size="sm" config={agent.droplet_config} status={agent.status} className="absolute inset-0" label="" />
            </span>
          )) : <Users className="mt-1 size-4" />}
        </span>
      </button>
    </nav>
  );
}

export function Sidebar() {
  const { state, setActiveView, openStudio, setSidebarOpen, refreshWorkspace } = useWorkspace();
  const asideRef = useRef<HTMLElement>(null);
  const closeButtonRef = useRef<HTMLButtonElement>(null);
  const tabletOpenerRef = useRef<HTMLButtonElement>(null);
  const restoreFocusRef = useRef<HTMLElement | null>(null);
  const drawerWasOpenRef = useRef(false);
  // The exact complement of min-[1100px]; Tailwind compiles max-[1100px] to this same query, so the
  // drawer's modal behaviour and its CSS agree even at fractional widths such as 1099.99px.
  const drawerMode = useMediaQuery(DRAWER_MEDIA_QUERY);
  useDismissable(state.sidebarOpen && drawerMode, () => setSidebarOpen(false), asideRef, tabletOpenerRef);
  // On phones and tablets the sidebar slides over the stage, so droplets underneath stand down.
  useDropletOccluder(asideRef, state.sidebarOpen && drawerMode);

  useEffect(() => {
    if (!drawerMode) {
      drawerWasOpenRef.current = false;
      restoreFocusRef.current = null;
      return;
    }
    if (state.sidebarOpen && !drawerWasOpenRef.current) {
      restoreFocusRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      drawerWasOpenRef.current = true;
      // Wait past the pointer click that opened the drawer; some browsers apply button focus after click handlers.
      const timeout = window.setTimeout(() => closeButtonRef.current?.focus(), 0);
      return () => window.clearTimeout(timeout);
    }
    if (!state.sidebarOpen && drawerWasOpenRef.current) {
      drawerWasOpenRef.current = false;
      restoreFocusRef.current?.focus({ preventScroll: true });
      restoreFocusRef.current = null;
    }
  }, [drawerMode, state.sidebarOpen]);

  const trapDrawerFocus = (event: KeyboardEvent<HTMLElement>) => {
    if (!drawerMode || !state.sidebarOpen || event.key !== 'Tab') return;
    const container = asideRef.current;
    if (!container) return;
    const focusable = Array.from(
      container.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [href], [tabindex]:not([tabindex="-1"])'),
    );
    if (focusable.length === 0) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    const active = document.activeElement;
    if (event.shiftKey && (active === first || !container.contains(active))) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (active === last || !container.contains(active))) {
      event.preventDefault();
      first.focus();
    }
  };

  const pinnedIds = effectivePinnedIds(state);
  const pinnedIdSet = useMemo(() => new Set(pinnedIds), [pinnedIds]);
  const visibleAgents = useMemo(() => state.agents.filter((agent) => !agent.hidden_at), [state.agents]);
  const workingAgents = useMemo(() => visibleAgents.filter(isWorkingNow), [visibleAgents]);
  const workingAgentIds = useMemo(() => new Set(workingAgents.map((agent) => agent.id)), [workingAgents]);
  // Pinned is a quiet long-lived shortcut, while Working Now is transient presence. A droplet in both
  // appears only in Working Now and carries a small pin marker there instead of duplicating the row.
  const pinnedAgents = visibleAgents.filter((agent) => pinnedIdSet.has(agent.id) && !workingAgentIds.has(agent.id));
  const baseFolders = useMemo(() => {
    // Working Now and Pinned are presence views, not duplicates inside the organisational tree.
    const representedIds = new Set([...workingAgentIds, ...pinnedIdSet]);
    const folderAgents = visibleAgents.filter((agent) => !representedIds.has(agent.id));
    const dynamicTree = deriveWorkspaceFolders(folderAgents, state.projects);
    if (state.connectionMode !== 'demo' || visibleAgents.length === 0) return dynamicTree;
    // Demo mode keeps its curated team/group example, but newly added projects and any droplets
    // outside that example still come from live workspace paths rather than freezing the sidebar.
    const curatedTree = annotateProjectFolders(removeRepresentedAgents(demoFolderTree, representedIds), state.projects);
    const curatedAgentIds = collectAgentIds(demoFolderTree);
    return [...curatedTree, ...removeRepresentedAgents(dynamicTree, curatedAgentIds)];
  }, [state.connectionMode, state.agents, state.projects, pinnedIds, workingAgents, visibleAgents]);
  const providerLabel = useMemo(() => {
    const providers = state.providers;
    return (provider: string) => providerDisplayName(provider, providers);
  }, [state.providers]);
  const chip = connectionChip(state);
  const openAttention = state.attention.filter((item) => !item.resolved_at).length;
  const summonDisabled = state.connectionMode === 'locked' || state.connectionMode === 'connecting';

  return (
    <>
      <div
        className={cx('fixed inset-0 z-40 bg-slate-950/45 backdrop-blur-[1px] transition-opacity duration-200 md:max-[1100px]:left-14 min-[1100px]:hidden', state.sidebarOpen ? 'opacity-100' : 'pointer-events-none opacity-0')}
        onClick={() => setSidebarOpen(false)}
        aria-hidden
      />
      <CollapsedTeamRail openerRef={tabletOpenerRef} onOpen={() => setSidebarOpen(true)} agents={state.agents} attentionCount={openAttention} />
      <aside
        ref={asideRef}
        role={drawerMode ? 'dialog' : undefined}
        aria-modal={drawerMode && state.sidebarOpen ? 'true' : undefined}
        aria-label="Teammates"
        aria-hidden={drawerMode && !state.sidebarOpen ? 'true' : undefined}
        inert={drawerMode && !state.sidebarOpen ? true : undefined}
        onKeyDown={trapDrawerFocus}
        className={cx(
          'z-50 flex h-full w-[min(300px,86vw)] shrink-0 flex-col overflow-hidden border-r border-line bg-shell transition-transform duration-300 ease-out',
          // From md the 56 px primary rail stays above the stage (it covers the droplet canvas), so the
          // drawer and its scrim start beside it instead of sliding underneath it. The offset is scoped to
          // the drawer range only: a min-[1100px] reset loses to md: in Tailwind's output order and would
          // shift the docked desktop sidebar over the chat.
          'fixed inset-y-0 left-0 rounded-r-2xl shadow-pop md:max-[1100px]:left-14 min-[1100px]:rounded-none min-[1100px]:shadow-none',
          'pt-[env(safe-area-inset-top)] pl-[env(safe-area-inset-left)] min-[1100px]:visible min-[1100px]:relative min-[1100px]:z-20 min-[1100px]:w-[264px] min-[1100px]:translate-x-0 min-[1100px]:pt-0 min-[1100px]:pl-0',
          // Closed, it moves past the rail and its own shadow so no edge peeks out.
          state.sidebarOpen ? 'translate-x-0' : '-translate-x-[calc(100%+5rem)] min-[1100px]:translate-x-0',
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
            <button ref={closeButtonRef} type="button" className="ghost-button size-11 min-[1100px]:hidden" onClick={() => setSidebarOpen(false)} aria-label="Close teammate sidebar" title="Close teammate sidebar">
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
            <div className="flex flex-col gap-1">
              {workingAgents.map((agent) => (
                <AgentRow key={agent.id} agent={agent} pinned={pinnedIdSet.has(agent.id)} />
              ))}
            </div>
          ) : (
            <Hint>No droplets are actively working right now.</Hint>
          )}

          <SectionHeading>Pinned</SectionHeading>
          {pinnedAgents.length > 0 ? (
            <div className="flex flex-col gap-1">
              {pinnedAgents.map((agent) => (
                <AgentRow key={agent.id} agent={agent} pinned />
              ))}
            </div>
          ) : pinnedIdSet.size > 0 ? (
            <Hint>Pinned working droplets are marked above.</Hint>
          ) : (
            <Hint>Pin a teammate from any row to keep it close.</Hint>
          )}

          <SidebarFolders baseFolders={baseFolders} providerLabel={providerLabel} />
          <ChannelsSection />
        </div>

        <div className="shrink-0 border-t border-line p-2.5 max-md:pb-[max(0.625rem,env(safe-area-inset-bottom))]">
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => openStudio(null)}
              disabled={summonDisabled}
              className="cute-button h-10 min-w-0 flex-1 max-md:h-11"
              title={summonDisabled ? 'Connect or unlock the daemon before summoning a droplet' : 'Summon a new droplet in the 3D studio'}
            >
              <Plus className="size-4 shrink-0" />
              <span className="truncate">Summon droplet</span>
            </button>
            {(() => {
              const selectedAgent = state.agents.find((agent) => agent.id === state.selectedAgentId);
              return selectedAgent ? <div className="sidebar-thread-control shrink-0"><NewThreadControl agent={selectedAgent} compact /></div> : null;
            })()}
          </div>
          {/* The phone tab bar keeps these low-frequency controls tucked inside the drawer. */}
          <div className="mt-2 flex items-center gap-1.5 md:hidden">
            <button type="button" onClick={() => setActiveView('settings')} className="icon-button h-11 flex-1" aria-label="Open settings" title="Settings">
              <Settings className="size-[18px]" />
              <span className="text-xs font-medium">Settings</span>
            </button>
            <ThemeToggle className="size-11 border border-line" />
          </div>
        </div>
      </aside>
    </>
  );
}
