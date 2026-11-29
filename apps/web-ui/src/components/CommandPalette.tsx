import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Blocks, Bot, FileText, FolderKanban, Inbox, ListChecks, LucideIcon, MessageCircle, Plus, RefreshCw, Search, Settings, Smartphone, Target, Unlock, Webhook, Zap } from 'lucide-react';
import { useWorkspace, type ViewKey } from '../state/workspace';
import { api } from '../lib/api';
import { cx } from '../lib/utils';

interface PaletteItem {
  id: string;
  title: string;
  subtitle?: string;
  keywords: string;
  icon: LucideIcon;
  run: () => void | Promise<void>;
}

export const OPEN_COMMAND_PALETTE_EVENT = 'opensui:open-command-palette';

/** Ask the shell-level palette to open without coupling navigation chrome to React state. */
export function openCommandPalette(): void {
  window.dispatchEvent(new CustomEvent(OPEN_COMMAND_PALETTE_EVENT));
}

function fuzzyScore(query: string, text: string): number {
  const needle = query.trim().toLowerCase();
  if (!needle) return 1;
  const haystack = text.toLowerCase();
  if (haystack.includes(needle)) return 100 - haystack.indexOf(needle);
  let at = -1;
  let score = 0;
  for (const char of needle) {
    at = haystack.indexOf(char, at + 1);
    if (at < 0) return 0;
    score += Math.max(1, 8 - at / 8);
  }
  return score;
}

