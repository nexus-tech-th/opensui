import { useEffect } from 'react';
import { Moon, Sun } from 'lucide-react';
import { readChoice, writePref } from '../../lib/prefs';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';

const LIGHT_THEMES = ['day', 'clean'] as const;
const LIGHT_THEME_PREF_KEY = 'opensui.lightTheme';

/** One tap between crisp light and obsidian dark. The other looks live in the appearance menu. */
export function ThemeToggle({ className }: { className?: string }) {
  const { state, setTheme } = useWorkspace();
  const dark = state.theme === 'onsen';
  const label = dark ? 'Switch to light theme' : 'Switch to dark theme';

  // Whichever light look the viewer last chose (Pure Mist or Paper) is the one they come back to.
  useEffect(() => {
    if (state.theme !== 'onsen') writePref(LIGHT_THEME_PREF_KEY, state.theme);
  }, [state.theme]);

  const toggle = () => setTheme(dark ? readChoice(LIGHT_THEME_PREF_KEY, LIGHT_THEMES, 'day') : 'onsen');

  return (
    <button type="button" className={cx('ghost-button', className)} onClick={toggle} aria-label={label} title={label}>
      <span key={state.theme} className="theme-toggle-icon">
        {dark ? <Sun className="size-[18px]" /> : <Moon className="size-[18px]" />}
      </span>
    </button>
  );
}
