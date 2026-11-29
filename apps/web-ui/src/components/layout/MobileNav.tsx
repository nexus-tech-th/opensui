import { useEffect, useRef, useState } from 'react';
import { MoreHorizontal, Search } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx } from '../../lib/utils';
import { useWorkspace, type ViewKey } from '../../state/workspace';
import { openCommandPalette } from '../CommandPalette';
import { useDropletOccluder } from '../sui-droplet-3d';
import { NAV_ITEMS, isNavActive, type NavItem } from './LeftRail';

const MORE_VIEW_KEYS: ViewKey[] = ['apps', 'quota', 'connect', 'settings'];

function moreNavigationItems(): NavItem[] {
  return MORE_VIEW_KEYS.flatMap((key) => {
    const item = NAV_ITEMS.find((candidate) => candidate.key === key);
    return item ? [item] : [];
  });
}

/** The phone's thumb-first tab bar: five primary destinations, with low-frequency destinations staged in More. */
export function MobileNav() {
  const { state, setActiveView, setSidebarOpen } = useWorkspace();
  const [moreOpen, setMoreOpen] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const moreTriggerRef = useRef<HTMLButtonElement>(null);
  useDismissable(moreOpen, () => setMoreOpen(false), panelRef, moreTriggerRef);
  useDropletOccluder(panelRef, moreOpen);

  const openAttention = state.attention.filter((item) => !item.resolved_at).length;
  const mobileItems = NAV_ITEMS.filter((item) => item.mobile);
  const moreItems = moreNavigationItems();
  const moreActive = moreItems.some((item) => isNavActive(item, state.activeView));

  useEffect(() => {
    if (!moreOpen) return;
    panelRef.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
  }, [moreOpen]);

  const chooseView = (view: ViewKey) => {
    setMoreOpen(false);
    setSidebarOpen(false);
    setActiveView(view);
  };

  return (
    <nav className="relative z-30 grid shrink-0 grid-cols-5 border-t border-line bg-shell pb-[env(safe-area-inset-bottom)] md:hidden" aria-label="Mobile navigation">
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
            onClick={() => chooseView(item.key)}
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

      <button
        ref={moreTriggerRef}
        type="button"
        aria-label="More"
        aria-haspopup="menu"
        aria-expanded={moreOpen}
        aria-current={moreActive ? 'page' : undefined}
        onClick={() => {
          setSidebarOpen(false);
          setMoreOpen((open) => !open);
        }}
        className={cx('flex h-14 min-w-11 flex-col items-center justify-center gap-1', moreActive || moreOpen ? 'text-accent' : 'text-ink-3')}
      >
        <span className={cx('relative grid h-6 w-12 place-items-center rounded-full transition-colors', (moreActive || moreOpen) && 'bg-accent-soft')}>
          <MoreHorizontal className="size-5" strokeWidth={moreActive || moreOpen ? 2.2 : 1.8} />
        </span>
        <span className={cx('text-[10.5px] leading-none whitespace-nowrap', moreActive || moreOpen ? 'font-semibold' : 'font-medium')}>More</span>
      </button>

      {moreOpen && (
        <div
          ref={panelRef}
          role="menu"
          aria-label="More navigation"
          className="popover-panel absolute right-2 bottom-[calc(100%+0.5rem)] left-2 z-50 overflow-hidden border-line-strong bg-raised/90 p-1.5 shadow-pop backdrop-blur-xl"
        >
          <div className="eyebrow px-2 pt-1 pb-1.5">More</div>
          {moreItems.map((item) => {
            const Icon = item.icon;
            const active = isNavActive(item, state.activeView);
            return (
              <button
                key={item.key}
                type="button"
                role="menuitem"
                aria-current={active ? 'page' : undefined}
                onClick={() => chooseView(item.key)}
                className={cx('ghost-button min-h-11 w-full justify-start gap-2.5 px-2.5 text-[13px]', active ? 'bg-accent-soft text-accent' : 'text-ink-2')}
              >
                <Icon className="size-4 shrink-0" />
                <span className="flex-1 text-left">{item.short}</span>
              </button>
            );
          })}
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setMoreOpen(false);
              setSidebarOpen(false);
              openCommandPalette();
            }}
            className="ghost-button min-h-11 w-full justify-start gap-2.5 border-t border-line px-2.5 text-[13px] text-ink-2"
          >
            <Search className="size-4 shrink-0" />
            <span className="flex-1 text-left">Search &amp; Commands</span>
            <kbd className="rounded border border-line px-1.5 py-0.5 font-mono text-[10px] text-ink-3">⌘K</kbd>
          </button>
        </div>
      )}
    </nav>
  );
}