/** Global `Cmd/Ctrl+K` launcher. It stays entirely out of the tree when closed. */
export function CommandPalette() {
  const workspace = useWorkspace();
  const { state, setActiveView, selectAgent, selectThread, openThread, openStudio, setTheme, notify } = workspace;
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState(0);
  const [backendHits, setBackendHits] = useState<import('../types/protocol').ThreadSearchHitDto[]>([]);
  const inputRef = useRef<HTMLInputElement>(null);
  const dialogRef = useRef<HTMLElement>(null);
  const restoreFocusRef = useRef<HTMLElement | null>(null);

  const items = useMemo<PaletteItem[]>(() => {
    const navigationDefinitions: Array<[ViewKey, string, string, LucideIcon, string?]> = [
      ['home', 'Home / Chat', 'Droplet conversations', MessageCircle],
      ['attention', 'Needs You', 'Approvals and secrets waiting on you', Inbox],
      ['projects', 'Team Projects', 'Repositories, agent rosters, and LINE routing', FolderKanban],
      ['missions', 'Missions', 'Long-running mission control', Target],
      ['apps', 'Applications', 'MCP apps, connectors, and tool catalog', Blocks, 'apps applications mcp connectors catalog integrations linear notion github'],
      ['quota', 'Quota', 'Provider budgets and usage', ListChecks],
      ['connect', 'Connect', 'Phones, pairing, and security', Smartphone],
      ['settings', 'Settings', 'Theme, trust, and daemon connection', Settings],
    ];
    const navigation: PaletteItem[] = navigationDefinitions.map(([view, title, subtitle, icon, extraKeywords]) => ({
      id: `nav:${view}`,
      title,
      subtitle,
      keywords: `go navigate view ${title} ${subtitle} ${extraKeywords ?? ''}`,
      icon,
      run: () => setActiveView(view),
    }));

    const agents = state.agents.map((agent) => ({
      id: `agent:${agent.id}`,
      title: agent.name,
      subtitle: `${agent.role_title} · jump to chat`,
      keywords: `droplet teammate agent chat ${agent.name} ${agent.role_title}`,
      icon: Bot,
      run: () => selectAgent(agent.id),
    }));

    const threads = state.threads.map((thread) => ({
      id: `thread:${thread.id}`,
      title: thread.title,
      subtitle: `Thread · ${state.agents.find((agent) => agent.id === thread.agent_id)?.name ?? 'droplet'}`,
      keywords: `thread conversation chat ${thread.title}`,
      icon: FileText,
      run: () => selectThread(thread.id),
    }));

    const missions = state.missions.map((mission) => ({
      id: `mission:${mission.id}`,
      title: mission.title,
      subtitle: `Mission · ${mission.status}`,
      keywords: `mission ${mission.title} ${mission.mode} ${mission.status}`,
      icon: Target,
      run: () => {
        setActiveView('missions');
        window.location.hash = `#/missions/${encodeURIComponent(mission.id)}`;
      },
    }));

    const liveOnly = state.connectionMode === 'live';
    const actions: PaletteItem[] = [
      {
        id: 'nav:line-oa-settings',
        title: 'LINE OA Channel Settings',
        subtitle: 'Dedicated and group-hub channels, vault badges, and shared group history',
        keywords: 'line oa channel webhook group hub mention shared history settings',
        icon: Webhook,
        run: () => {
          const lineHash = '#/settings/channels/line-oa-channels';
          if (window.location.hash !== lineHash) {
            window.location.hash = lineHash;
          }
          setActiveView('settings');
          window.setTimeout(() => {
            const target = document.getElementById('line-oa-channels');
            if (target && typeof target.scrollIntoView === 'function') target.scrollIntoView({ behavior: 'smooth', block: 'start' });
          }, 80);
        },
      },
      {
        id: 'action:summon',
        title: 'Summon New Droplet',
        subtitle: 'Open Droplet Studio',
        keywords: 'create new agent droplet summon studio',
        icon: Plus,
        run: () => openStudio(null),
      },
      {
        id: 'action:theme',
        title: state.theme === 'onsen' ? 'Toggle Light Theme' : 'Toggle Dark Theme',
        subtitle: 'Pure Mist ↔ Obsidian Aqua',
        keywords: 'theme dark light appearance toggle',
        icon: Zap,
        run: () => setTheme(state.theme === 'onsen' ? 'day' : 'onsen'),
      },
      {
        id: 'action:quota-probe',
        title: 'Probe Quota Now',
        subtitle: liveOnly ? 'Refresh provider quota immediately' : 'Needs a live daemon',
        keywords: 'quota probe refresh rate limits usage',
        icon: RefreshCw,
        run: async () => {
          if (!(await workspace.probeQuotaNow())) notify('Quota probe needs a live daemon.', 'error');
        },
      },
      {
        id: 'action:acp-sync',
        title: 'Sync 46-Agent ACP Registry',
        subtitle: liveOnly ? 'Refresh the official agent catalog' : 'Needs a live daemon',
        keywords: 'acp registry sync agents zed install',
        icon: RefreshCw,
        run: async () => {
          if (!(await workspace.syncAcpRegistry())) notify('ACP registry sync needs a live daemon.', 'error');
        },
      },
      {
        id: 'action:wiki',
        title: 'Regenerate Living Wiki',
        subtitle: liveOnly ? 'Rebuild repository wiki pages' : 'Needs a live daemon',
        keywords: 'wiki regenerate repository docs index',
        icon: FileText,
        run: async () => {
          if (!(await workspace.regenerateWiki())) notify('Wiki regeneration needs a live daemon.', 'error');
        },
      },
      {
        id: 'action:sign-out',
        title: 'Lock / Sign Out',
        subtitle: 'Revoke the browser session cookie',
        keywords: 'lock signout sign out logout revoke session',
        icon: Unlock,
        run: () => workspace.signOut(),
      },
    ];
    return [...navigation, ...actions, ...agents, ...threads, ...missions];
  }, [notify, openStudio, selectAgent, selectThread, setActiveView, setTheme, state, workspace]);

  useEffect(() => {
    const needle = query.trim();
    if (!open || state.connectionMode !== 'live' || needle.length < 2) {
      setBackendHits([]);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void api.searchThreads(needle, 10)
        .then((hits) => {
          if (!cancelled) setBackendHits(hits);
        })
        .catch(() => {
          if (!cancelled) setBackendHits([]);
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
    run: () => openThread(hit.thread),
  })), [backendHits, openThread]);

  const sourceItems = useMemo(() => {
    const backendThreadIds = new Set(backendHits.map((hit) => hit.thread.id));
    return [
      ...items.filter((item) => !(item.id.startsWith('thread:') && backendThreadIds.has(item.id.slice('thread:'.length)))),
      ...backendItems,
    ];
  }, [backendHits, items, backendItems]);

  const filtered = useMemo(
    () => sourceItems
      .map((item) => ({ item, score: fuzzyScore(query, `${item.title} ${item.subtitle ?? ''} ${item.keywords}`) || (item.id.startsWith('backend-thread:') ? 1 : 0) }))
      .filter((entry) => entry.score > 0)
      .sort((a, b) => b.score - a.score || a.item.title.localeCompare(b.item.title))
      .map((entry) => entry.item)
      .slice(0, 12),
    [sourceItems, query],
  );

  const openPalette = useCallback(() => {
    restoreFocusRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setOpen(true);
    setQuery('');
    setSelected(0);
  }, []);

  const closePalette = useCallback(() => {
    setOpen(false);
    const target = restoreFocusRef.current;
    window.setTimeout(() => {
      const active = document.activeElement;
      const focusOrphaned = !active || active === document.body || active === document.documentElement;
      if (focusOrphaned && target?.isConnected) target.focus();
    }, 0);
  }, []);

  const focusables = (): HTMLElement[] => {
    const root = dialogRef.current;
    if (!root) return [];
    return Array.from(root.querySelectorAll<HTMLElement>('input, button, [tabindex]:not([tabindex="-1"])')).filter(
      (element) => !element.hasAttribute('disabled') && element.getAttribute('aria-hidden') !== 'true',
    );
  };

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
      if (event.key === 'Escape') {
        event.preventDefault();
        closePalette();
      } else if (event.key === 'Tab') {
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
        setSelected((value) => (filtered.length ? (value + 1) % filtered.length : 0));
      } else if (event.key === 'ArrowUp') {
        event.preventDefault();
        setSelected((value) => (filtered.length ? (value - 1 + filtered.length) % filtered.length : 0));
      } else if (event.key === 'Enter') {
        event.preventDefault();
        const item = filtered[selected] ?? filtered[0];
        if (item) {
          closePalette();
          void item.run();
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [closePalette, filtered, open, openPalette, selected]);

  useEffect(() => {
    if (open) window.setTimeout(() => inputRef.current?.focus(), 0);
  }, [open]);

  useEffect(() => setSelected(0), [query]);
  if (!open) return null;

  return (
    <div className="fixed inset-0 z-[80] bg-black/25 p-4 backdrop-blur-sm" role="presentation" onMouseDown={(event) => event.target === event.currentTarget && closePalette()}>
      <section ref={dialogRef} role="dialog" aria-modal="true" aria-label="Command palette" className="card mx-auto mt-[12vh] w-full max-w-xl overflow-hidden p-0 shadow-2xl">
        <label className="flex h-12 items-center gap-2 border-b border-line px-3">
          <Search className="size-4 text-ink-3" />
          <input
            ref={inputRef}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder="Jump to a droplet, thread, view, or action…"
            aria-label="Search commands"
            className="min-w-0 flex-1 bg-transparent text-sm text-ink outline-none placeholder:text-ink-3"
          />
          <kbd className="rounded border border-line px-1.5 py-0.5 text-[10px] text-ink-3">esc</kbd>
        </label>
        <div role="listbox" aria-label="Commands" className="max-h-[55vh] overflow-y-auto p-1.5">
          {filtered.map((item, index) => {
            const Icon = item.icon;
            return (
              <button
                key={item.id}
                type="button"
                role="option"
                aria-selected={index === selected}
                onMouseEnter={() => setSelected(index)}
                onClick={() => {
                  closePalette();
                  void item.run();
                }}
                className={cx('flex w-full items-center gap-3 rounded-xl px-3 py-2.5 text-left', index === selected ? 'bg-accent-soft text-ink' : 'text-ink-2 hover:bg-sunken')}
              >
                <Icon className="size-4 shrink-0 text-ink-3" />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-sm font-medium">{item.title}</span>
                  {item.subtitle && <span className="block truncate text-xs text-ink-3">{item.subtitle}</span>}
                </span>
              </button>
            );
          })}
          {filtered.length === 0 && <p className="px-3 py-8 text-center text-sm text-ink-3">No matching droplets, threads, views, or actions.</p>}
        </div>
      </section>
    </div>
  );
}
