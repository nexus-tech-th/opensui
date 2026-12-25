import { useEffect, useRef, useState, type MouseEvent as ReactMouseEvent, type ReactNode } from 'react';
import { BarChart3, Blocks, Check, FolderKanban, Inbox, MessageCircle, Palette, Search, Settings, Smartphone, Target } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx } from '../../lib/utils';
import { useWorkspace, type BackdropKey, type ThemeKey, type ViewKey } from '../../state/workspace';
import { OPEN_COMMAND_PALETTE_EVENT, openCommandPalette } from '../CommandPalette';
import { openOnAnotherDevice } from '../../features/access/OpenOnAnotherDevice';
import { useDropletOccluder } from '../sui-droplet-3d';
import { BrandMark } from '../ui/primitives';
import { ThemeToggle } from './ThemeToggle';

export interface NavItem {
  key: ViewKey;
  label: string;
  /** Short form for the phone tab bar. */
  short: string;
  icon: typeof Inbox;
  /** Other views that keep this item highlighted. */
  also?: ViewKey[];
  mobile: boolean;
}

export const NAV_ITEMS: NavItem[] = [
  { key: 'home', label: 'Chats', short: 'Chats', icon: MessageCircle, mobile: true },
  { key: 'attention', label: 'Needs You', short: 'Needs You', icon: Inbox, mobile: true },
  { key: 'projects', label: 'Team projects', short: 'Projects', icon: FolderKanban, mobile: true },
  { key: 'missions', label: 'Missions & playbooks', short: 'Missions', icon: Target, also: ['playbooks', 'rsi'], mobile: true },
  { key: 'apps', label: 'Applications', short: 'Apps', icon: Blocks, mobile: false },
  { key: 'quota', label: 'Quota & usage', short: 'Quota', icon: BarChart3, mobile: false },
  { key: 'connect', label: 'Connect & security', short: 'Connect', icon: Smartphone, mobile: false },
  { key: 'settings', label: 'Settings', short: 'Settings', icon: Settings, mobile: false },
];

export function isNavActive(item: NavItem, view: ViewKey): boolean {
  return item.key === view || Boolean(item.also?.includes(view));
}

export function navBadgeLabel(count: number): string {
  return count > 99 ? '99+' : String(count);
}

export const THEME_OPTIONS: Array<{ key: ThemeKey; label: string; swatch: string }> = [
  { key: 'day', label: 'Pure Mist · light', swatch: 'linear-gradient(135deg,#ffffff 55%,#bfe9ff)' },
  { key: 'onsen', label: 'Obsidian Aqua · dark', swatch: 'linear-gradient(135deg,#0b0e14 55%,#1d6f93)' },
  { key: 'clean', label: 'Paper · plain light', swatch: 'linear-gradient(135deg,#ffffff,#e4e4e7)' },
];

export const BACKDROP_OPTIONS: Array<{ key: BackdropKey; label: string }> = [
  { key: 'caustics', label: 'Water caustics' },
  { key: 'onsen', label: 'Dusk glow' },
  { key: 'clean', label: 'Still' },
];

const COMMAND_SHORTCUT_HINT = '⌘/Ctrl+K';

function RailTooltip({ children }: { children: ReactNode }) {
  return (
    <span
      aria-hidden="true"
      className="pointer-events-none absolute top-1/2 left-[calc(100%+10px)] z-[70] -translate-y-1/2 translate-x-1 rounded-[10px] border border-line-strong bg-raised px-2.5 py-1.5 text-left text-xs font-medium whitespace-nowrap text-ink opacity-0 shadow-pop transition-[opacity,transform] duration-150 group-hover:translate-x-0 group-hover:opacity-100 group-focus-within:translate-x-0 group-focus-within:opacity-100"
    >
      <span className="absolute top-1/2 -left-[5px] size-2.5 -translate-y-1/2 rotate-45 border-b border-l border-line-strong bg-raised" />
      {children}
    </span>
  );
}

function ShortcutKbd() {
  return <kbd className="ml-2 rounded border border-line bg-sunken px-1 py-0.5 font-mono text-[10px] text-ink-3">{COMMAND_SHORTCUT_HINT}</kbd>;
}

