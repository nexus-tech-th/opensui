import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { BarChart3, Blocks, Bot, FileText, FolderKanban, Inbox, ListChecks, Loader2, Lock, MessageCircle, Moon, Plus, RefreshCw, Search, Settings, Smartphone, Target, Webhook, X } from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import { useWorkspace, type ViewKey } from '../state/workspace';
import { api } from '../lib/api';
import { defaultDroplet } from '../lib/demo-data';
import { cx } from '../lib/utils';
import { useReducedMotion } from '../hooks/useReducedMotion';
import { CssDroplet } from './sui-droplet-3d/CssDroplet';
import { useDropletOccluder } from './sui-droplet-3d';
import { pushLayer } from '../hooks/layerStack';
import { openOnAnotherDevice } from '../features/access/OpenOnAnotherDevice';

type PaletteGroup = 'navigation' | 'actions' | 'agents' | 'threads' | 'missions';

interface PaletteItem {
  id: string;
  title: string;
  subtitle?: string;
  keywords: string;
  icon: LucideIcon;
  group: PaletteGroup;
  disabled?: boolean;
  run: () => void | Promise<unknown>;
}

interface PaletteSection {
  key: string;
  label: string;
  items: PaletteItem[];
}

export const OPEN_COMMAND_PALETTE_EVENT = 'opensui:open-command-palette';

/** Ask the shell-level palette to open without coupling navigation chrome to React state. */
export function openCommandPalette(): void {
  window.dispatchEvent(new CustomEvent(OPEN_COMMAND_PALETTE_EVENT));
}

const GROUP_ORDER: Array<{ key: PaletteGroup; label: string }> = [
  { key: 'navigation', label: 'Go to' },
  { key: 'actions', label: 'Actions' },
  { key: 'agents', label: 'Droplets' },
  { key: 'threads', label: 'Threads' },
  { key: 'missions', label: 'Missions' },
];

const RECENT_STORAGE_KEY = 'opensui.commandPalette.recents';
const MAX_QUERY_RESULTS = 14;
const MAX_RECENTS_SHOWN = 4;
const COMMAND_SHORTCUT_HINT = '⌘/Ctrl+K';

function normalizeSearchText(value: string): string {
  return value.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase();
}

function fuzzyScore(query: string, text: string, sparse = true): number {
  const needle = normalizeSearchText(query.trim());
  if (!needle) return 1;
  const haystack = normalizeSearchText(text);
  const at = haystack.indexOf(needle);
  if (at >= 0) {
    const boundary = at === 0 || /[\s\-_/:·]/.test(haystack[at - 1] ?? '');
    return 110 - Math.min(60, at) + (at === 0 ? 18 : boundary ? 9 : 0) + Math.min(18, needle.length);
  }
  const terms = needle.split(/\s+/).filter(Boolean);
  if (terms.length > 1 && terms.every((term) => haystack.includes(term))) {
    return 72 + Math.min(18, needle.length) - Math.min(24, haystack.length / 12);
  }
  if (!sparse) return 0;
  let position = -1;
  let previous = -1;
  let score = 0;
  for (const char of needle) {
    position = haystack.indexOf(char, position + 1);
    if (position < 0) return 0;
    const boundary = position === 0 || /[\s\-_/:·]/.test(haystack[position - 1] ?? '');
    const consecutive = position === previous + 1;
    score += boundary ? 12 : consecutive ? 8 : 3;
    previous = position;
  }
  return score >= 24 ? Math.min(48, score) : 0;
}

function paletteItemScore(query: string, item: PaletteItem): number {
  const title = fuzzyScore(query, item.title);
  const subtitle = fuzzyScore(query, item.subtitle ?? '', false);
  const keywords = fuzzyScore(query, item.keywords, false);
  return Math.max(title ? title + 42 : 0, subtitle ? subtitle + 16 : 0, keywords);
}

function readRecentPaletteIds(): string[] {
  try {
    const parsed: unknown = JSON.parse(window.localStorage.getItem(RECENT_STORAGE_KEY) ?? '[]');
    return Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === 'string').slice(0, 8) : [];
  } catch {
    return [];
  }
}

function rememberPaletteItem(id: string): void {
  try {
    const next = [id, ...readRecentPaletteIds().filter((candidate) => candidate !== id)].slice(0, 8);
    window.localStorage.setItem(RECENT_STORAGE_KEY, JSON.stringify(next));
  } catch {
  }
}

