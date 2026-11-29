import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import { NAV_ITEMS, isNavActive } from './LeftRail';

/** The phone's thumb-first tab bar. It replaces the desktop rail below `md`. */
export function MobileNav() {
  const { state, setActiveView, setSidebarOpen } = useWorkspace();
  const openAttention = state.attention.filter((item) => !item.resolved_at).length;
  const mobileItems = NAV_ITEMS.filter((item) => item.mobile);
  return (
    <nav className="relative z-30 grid shrink-0 border-t border-line bg-shell pb-[env(safe-area-inset-bottom)] md:hidden" style={{ gridTemplateColumns: `repeat(${mobileItems.length}, minmax(0, 1fr))` }} aria-label="Mobile navigation">
      {mobileItems.map((item) => {
        const Icon = item.icon;
        const active = isNavActive(item, state.activeView);
        const badge = item.key === 'attention' ? openAttention : 0;
        return (
          <button
            key={item.key}
            type="button"
            aria-label={badge ? `${item.short} (${badge} waiting)` : item.short}
            aria-current={active ? 'page' : undefined}
            onClick={() => {
              setSidebarOpen(false);
              setActiveView(item.key);
            }}
            className={cx('flex h-14 min-w-11 flex-col items-center justify-center gap-1', active ? 'text-accent' : 'text-ink-3')}
          >
            <span className={cx('relative grid h-6 w-12 place-items-center rounded-full transition-colors', active && 'bg-accent-soft')}>
              <Icon className="size-5" strokeWidth={active ? 2.2 : 1.8} />
              {badge > 0 && (
                <span className="absolute -top-1 right-1 grid h-4 min-w-4 place-items-center rounded-full bg-rose-700 px-1 text-[10px] leading-none font-semibold text-white tabular-nums ring-2 ring-shell" aria-hidden>
                  {badge}
                </span>
              )}
            </span>
            <span className={cx('text-[10.5px] leading-none whitespace-nowrap', active ? 'font-semibold' : 'font-medium')}>{item.short}</span>
          </button>
        );
      })}
    </nav>
  );
}