function moveFocusWithinPanel(panel: HTMLElement | null, key: string): boolean {
  if (!panel || !['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(key)) return false;
  const buttons = Array.from(panel.querySelectorAll<HTMLElement>('button:not(:disabled)'));
  if (!buttons.length) return false;
  const current = buttons.indexOf(document.activeElement as HTMLElement);
  const next = key === 'Home'
    ? 0
    : key === 'End'
      ? buttons.length - 1
      : key === 'ArrowDown'
        ? current < 0 ? 0 : (current + 1) % buttons.length
        : current < 0 ? buttons.length - 1 : (current - 1 + buttons.length) % buttons.length;
  buttons[next]?.focus();
  return true;
}

function AppearancePopover({ id, panelRef }: { id: string; panelRef: React.RefObject<HTMLDivElement | null> }) {
  const { state, setTheme, setBackdrop } = useWorkspace();
  useDropletOccluder(panelRef);
  return (
    <div
      ref={panelRef}
      id={id}
      role="dialog"
      aria-label="Theme and water backdrop"
      onKeyDown={(event) => {
        if (moveFocusWithinPanel(panelRef.current, event.key)) event.preventDefault();
      }}
      className="popover-panel absolute bottom-0 left-[calc(100%+0.5rem)] z-50 max-h-[calc(100dvh-1.5rem)] w-64 overflow-y-auto p-1.5"
    >
      <div className="eyebrow px-2 pt-1.5 pb-1" id={`${id}-theme`}>Theme</div>
      <div role="radiogroup" aria-labelledby={`${id}-theme`}>
        {THEME_OPTIONS.map((theme) => (
          <button
            key={theme.key}
            type="button"
            role="radio"
            aria-checked={state.theme === theme.key}
            onClick={() => setTheme(theme.key)}
            className="ghost-button min-h-11 w-full justify-start gap-2.5 px-2 text-ink-2 aria-checked:text-ink"
          >
            <span className="size-5 rounded-md border border-line-strong" style={{ background: theme.swatch }} aria-hidden />
            <span>{theme.label}</span>
            {state.theme === theme.key && <Check className="ml-auto size-3.5 text-accent" aria-hidden />}
          </button>
        ))}
      </div>
      <div className="eyebrow mt-1.5 border-t border-line px-2 pt-2.5 pb-1" id={`${id}-backdrop`}>Water backdrop</div>
      <div role="radiogroup" aria-labelledby={`${id}-backdrop`}>
        {BACKDROP_OPTIONS.map((backdrop) => (
          <button
            key={backdrop.key}
            type="button"
            role="radio"
            aria-checked={state.backdrop === backdrop.key}
            onClick={() => setBackdrop(backdrop.key)}
            className="ghost-button min-h-11 w-full justify-start px-2 text-ink-2 aria-checked:text-ink"
          >
            {backdrop.label}
            {state.backdrop === backdrop.key && <Check className="ml-auto size-3.5 text-accent" aria-hidden />}
          </button>
        ))}
      </div>
    </div>
  );
}

function skipToContent(event: ReactMouseEvent<HTMLAnchorElement>) {
  event.preventDefault();
  const main = document.querySelector('main');
  if (!(main instanceof HTMLElement)) return;
  if (!main.id) main.id = 'main-content';
  if (!main.hasAttribute('tabindex')) main.setAttribute('tabindex', '-1');
  main.focus();
  if (typeof main.scrollIntoView === 'function') main.scrollIntoView({ block: 'start' });
}

export function LeftRail() {
  const { state, setActiveView } = useWorkspace();
  const [appearanceOpen, setAppearanceOpen] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const focusAppearanceOnOpenRef = useRef(false);
  useDismissable(appearanceOpen, () => setAppearanceOpen(false), panelRef, triggerRef);

  useEffect(() => {
    const main = document.querySelector('main');
    if (!(main instanceof HTMLElement)) return;
    if (!main.id) main.id = 'main-content';
    if (!main.hasAttribute('tabindex')) main.setAttribute('tabindex', '-1');
  }, []);

  useEffect(() => {
    const closeAppearance = () => setAppearanceOpen(false);
    window.addEventListener(OPEN_COMMAND_PALETTE_EVENT, closeAppearance);
    return () => window.removeEventListener(OPEN_COMMAND_PALETTE_EVENT, closeAppearance);
  }, []);

  useEffect(() => {
    if (!appearanceOpen || !focusAppearanceOnOpenRef.current) return;
    focusAppearanceOnOpenRef.current = false;
    const selected = panelRef.current?.querySelector<HTMLElement>('[aria-checked="true"]') ?? panelRef.current?.querySelector<HTMLElement>('button');
    selected?.focus();
  }, [appearanceOpen]);

  const openAttention = state.attention.filter((item) => !item.resolved_at).length;
  const themeLabel = state.theme === 'onsen' ? 'Switch to light theme' : 'Switch to dark theme';

  return (
    <>
      <a
        href="#main-content"
        onClick={skipToContent}
        // One skip link for the whole app, styled by the shared .skip-link class. preventDefault in
        // skipToContent keeps the router's hash untouched.
        className="skip-link"
      >
        Skip to content
      </a>
      {/* Phones use the bottom tab bar instead, so the rail only exists from `md` up. */}
      <nav className="relative z-[70] hidden h-full w-14 shrink-0 flex-col items-center border-r border-line bg-shell py-3 md:flex" aria-label="Primary navigation">
        <BrandMark className="mb-3 size-9" />
        <div className="flex flex-1 flex-col items-center gap-1.5">
          {NAV_ITEMS.map((item) => {
            const Icon = item.icon;
            const active = isNavActive(item, state.activeView);
            const badge = item.key === 'attention' ? openAttention : 0;
            return (
              <button
                key={item.key}
                type="button"
                aria-label={badge ? `${item.label} (${badge} waiting)` : item.label}
                aria-current={active ? 'page' : undefined}
                onClick={() => setActiveView(item.key)}
                className={cx(
                  'ghost-button group relative size-11 rounded-xl',
                  active && 'bg-accent-soft text-accent ring-1 ring-accent-line ring-inset hover:bg-accent-soft! hover:text-accent!',
                )}
              >
                {active && <span className="absolute top-2 bottom-2 left-1 w-1 rounded-full bg-accent-bright" aria-hidden />}
                <Icon className="size-5" strokeWidth={active ? 2.2 : 1.8} aria-hidden />
                {badge > 0 && (
                  <span className="absolute top-0 right-0 grid h-4 min-w-4 -translate-y-1/3 translate-x-1/2 place-items-center rounded-full bg-rose-700 px-1 text-[10px] leading-none font-semibold text-white tabular-nums ring-2 ring-shell" aria-hidden>
                    {navBadgeLabel(badge)}
                  </span>
                )}
                <RailTooltip>{item.label}</RailTooltip>
              </button>
            );
          })}
        </div>
        <div className="relative flex flex-col items-center gap-1 border-t border-line pt-2">
          <button
            type="button"
            aria-label="Search or command"
            aria-keyshortcuts="Control+K Meta+K"
            onClick={openCommandPalette}
            className="ghost-button group relative size-11 rounded-xl"
          >
            <Search className="size-[18px]" aria-hidden />
            <RailTooltip>Search or command <ShortcutKbd /></RailTooltip>
          </button>
          <button
            type="button"
            aria-label="Open on another device"
            onClick={openOnAnotherDevice}
            className="ghost-button group relative size-11 rounded-xl"
          >
            <Smartphone className="size-[18px]" aria-hidden />
            <RailTooltip>Open on another device</RailTooltip>
          </button>
          <span className="group relative inline-flex">
            <ThemeToggle className="size-11 rounded-xl" />
            <RailTooltip>{themeLabel}</RailTooltip>
          </span>
          <button
            ref={triggerRef}
            type="button"
            aria-label="Theme and backdrop switcher"
            aria-haspopup="dialog"
            aria-expanded={appearanceOpen}
            aria-controls={appearanceOpen ? 'theme-popover' : undefined}
            onClick={(event) => {
              focusAppearanceOnOpenRef.current = event.detail === 0;
              setAppearanceOpen((open) => !open);
            }}
            className={cx('ghost-button group relative size-11 rounded-xl', appearanceOpen && 'bg-hover text-ink')}
          >
            <Palette className="size-[18px]" aria-hidden />
            {!appearanceOpen && <RailTooltip>Theme and backdrop</RailTooltip>}
          </button>
          {appearanceOpen && <AppearancePopover id="theme-popover" panelRef={panelRef} />}
        </div>
      </nav>
    </>
  );
}