function groupScoredEntries(entries: Array<{ item: PaletteItem; score: number }>): PaletteSection[] {
  return GROUP_ORDER.flatMap((group, order) => {
    const groupEntries = entries.filter((entry) => entry.item.group === group.key);
    if (!groupEntries.length) return [];
    return [{
      key: group.key,
      label: group.label,
      items: groupEntries.map((entry) => entry.item),
      bestScore: Math.max(...groupEntries.map((entry) => entry.score)),
      order,
    }];
  })
    .sort((a, b) => b.bestScore - a.bestScore || a.order - b.order)
    .map(({ key, label, items }) => ({ key, label, items }));
}

function moveSelectionIndex(items: PaletteItem[], current: number, delta: 1 | -1): number {
  if (!items.length || items.every((item) => item.disabled)) return -1;
  let next = current < 0 ? (delta === 1 ? -1 : 0) : current;
  for (let steps = 0; steps < items.length; steps += 1) {
    next = (next + delta + items.length) % items.length;
    if (!items[next]?.disabled) return next;
  }
  return -1;
}

function firstEnabledIndex(items: PaletteItem[]): number {
  return items.findIndex((item) => !item.disabled);
}

function HintKey({ children }: { children: string }) {
  return <kbd className="rounded border border-line bg-sunken px-1.5 py-0.5 font-mono text-[10px] text-ink-2">{children}</kbd>;
}

