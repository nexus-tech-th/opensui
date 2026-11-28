import { useRef, useState } from 'react';
import { BarChart3, ClipboardList, Droplets, Palette, Settings, Smartphone, Waves, Workflow } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx } from '../../lib/utils';
import { useWorkspace, type BackdropKey, type ThemeKey, type ViewKey } from '../../state/workspace';
import { useDropletOccluder } from '../sui-droplet-3d';

const navItems: Array<{ key: ViewKey; label: string; icon: typeof Droplets }> = [
  { key: 'home', label: 'Home / Chats', icon: Droplets },
  { key: 'missions', label: 'Missions / Tasks', icon: ClipboardList },
  { key: 'playbooks', label: 'Playbooks / Flows', icon: Workflow },
  { key: 'quota', label: 'Quota & Usage', icon: BarChart3 },
  { key: 'connect', label: 'Connect & Security', icon: Smartphone },
  { key: 'settings', label: 'Settings / Setup', icon: Settings },
];

export const THEME_OPTIONS: Array<{ key: ThemeKey; label: string; swatch: string }> = [
  { key: 'day', label: 'Soft Pastel Day Water', swatch: 'linear-gradient(135deg,#aeeaff,#fff6cf)' },
  { key: 'onsen', label: 'Cozy Night Onsen', swatch: 'linear-gradient(135deg,#17253f,#8f75f4)' },
  { key: 'clean', label: 'Minimal Clean', swatch: 'linear-gradient(135deg,#ffffff,#dff3fa)' },
];

export const BACKDROP_OPTIONS: Array<{ key: BackdropKey; label: string }> = [
  { key: 'caustics', label: 'Caustics Ripple' },
  { key: 'onsen', label: 'Night Onsen' },
  { key: 'clean', label: 'Clean Solid' },
];

function ThemePopover({ id, panelRef }: { id: string; panelRef: React.RefObject<HTMLDivElement | null> }) {
  const { state, setTheme, setBackdrop } = useWorkspace();
  useDropletOccluder(panelRef);
  return (
    <div ref={panelRef} id={id} role="dialog" aria-label="Theme and water backdrop" className="popover-panel absolute bottom-0 left-12 z-50 w-64 rounded-3xl p-3 text-slate-700">
      <div className="mb-2 text-xs font-black tracking-wide text-sky-700 uppercase">Theme</div>
      <div className="space-y-2">
        {THEME_OPTIONS.map((theme) => (
          <button
            key={theme.key}
            type="button"
            aria-pressed={state.theme === theme.key}
            onClick={() => setTheme(theme.key)}
            className={cx(
              'flex w-full items-center gap-3 rounded-2xl border p-2 text-left text-sm font-bold transition hover:bg-white/60',
              state.theme === theme.key ? 'border-sky-300 bg-sky-50' : 'border-transparent bg-white/30',
            )}
          >
            <span className="size-8 rounded-xl border border-white/70 shadow-inner" style={{ background: theme.swatch }} />
            <span>{theme.label}</span>
          </button>
        ))}
      </div>
      <div className="mt-3 mb-2 text-xs font-black tracking-wide text-sky-700 uppercase">Water Backdrop</div>
      <div className="grid grid-cols-1 gap-1">
        {BACKDROP_OPTIONS.map((backdrop) => (
          <button
            key={backdrop.key}
            type="button"
            aria-pressed={state.backdrop === backdrop.key}
            onClick={() => setBackdrop(backdrop.key)}
            className={cx(
              'rounded-xl px-3 py-2 text-left text-xs font-bold transition',
              state.backdrop === backdrop.key ? 'bg-sky-500 text-white shadow' : 'bg-white/35 hover:bg-white/70',
            )}
          >
            {backdrop.label}
          </button>
        ))}
      </div>
    </div>
  );
}

export function LeftRail() {
  const { state, setActiveView, setBackdrop } = useWorkspace();
  const [themeOpen, setThemeOpen] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  useDismissable(themeOpen, () => setThemeOpen(false), panelRef, triggerRef);

  const openAttention = state.attention.filter((item) => !item.resolved_at).length;
  const backdropIndex = BACKDROP_OPTIONS.findIndex((option) => option.key === state.backdrop);
  const nextBackdrop = BACKDROP_OPTIONS[(backdropIndex + 1) % BACKDROP_OPTIONS.length];

  return (
    <nav className="glass-panel relative z-40 flex h-full w-14 shrink-0 flex-col items-center rounded-r-[1.4rem] py-3" aria-label="Primary navigation">
      <div className="mb-3 grid size-10 place-items-center rounded-2xl bg-gradient-to-br from-sky-300 to-blue-500 text-xl shadow-lg shadow-sky-300/40" aria-hidden>
        💧
      </div>
      <div className="flex flex-1 flex-col items-center gap-2">
        {navItems.map((item) => {
          const Icon = item.icon;
          const active = state.activeView === item.key || (item.key === 'home' && state.activeView === 'attention');
          const badge = item.key === 'home' ? openAttention : 0;
          return (
            <button
              key={item.key}
              type="button"
              title={item.label}
              aria-label={badge ? `${item.label} (${badge} need you)` : item.label}
              aria-current={active ? 'page' : undefined}
              onClick={() => setActiveView(item.key)}
              className={cx(
                'icon-button relative size-10 rounded-2xl transition-all',
                active && 'border-sky-300 bg-sky-100 text-sky-700 shadow-md shadow-sky-200/50',
              )}
            >
              <Icon className="size-5" strokeWidth={2.3} />
              {badge > 0 && (
                <span className="absolute -top-1 -right-1 grid min-w-4 place-items-center rounded-full bg-rose-500 px-1 text-[9px] font-black text-white" aria-hidden>
                  {badge}
                </span>
              )}
            </button>
          );
        })}
      </div>
      <div className="relative flex flex-col items-center gap-2">
        <button
          ref={triggerRef}
          type="button"
          title="Theme & animated water backdrop"
          aria-label="Theme and backdrop switcher"
          aria-haspopup="dialog"
          aria-expanded={themeOpen}
          aria-controls="theme-popover"
          onClick={() => setThemeOpen((open) => !open)}
          className={cx('icon-button size-10 rounded-2xl', themeOpen && 'bg-sky-100 text-sky-700')}
        >
          <Palette className="size-5" />
        </button>
        <button
          type="button"
          className="icon-button size-10 rounded-2xl"
          title={`Next water backdrop: ${nextBackdrop.label}`}
          aria-label={`Switch water backdrop to ${nextBackdrop.label}`}
          onClick={() => setBackdrop(nextBackdrop.key)}
        >
          <Waves className="size-5" />
        </button>
        {themeOpen && <ThemePopover id="theme-popover" panelRef={panelRef} />}
      </div>
    </nav>
  );
}
