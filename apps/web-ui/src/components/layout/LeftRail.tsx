import { useState } from 'react';
import { BarChart3, ClipboardList, Droplets, Palette, Settings, Smartphone, Waves, Workflow } from 'lucide-react';
import { cx } from '../../lib/utils';
import { useWorkspace, type BackdropKey, type ThemeKey, type ViewKey } from '../../state/workspace';

const navItems: Array<{ key: ViewKey; label: string; icon: typeof Droplets }> = [
  { key: 'home', label: 'Home / Chats', icon: Droplets },
  { key: 'missions', label: 'Missions / Tasks', icon: ClipboardList },
  { key: 'playbooks', label: 'Playbooks / Flows', icon: Workflow },
  { key: 'quota', label: 'Quota & Usage', icon: BarChart3 },
  { key: 'connect', label: 'Connect & Security', icon: Smartphone },
  { key: 'settings', label: 'Settings / Setup', icon: Settings },
];

const themes: Array<{ key: ThemeKey; label: string; swatch: string }> = [
  { key: 'day', label: 'Soft Pastel Day Water', swatch: 'linear-gradient(135deg,#aeeaff,#fff6cf)' },
  { key: 'onsen', label: 'Cozy Night Onsen', swatch: 'linear-gradient(135deg,#17253f,#8f75f4)' },
  { key: 'clean', label: 'Minimal Clean', swatch: 'linear-gradient(135deg,#ffffff,#dff3fa)' },
];

const backdrops: Array<{ key: BackdropKey; label: string }> = [
  { key: 'caustics', label: 'Caustics Ripple' },
  { key: 'onsen', label: 'Night Onsen' },
  { key: 'clean', label: 'Clean Solid' },
];

export function LeftRail() {
  const { state, setActiveView, setTheme, setBackdrop } = useWorkspace();
  const [themeOpen, setThemeOpen] = useState(false);

  return (
    <nav className="glass-panel relative z-40 flex h-full w-14 shrink-0 flex-col items-center rounded-r-[1.4rem] py-3" aria-label="Primary navigation">
      <div className="mb-3 grid size-10 place-items-center rounded-2xl bg-gradient-to-br from-sky-300 to-blue-500 text-xl shadow-lg shadow-sky-300/40">
        💧
      </div>
      <div className="flex flex-1 flex-col items-center gap-2">
        {navItems.map((item) => {
          const Icon = item.icon;
          const active = state.activeView === item.key || (item.key === 'home' && state.activeView === 'attention');
          return (
            <button
              key={item.key}
              type="button"
              title={item.label}
              aria-label={item.label}
              onClick={() => setActiveView(item.key)}
              className={cx(
                'icon-button size-10 rounded-2xl transition-all',
                active && 'border-sky-300 bg-sky-100 text-sky-700 shadow-md shadow-sky-200/50',
              )}
            >
              <Icon className="size-5" strokeWidth={2.3} />
            </button>
          );
        })}
      </div>
      <div className="relative flex flex-col items-center gap-2">
        <button
          type="button"
          title="Theme & animated water backdrop"
          aria-label="Theme and backdrop switcher"
          onClick={() => setThemeOpen((open) => !open)}
          className={cx('icon-button size-10 rounded-2xl', themeOpen && 'bg-sky-100 text-sky-700')}
        >
          <Palette className="size-5" />
        </button>
        <div className="grid size-10 place-items-center rounded-2xl border border-white/50 bg-white/35 text-sky-600" title={`Backdrop: ${state.backdrop}`}>
          <Waves className="size-5" />
        </div>
        {themeOpen && (
          <div className="glass-panel absolute bottom-0 left-12 z-50 w-64 rounded-3xl p-3 text-slate-700 shadow-2xl">
            <div className="mb-2 text-xs font-black tracking-wide text-sky-700 uppercase">Theme</div>
            <div className="space-y-2">
              {themes.map((theme) => (
                <button
                  key={theme.key}
                  type="button"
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
              {backdrops.map((backdrop) => (
                <button
                  key={backdrop.key}
                  type="button"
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
        )}
      </div>
    </nav>
  );
}
