import { useEffect, useRef, useState } from 'react';
import { MoreHorizontal, Search, Smartphone } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx } from '../../lib/utils';
import { useWorkspace, type ViewKey } from '../../state/workspace';
import { OPEN_COMMAND_PALETTE_EVENT, openCommandPalette } from '../CommandPalette';
import { openOnAnotherDevice } from '../../features/access/OpenOnAnotherDevice';
import { useDropletOccluder } from '../sui-droplet-3d';
import { NAV_ITEMS, isNavActive, navBadgeLabel, type NavItem } from './LeftRail';

const MORE_VIEW_KEYS: ViewKey[] = ['apps', 'quota', 'connect', 'settings'];
const COMMAND_SHORTCUT_HINT = '⌘/Ctrl+K';

function moreNavigationItems(): NavItem[] {
  return MORE_VIEW_KEYS.flatMap((key) => {
    const item = NAV_ITEMS.find((candidate) => candidate.key === key);
    return item ? [item] : [];
  });
}

function moveMenuFocus(panel: HTMLElement | null, key: string): boolean {
  if (!panel || !['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(key)) return false;
  const items = Array.from(panel.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)'));
  if (!items.length) return false;
  const current = items.indexOf(document.activeElement as HTMLElement);
  const next = key === 'Home'
    ? 0
    : key === 'End'
      ? items.length - 1
      : key === 'ArrowDown'
        ? current < 0 ? 0 : (current + 1) % items.length
        : current < 0 ? items.length - 1 : (current - 1 + items.length) % items.length;
  items[next]?.focus();
  return true;
}

/** The phone's thumb-first tab bar: five primary destinations, with low-frequency destinations staged in More. */
export function MobileNav() {
  const { state, setActiveView, setSidebarOpen } = useWorkspace();
  const [moreOpen, setMoreOpen] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const moreTriggerRef = useRef<HTMLButtonElement>(null);
  const focusMenuOnOpenRef = useRef(false);
  useDismissable(moreOpen, () => setMoreOpen(false), panelRef, moreTriggerRef);
  useDropletOccluder(panelRef, moreOpen);

  const openAttention = state.attention.filter((item) => !item.resolved_at).length;
  const mobileItems = NAV_ITEMS.filter((item) => item.mobile);
  const moreItems = moreNavigationItems();
  const moreActive = moreItems.some((item) => isNavActive(item, state.activeView));

  useEffect(() => {
    const closeMore = () => setMoreOpen(false);
    window.addEventListener(OPEN_COMMAND_PALETTE_EVENT, closeMore);
    return () => window.removeEventListener(OPEN_COMMAND_PALETTE_EVENT, closeMore);
  }, []);

  useEffect(() => {
    if (!moreOpen || !focusMenuOnOpenRef.current) return;
    focusMenuOnOpenRef.current = false;
    panelRef.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
  }, [moreOpen]);

  const chooseView = (view: ViewKey) => {
    setMoreOpen(false);
    setSidebarOpen(false);
    setActiveView(view);
  };

  return (
    <nav
      className={cx(
        'relative grid shrink-0 grid-cols-6 border-t border-line bg-shell pr-[env(safe-area-inset-right)] pb-[env(safe-area-inset-bottom)] pl-[env(safe-area-inset-left)] md:hidden',
        moreOpen ? 'z-[70]' : 'z-30',
      )}
      aria-label="Mobile navigation"
    >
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
            <span className={cx('relative grid h-6 w-12 place-items-center rounded-full transition-colors', active && 'bg-accent-soft ring-1 ring-accent-line ring-inset')}>
              <Icon className="size-5" strokeWidth={active ? 2.2 : 1.8} aria-hidden />
              {badge > 0 && (
                <span className="absolute top-0 right-0 grid h-4 min-w-4 -translate-y-1/3 translate-x-1/2 place-items-center rounded-full bg-rose-700 px-1 text-[10px] leading-none font-semibold text-white tabular-nums ring-2 ring-shell" aria-hidden>
                  {navBadgeLabel(badge)}
                </span>
              )}
            </span>
            <span className={cx('text-[10.5px] leading-none whitespace-nowrap', active ? 'font-semibold' : 'font-medium')}>{item.short}</span>
          </button>
        );
      })}

      <button
        type="button"
        aria-label="Open on another device"
        onClick={() => {
          setSidebarOpen(false);
          setMoreOpen(false);
          openOnAnotherDevice();
        }}
        className="flex h-14 min-w-11 flex-col items-center justify-center gap-1 text-ink-3"
      >
        <span className="grid h-6 w-12 place-items-center rounded-full transition-colors">
          <Smartphone className="size-5" strokeWidth={1.8} aria-hidden />
        </span>
        <span className="text-[10.5px] leading-none font-medium whitespace-nowrap">Open</span>
      </button>

      <button
        ref={moreTriggerRef}
        type="button"
        aria-label="More"
        aria-haspopup="menu"
        aria-expanded={moreOpen}
        aria-current={moreActive ? 'page' : undefined}
        onClick={(event) => {
          focusMenuOnOpenRef.current = event.detail === 0;
          setSidebarOpen(false);
          setMoreOpen((open) => !open);
        }}
        className={cx('flex h-14 min-w-11 flex-col items-center justify-center gap-1', moreActive ? 'text-accent' : moreOpen ? 'text-ink' : 'text-ink-3')}
      >
        <span className={cx('relative grid h-6 w-12 place-items-center rounded-full transition-colors', moreActive ? 'bg-accent-soft ring-1 ring-accent-line ring-inset' : moreOpen && 'bg-sunken ring-1 ring-line ring-inset')}>
          <MoreHorizontal className="size-5" strokeWidth={moreActive || moreOpen ? 2.2 : 1.8} aria-hidden />
        </span>
        <span className={cx('text-[10.5px] leading-none whitespace-nowrap', moreActive || moreOpen ? 'font-semibold' : 'font-medium')}>More</span>
      </button>

      {moreOpen && (
        <>
          <div
            aria-hidden="true"
            data-testid="mobile-more-scrim"
            className="fixed inset-x-0 top-0 bottom-[calc(3.5rem+env(safe-area-inset-bottom))] z-40 bg-slate-950/25 backdrop-blur-[1px]"
            onClick={() => setMoreOpen(false)}
          />
          <div
            ref={panelRef}
            role="menu"
            aria-label="More navigation"
            onKeyDown={(event) => {
              if (moveMenuFocus(panelRef.current, event.key)) event.preventDefault();
            }}
            className="popover-panel absolute right-2 bottom-[calc(100%+0.5rem)] left-2 z-50 max-h-[min(70dvh,24rem)] overflow-y-auto border-line-strong bg-raised/95 p-1.5 shadow-pop backdrop-blur-xl"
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
                  className={cx('ghost-button min-h-11 w-full justify-start gap-2.5 px-2.5 text-[13px]', active ? 'bg-accent-soft text-accent ring-1 ring-accent-line ring-inset' : 'text-ink-2')}
                >
                  <Icon className="size-4 shrink-0" aria-hidden />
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
                openOnAnotherDevice();
              }}
              className="ghost-button min-h-11 w-full justify-start gap-2.5 border-t border-line px-2.5 text-[13px] text-ink-2"
            >
              <Smartphone className="size-4 shrink-0" aria-hidden />
              <span className="flex-1 text-left">Open on another device</span>
            </button>
            <button
              type="button"
              role="menuitem"
              aria-keyshortcuts="Control+K Meta+K"
              onClick={() => {
                setMoreOpen(false);
                setSidebarOpen(false);
                moreTriggerRef.current?.focus();
                openCommandPalette();
              }}
              className="ghost-button min-h-11 w-full justify-start gap-2.5 border-t border-line px-2.5 text-[13px] text-ink-2"
            >
              <Search className="size-4 shrink-0" aria-hidden />
              <span className="flex-1 text-left">Search or command</span>
              <kbd className="rounded border border-line px-1.5 py-0.5 font-mono text-[10px] text-ink-3">{COMMAND_SHORTCUT_HINT}</kbd>
            </button>
          </div>
        </>
      )}
    </nav>
  );
}
