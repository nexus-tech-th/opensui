import { useRef, useState } from 'react';
import { BarChart3, Blocks, Check, FolderKanban, Inbox, MessageCircle, Palette, Search, Settings, Smartphone, Target } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx } from '../../lib/utils';
import { useWorkspace, type BackdropKey, type ThemeKey, type ViewKey } from '../../state/workspace';
import { openCommandPalette } from '../CommandPalette';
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
  { key: 'projects', label: 'Team Projects', short: 'Projects', icon: FolderKanban, mobile: true },
  { key: 'missions', label: 'Missions & Playbooks', short: 'Missions', icon: Target, also: ['playbooks'], mobile: true },
  { key: 'apps', label: 'Applications', short: 'Apps', icon: Blocks, mobile: false },
  { key: 'quota', label: 'Quota & Usage', short: 'Quota', icon: BarChart3, mobile: false },
  { key: 'connect', label: 'Connect & Security', short: 'Connect', icon: Smartphone, mobile: false },
  { key: 'settings', label: 'Settings', short: 'Settings', icon: Settings, mobile: false },
];

export function isNavActive(item: NavItem, view: ViewKey): boolean {
  return item.key === view || Boolean(item.also?.includes(view));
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

function AppearancePopover({ id, panelRef }: { id: string; panelRef: React.RefObject<HTMLDivElement | null> }) {
  const { state, setTheme, setBackdrop } = useWorkspace();
  useDropletOccluder(panelRef);
  return (
    <div ref={panelRef} id={id} role="dialog" aria-label="Theme and water backdrop" className="popover-panel absolute bottom-0 left-12 z-50 w-60 p-1.5">
      <div className="eyebrow px-2 pt-1.5 pb-1">Theme</div>
      {THEME_OPTIONS.map((theme) => (
        <button
          key={theme.key}
          type="button"
          aria-pressed={state.theme === theme.key}
          onClick={() => setTheme(theme.key)}
          className="ghost-button h-9 w-full justify-start gap-2.5 px-2 text-ink-2 aria-pressed:text-ink"
        >
          <span className="size-5 rounded-md border border-line-strong" style={{ background: theme.swatch }} />
          <span>{theme.label}</span>
          {state.theme === theme.key && <Check className="ml-auto size-3.5 text-accent" />}
        </button>
      ))}
      <div className="eyebrow mt-1.5 border-t border-line px-2 pt-2.5 pb-1">Water backdrop</div>
      {BACKDROP_OPTIONS.map((backdrop) => (
        <button
          key={backdrop.key}
          type="button"
          aria-pressed={state.backdrop === backdrop.key}
          onClick={() => setBackdrop(backdrop.key)}
          className="ghost-button h-8 w-full justify-start px-2 text-ink-2 aria-pressed:text-ink"
        >
          {backdrop.label}
          {state.backdrop === backdrop.key && <Check className="ml-auto size-3.5 text-accent" />}
        </button>
      ))}
    </div>
  );
}

export function LeftRail() {
  const { state, setActiveView } = useWorkspace();
  const [appearanceOpen, setAppearanceOpen] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  useDismissable(appearanceOpen, () => setAppearanceOpen(false), panelRef, triggerRef);

  const openAttention = state.attention.filter((item) => !item.resolved_at).length;

  return (
    // Phones use the bottom tab bar instead, so the rail only exists from `md` up.
    <nav className="relative z-40 hidden h-full w-14 shrink-0 flex-col items-center border-r border-line bg-shell py-3 md:flex" aria-label="Primary navigation">
      <BrandMark className="mb-3 size-9" />
      <div className="flex flex-1 flex-col items-center gap-1">
        {NAV_ITEMS.map((item) => {
          const Icon = item.icon;
          const active = isNavActive(item, state.activeView);
          const badge = item.key === 'attention' ? openAttention : 0;
          return (
            <button
              key={item.key}
              type="button"
              title={item.label}
              aria-label={badge ? `${item.label} (${badge} waiting)` : item.label}
              aria-current={active ? 'page' : undefined}
              onClick={() => setActiveView(item.key)}
              className={cx('ghost-button relative size-10 rounded-[10px]', active && 'bg-accent-soft text-accent hover:bg-accent-soft! hover:text-accent!')}
            >
              {active && <span className="absolute top-2.5 bottom-2.5 -left-2 w-[3px] rounded-r-full bg-accent-bright" aria-hidden />}
              <Icon className="size-[19px]" strokeWidth={active ? 2.2 : 1.8} />
              {badge > 0 && (
                <span className="absolute top-1 right-0.5 grid h-4 min-w-4 place-items-center rounded-full bg-rose-700 px-1 text-[10px] leading-none font-semibold text-white tabular-nums ring-2 ring-shell" aria-hidden>
                  {badge}
                </span>
              )}
            </button>
          );
        })}
      </div>
      <div className="relative flex flex-col items-center gap-1">
        <button
          type="button"
          title="Search or command (⌘K)"
          aria-label="Search or command (⌘K)"
          onClick={openCommandPalette}
          className="ghost-button size-10 rounded-[10px]"
        >
          <Search className="size-[18px]" />
        </button>
        <ThemeToggle className="size-10 rounded-[10px]" />
        <button
          ref={triggerRef}
          type="button"
          title="Appearance"
          aria-label="Theme and backdrop switcher"
          aria-haspopup="dialog"
          aria-expanded={appearanceOpen}
          aria-controls="theme-popover"
          onClick={() => setAppearanceOpen((open) => !open)}
          className={cx('ghost-button size-10 rounded-[10px]', appearanceOpen && 'bg-hover text-ink')}
        >
          <Palette className="size-[18px]" />
        </button>
        {appearanceOpen && <AppearancePopover id="theme-popover" panelRef={panelRef} />}
      </div>
    </nav>
  );
}