/** Global `Cmd/Ctrl+K` launcher. It stays entirely out of the tree when closed. */
export function CommandPalette() {
  const workspace = useWorkspace();
  const { state, setActiveView, selectAgent, selectThread, openThread, openStudio, openAddProject, setTheme, notify } = workspace;
  const reducedMotion = useReducedMotion();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState(0);
  const [backendHits, setBackendHits] = useState<import('../types/protocol').ThreadSearchHitDto[]>([]);
  const [backendState, setBackendState] = useState<'idle' | 'searching' | 'ready' | 'error'>('idle');
  const [recentIds, setRecentIds] = useState<string[]>([]);
  const inputRef = useRef<HTMLInputElement>(null);

  // Join the shared layer stack while open, so a dialog underneath (Droplet Studio, a modal) stops
  // answering Tab and Escape and cannot pull focus back out of the palette.
  useEffect(() => {
    if (!open) return;
    const layer = pushLayer();
    return () => layer.release();
  }, [open]);
  const dialogRef = useRef<HTMLElement>(null);
  useDropletOccluder(dialogRef, open);
  const listRef = useRef<HTMLDivElement>(null);
  const restoreFocusRef = useRef<HTMLElement | null>(null);
  const openRef = useRef(false);

  const items = useMemo<PaletteItem[]>(() => {
    const navigationDefinitions: Array<[ViewKey, string, string, LucideIcon, string?]> = [
      ['home', 'Chats', 'Droplet conversations', MessageCircle],
      ['attention', 'Needs You', 'Approvals and secrets waiting on you', Inbox],
      ['projects', 'Team projects', 'Repositories, agent rosters, and LINE routing', FolderKanban],
      ['missions', 'Missions', 'Long-running mission control', Target],
      ['playbooks', 'Playbooks', 'Reusable mission templates', ListChecks],
      ['rsi', 'RSI Evolution', 'Self-improvement goals, lineage, and TCB scoreboard', Target, 'rsi evolution self improvement droplet'],
      ['apps', 'Applications', 'MCP apps, connectors, and tool catalog', Blocks, 'apps applications mcp connectors catalog integrations linear notion github'],
      ['quota', 'Quota & usage', 'Provider budgets and usage', BarChart3],
      ['connect', 'Connect & security', 'Phones, pairing, and security', Smartphone],
      ['settings', 'Settings', 'Theme, trust, and daemon connection', Settings],
    ];
    const navigation: PaletteItem[] = navigationDefinitions.map(([view, title, subtitle, icon, extraKeywords]) => ({
      id: `nav:${view}`,
      title,
      subtitle,
      keywords: `go navigate view ${title} ${subtitle} ${extraKeywords ?? ''}`,
      icon,
      group: 'navigation',
      run: () => setActiveView(view),
    }));

    const agents = state.agents.map((agent) => ({
      id: `agent:${agent.id}`,
      title: agent.name,
      subtitle: `${agent.role_title} · jump to chat`,
      keywords: `droplet teammate agent chat ${agent.name} ${agent.role_title}`,
      icon: Bot,
      group: 'agents' as const,
      run: () => selectAgent(agent.id),
    }));

    const threads = state.threads.map((thread) => ({
      id: `thread:${thread.id}`,
      title: thread.title,
      subtitle: `Thread · ${state.agents.find((agent) => agent.id === thread.agent_id)?.name ?? 'droplet'}`,
      keywords: `thread conversation chat ${thread.title}`,
      icon: FileText,
      group: 'threads' as const,
      run: () => selectThread(thread.id),
    }));

    const missions = state.missions.map((mission) => ({
      id: `mission:${mission.id}`,
      title: mission.title,
      subtitle: `Mission · ${mission.status}`,
      keywords: `mission ${mission.title} ${mission.mode} ${mission.status}`,
      icon: Target,
      group: 'missions' as const,
      run: () => {
        setActiveView('missions');
        window.location.hash = `#/missions/${encodeURIComponent(mission.id)}`;
      },
    }));

    const liveOnly = state.connectionMode === 'live';
    const actions: PaletteItem[] = [
      {
        id: 'action:summon',
        title: 'Summon new droplet',
        subtitle: 'Open Droplet Studio',
        keywords: 'create new agent droplet summon studio',
        icon: Plus,
        group: 'actions',
        run: () => openStudio(null),
      },
      {
        id: 'action:add-project',
        title: 'Add existing project…',
        subtitle: 'Find or browse to a project folder on the daemon',
        keywords: 'add existing project folder repository browse import workspace',
        icon: FolderKanban,
        group: 'actions',
        run: () => openAddProject(),
      },
      {
        id: 'action:theme',
        title: state.theme === 'onsen' ? 'Switch to light theme' : 'Switch to dark theme',
        subtitle: 'Pure Mist ↔ Obsidian Aqua',
        keywords: 'theme dark light appearance toggle switch',
        icon: Moon,
        group: 'actions',
        run: () => setTheme(state.theme === 'onsen' ? 'day' : 'onsen'),
      },
      {
        id: 'action:quota-probe',
        title: 'Probe quota now',
        subtitle: liveOnly ? 'Refresh provider quota immediately' : 'Needs a live daemon',
        keywords: 'quota probe refresh rate limits usage',
        icon: RefreshCw,
        group: 'actions',
        disabled: !liveOnly,
        run: async () => {
          if (!(await workspace.probeQuotaNow())) notify('Quota probe needs a live daemon.', 'error');
        },
      },
      {
        id: 'action:acp-sync',
        title: 'Sync ACP registry',
        subtitle: liveOnly ? 'Refresh the official agent catalog' : 'Needs a live daemon',
        keywords: 'acp registry sync agents zed install',
        icon: RefreshCw,
        group: 'actions',
        disabled: !liveOnly,
        run: async () => {
          if (!(await workspace.syncAcpRegistry())) notify('ACP registry sync needs a live daemon.', 'error');
        },
      },
      {
        id: 'action:wiki',
        title: 'Regenerate living wiki',
        subtitle: liveOnly ? 'Rebuild repository wiki pages' : 'Needs a live daemon',
        keywords: 'wiki regenerate repository docs index',
        icon: FileText,
        group: 'actions',
        disabled: !liveOnly,
        run: async () => {
          if (!(await workspace.regenerateWiki())) notify('Wiki regeneration needs a live daemon.', 'error');
        },
      },
      {
        id: 'nav:line-oa-settings',
        title: 'LINE OA channel settings',
        subtitle: 'Dedicated and group-hub channels, vault badges, and shared group history',
        keywords: 'line oa channel webhook group hub mention shared history settings',
        icon: Webhook,
        group: 'actions',
        run: () => {
          const lineHash = '#/settings/channels/line-oa-channels';
          if (window.location.hash !== lineHash) {
            window.location.hash = lineHash;
          }
          setActiveView('settings');
          window.setTimeout(() => {
            const target = document.getElementById('line-oa-channels');
            if (target && typeof target.scrollIntoView === 'function') target.scrollIntoView({ behavior: reducedMotion ? 'auto' : 'smooth', block: 'start' });
          }, 80);
        },
      },
      {
        id: 'action:open-another-device',
        title: 'Open on another device…',
        subtitle: 'QR and one-time sign-in link for your Tailscale address',
        keywords: 'open another device phone tablet qr tailscale sign in link remote access',
        icon: Smartphone,
        group: 'actions',
        run: () => openOnAnotherDevice(),
      },
      {
        id: 'action:sign-out',
        title: 'Lock / sign out',
        subtitle: liveOnly ? 'Revoke the browser session cookie' : 'Needs a live daemon session',
        keywords: 'lock signout sign out logout revoke session',
        icon: Lock,
        group: 'actions',
        disabled: !liveOnly,
        run: () => workspace.signOut(),
      },
    ];
    return [...navigation, ...actions, ...agents, ...threads, ...missions];
  }, [notify, openStudio, reducedMotion, selectAgent, selectThread, setActiveView, setTheme, state, workspace]);

  useEffect(() => {
    const needle = query.trim();
    if (!open || state.connectionMode !== 'live' || needle.length < 2) {
      setBackendHits([]);
      setBackendState('idle');
      return;
    }
    let cancelled = false;
    setBackendState('searching');
    const timer = window.setTimeout(() => {
      void api.searchThreads(needle, 10)
        .then((hits) => {
          if (cancelled) return;
          setBackendHits(hits);
          setBackendState('ready');
        })
        .catch(() => {
          if (cancelled) return;
          setBackendHits([]);
          setBackendState('error');
        });
    }, 200);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [open, query, state.connectionMode]);

  const backendItems = useMemo<PaletteItem[]>(() => backendHits.map((hit) => ({
    id: `backend-thread:${hit.thread.id}`,
    title: hit.thread.title || 'Untitled thread',
    subtitle: hit.snippet ? `Backend match · ${hit.snippet}` : `Backend thread · ${hit.matched_in}`,
    keywords: `backend thread conversation search ${hit.thread.title} ${hit.snippet ?? ''}`,
    icon: FileText,
    group: 'threads',
    run: () => openThread(hit.thread),
  })), [backendHits, openThread]);

  const sourceItems = useMemo(() => {
    const backendThreadIds = new Set(backendHits.map((hit) => hit.thread.id));
    return [
      ...items.filter((item) => !(item.id.startsWith('thread:') && backendThreadIds.has(item.id.slice('thread:'.length)))),
      ...backendItems,
    ];
  }, [backendHits, items, backendItems]);

  const sections = useMemo<PaletteSection[]>(() => {
    const needle = query.trim();
    if (!needle) {
      const byId = new Map(sourceItems.map((item) => [item.id, item]));
      const recentItems = recentIds
        .map((id) => byId.get(id))
        .filter((item): item is PaletteItem => Boolean(item))
        .slice(0, MAX_RECENTS_SHOWN);
      const recentSet = new Set(recentItems.map((item) => item.id));
      const remainder = sourceItems.filter((item) => !recentSet.has(item.id));
      const emptySections: PaletteSection[] = recentItems.length ? [{ key: 'recent', label: 'Recent', items: recentItems }] : [];
      const navigation = remainder.filter((item) => item.group === 'navigation');
      const droplets = remainder.filter((item) => item.group === 'agents').slice(0, 3);
      const quickActions = remainder.filter((item) => item.group === 'actions').slice(0, 2);
      if (navigation.length) emptySections.push({ key: 'navigation', label: 'Go to', items: navigation });
      if (droplets.length) emptySections.push({ key: 'agents', label: 'Droplets', items: droplets });
      if (quickActions.length) emptySections.push({ key: 'actions', label: 'Quick actions', items: quickActions });
      return emptySections;
    }

    const ranked = sourceItems
      .map((item) => ({
        item,
        score: paletteItemScore(query, item) || (item.id.startsWith('backend-thread:') ? 1 : 0),
      }))
      .filter((entry) => entry.score > 0)
      .sort((a, b) => b.score - a.score)
      .slice(0, MAX_QUERY_RESULTS);
    return groupScoredEntries(ranked);
  }, [query, recentIds, sourceItems]);

  const flatItems = useMemo(() => sections.flatMap((section) => section.items), [sections]);
  const indexById = useMemo(() => new Map(flatItems.map((item, index) => [item.id, index])), [flatItems]);

  const openPalette = useCallback(() => {
    restoreFocusRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setRecentIds(readRecentPaletteIds());
    openRef.current = true;
    setOpen(true);
    setQuery('');
    setSelected(0);
  }, []);

  const closePalette = useCallback(() => {
    openRef.current = false;
    setOpen(false);
    const target = restoreFocusRef.current;
    window.setTimeout(() => {
      const active = document.activeElement;
      const focusOrphaned = !active || active === document.body || active === document.documentElement;
      if (focusOrphaned && target?.isConnected) target.focus();
    }, 0);
  }, []);

  useEffect(() => {
    const interceptEscape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || !openRef.current) return;
      event.preventDefault();
      event.stopPropagation();
      event.stopImmediatePropagation();
      closePalette();
    };
    window.addEventListener('keydown', interceptEscape, true);
    return () => window.removeEventListener('keydown', interceptEscape, true);
  }, [closePalette]);

  const runPaletteItem = useCallback((item: PaletteItem) => {
    if (item.disabled) return;
    rememberPaletteItem(item.id);
    closePalette();
    void Promise.resolve(item.run()).catch(() => undefined);
  }, [closePalette]);

  const focusables = useCallback((): HTMLElement[] => {
    const root = dialogRef.current;
    if (!root) return [];
    return Array.from(root.querySelectorAll<HTMLElement>('input, button, [tabindex]:not([tabindex="-1"])')).filter(
      (element) => !element.hasAttribute('disabled') && element.tabIndex >= 0 && element.getAttribute('aria-hidden') !== 'true',
    );
  }, []);

  useEffect(() => {
    const onOpenRequest = () => openPalette();
    window.addEventListener(OPEN_COMMAND_PALETTE_EVENT, onOpenRequest);
    return () => window.removeEventListener(OPEN_COMMAND_PALETTE_EVENT, onOpenRequest);
  }, [openPalette]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.repeat && (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault();
        if (open) closePalette();
        else openPalette();
        return;
      }
      if (!open) return;
      if (event.key === 'Tab') {
        event.preventDefault();
        const elements = focusables();
        if (!elements.length) return;
        const activeIndex = elements.indexOf(document.activeElement as HTMLElement);
        const nextIndex = event.shiftKey
          ? activeIndex <= 0 ? elements.length - 1 : activeIndex - 1
          : activeIndex < 0 || activeIndex === elements.length - 1 ? 0 : activeIndex + 1;
        elements[nextIndex]?.focus();
      } else if (event.key === 'ArrowDown') {
        event.preventDefault();
        setSelected((value) => moveSelectionIndex(flatItems, value, 1));
      } else if (event.key === 'ArrowUp') {
        event.preventDefault();
        setSelected((value) => moveSelectionIndex(flatItems, value, -1));
      } else if (event.key === 'Home') {
        event.preventDefault();
        setSelected(firstEnabledIndex(flatItems));
      } else if (event.key === 'End') {
        event.preventDefault();
        let lastEnabled = -1;
        for (let index = flatItems.length - 1; index >= 0; index -= 1) {
          if (!flatItems[index]?.disabled) {
            lastEnabled = index;
            break;
          }
        }
        setSelected(lastEnabled);
      } else if (event.key === 'Enter') {
        if (event.target instanceof HTMLButtonElement) return;
        event.preventDefault();
        const fallbackIndex = firstEnabledIndex(flatItems);
        const item = selected >= 0 && flatItems[selected] && !flatItems[selected].disabled
          ? flatItems[selected]
          : fallbackIndex >= 0 ? flatItems[fallbackIndex] : undefined;
        if (item) runPaletteItem(item);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [closePalette, flatItems, focusables, open, openPalette, runPaletteItem, selected]);

  useEffect(() => {
    if (open) window.setTimeout(() => inputRef.current?.focus(), 0);
  }, [open]);

  useEffect(() => setSelected(0), [query]);

  useEffect(() => {
    setSelected((current) => {
      if (!flatItems.length) return 0;
      if (current >= 0 && current < flatItems.length && !flatItems[current]?.disabled) return current;
      return firstEnabledIndex(flatItems);
    });
  }, [flatItems]);

  useEffect(() => {
    const element = listRef.current?.querySelector<HTMLElement>(`[data-palette-index="${selected}"]`);
    if (element && typeof element.scrollIntoView === 'function') element.scrollIntoView({ block: 'nearest' });
  }, [flatItems, selected]);

  if (!open) return null;

  const searchingBackend = backendState === 'searching' && query.trim().length >= 2;
  const backendFailed = backendState === 'error' && query.trim().length >= 2;
  const activeDescendant = selected >= 0 && flatItems.length ? `palette-option-${selected}` : undefined;

  return (
    <>
      <div className="fixed inset-0 z-[80] bg-slate-950/30 p-4 backdrop-blur-sm max-md:p-0" role="presentation" onPointerDown={(event) => event.target === event.currentTarget && closePalette()}>
      <section
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label="Command palette"
        className="card mx-auto mt-[12vh] flex w-full max-w-xl flex-col overflow-hidden p-0 shadow-2xl max-md:mt-0 max-md:h-dvh max-md:max-w-none max-md:rounded-none max-md:border-0 max-md:pt-[env(safe-area-inset-top)] max-md:pr-[env(safe-area-inset-right)] max-md:pl-[env(safe-area-inset-left)]"
      >
        <div className="flex h-12 shrink-0 items-center gap-2 border-b border-line px-3 max-md:h-14 max-md:px-4">
          <Search className="size-4 shrink-0 text-ink-3" aria-hidden />
          <input
            ref={inputRef}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder="Jump to a droplet, thread, view, or action…"
            aria-label="Search commands"
            aria-controls="command-palette-results"
            aria-expanded="true"
            aria-autocomplete="list"
            aria-activedescendant={activeDescendant}
            role="combobox"
            autoCorrect="off"
            autoCapitalize="off"
            spellCheck={false}
            className="min-w-0 flex-1 rounded-lg bg-transparent text-sm text-ink outline-none placeholder:text-ink-3"
          />
          <button
            type="button"
            data-palette-close
            aria-label="Close command palette"
            onClick={closePalette}
            className="ghost-button size-8 shrink-0 rounded-lg max-md:size-11"
          >
            <X className="size-4" aria-hidden />
          </button>
        </div>
        <div id="command-palette-results" ref={listRef} role="listbox" aria-label="Commands" className="min-h-0 flex-1 overflow-y-auto p-1.5 md:max-h-[68vh]">
          {sections.map((section) => (
            <div key={section.key} role="group" aria-labelledby={`palette-group-${section.key}`}>
              <div id={`palette-group-${section.key}`} className="px-3 pt-2 pb-1 text-[11px] font-semibold text-ink-3">
                {section.label}
              </div>
              {section.items.map((item) => {
                const index = indexById.get(item.id) ?? 0;
                const Icon = item.icon;
                return (
                  <button
                    key={item.id}
                    id={`palette-option-${index}`}
                    data-palette-index={index}
                    type="button"
                    role="option"
                    aria-selected={selected >= 0 && index === selected}
                    disabled={item.disabled}
                    tabIndex={-1}
                    onMouseEnter={() => {
                      if (!item.disabled) setSelected(index);
                    }}
                    onClick={() => runPaletteItem(item)}
                    className={cx(
                      'flex w-full items-start gap-3 rounded-xl px-3 py-2.5 text-left',
                      selected >= 0 && index === selected ? 'bg-accent-soft text-ink' : 'text-ink-2 hover:bg-sunken',
                    )}
                  >
                    <Icon className="mt-0.5 size-4 shrink-0 text-ink-3" aria-hidden />
                    <span className="min-w-0 flex-1">
                      <span className="block text-sm font-medium break-words">{item.title}</span>
                      {item.subtitle && <span className="mt-0.5 block text-xs leading-relaxed break-words text-ink-3">{item.subtitle}</span>}
                    </span>
                    {item.disabled && <span className="chip mt-0.5 shrink-0" data-tone="warn">Live only</span>}
                  </button>
                );
              })}
            </div>
          ))}
          {flatItems.length === 0 && (
            <div className="grid justify-items-center px-6 py-10 text-center">
              <div className="size-20" aria-hidden>
                <CssDroplet config={defaultDroplet} status="IDLE" />
              </div>
              <p className="mt-3 text-sm font-semibold text-ink">No matches found</p>
              <p className="mt-1 max-w-64 text-sm text-ink-2">Try a droplet, thread, view, or action.</p>
            </div>
          )}
        </div>
        {(searchingBackend || backendFailed) && (
          <div className="border-t border-line px-3 py-2 text-xs text-ink-3" role="status">
            {searchingBackend ? (
              <span className="flex items-center gap-1.5"><Loader2 className="size-3 animate-spin" aria-hidden /> Searching backend threads…</span>
            ) : (
              'Backend thread search is unavailable. Local results still work.'
            )}
          </div>
        )}
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-line px-3 py-2 text-[11px] text-ink-3 max-md:justify-center max-md:pb-[calc(0.5rem+env(safe-area-inset-bottom))]">
          <span className="flex items-center gap-1"><HintKey>↑</HintKey><HintKey>↓</HintKey> Navigate</span>
          <span className="flex items-center gap-1"><HintKey>Enter</HintKey> Open</span>
          <span className="flex items-center gap-1"><HintKey>Esc</HintKey> Close</span>
          <span className="ml-auto hidden md:inline">{COMMAND_SHORTCUT_HINT} toggles</span>
        </div>
      </section>
      </div>
    </>
  );
}
