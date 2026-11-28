import { Moon, Sun } from 'lucide-react';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';

/** One tap between crisp light and obsidian dark. The other looks live in the appearance menu. */
export function ThemeToggle({ className }: { className?: string }) {
  const { state, setTheme } = useWorkspace();
  const dark = state.theme === 'onsen';
  const label = dark ? 'Switch to light theme' : 'Switch to dark theme';
  return (
    <button type="button" className={cx('ghost-button', className)} onClick={() => setTheme(dark ? 'day' : 'onsen')} aria-label={label} title={label}>
      {dark ? <Sun className="size-[18px]" /> : <Moon className="size-[18px]" />}
    </button>
  );
}
