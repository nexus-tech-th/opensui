import { act, fireEvent, render, screen } from '@testing-library/react';
import { useRef, useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { documentTitle } from '../../App';
import { UnlockCard } from '../../features/auth/UnlockCard';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { useDismissable } from '../../hooks/useDismissable';
import { useSelectedInView } from '../../hooks/useSelectedInView';
import { formatDurationSince, sentenceCase, statusLabel, timeAgo } from '../../lib/utils';
import { AGENT_STATUSES } from '../../types/protocol';
import { ErrorBoundary } from '../ErrorBoundary';
import { ThemeToggle } from '../layout/ThemeToggle';
import { Page, PageHeader, RiskBadge } from './primitives';
import { ToastStack } from './ToastStack';

const workspace = vi.hoisted(() => ({ current: {} as Record<string, unknown> }));
vi.mock('../../state/workspace', async (original) => ({
  ...(await original<typeof import('../../state/workspace')>()),
  useWorkspace: () => workspace.current,
}));

describe('chrome copy', () => {
  it('writes every agent status in sentence case, keeping the Needs You name', () => {
    for (const status of AGENT_STATUSES) {
      if (status === 'NEEDS_YOU') continue;
      expect(statusLabel(status)).toMatch(/^[A-Z][a-z]*( [a-z]+)*$/);
    }
    expect(statusLabel('NEEDS_YOU')).toBe('Needs You');
    expect(statusLabel('RATE_LIMIT_WAITING')).toBe('Rate limit waiting');
  });

  it('sentence-cases wire values without lowering acronyms', () => {
    expect(sentenceCase('result_available')).toBe('Result available');
    expect(sentenceCase('pr_ci_failed')).toBe('PR CI failed');
    expect(sentenceCase('  constructor  ')).toBe('Constructor');
    expect(sentenceCase('')).toBe('');
  });

  it('never prints NaN for an unreadable timestamp', () => {
    expect(timeAgo('not a date')).toBe('just now');
    expect(formatDurationSince('not a date')).toBe('0s');
  });

  it('writes risk badges in sentence case', () => {
    render(<RiskBadge risk="medium" />);
    expect(screen.getByText('Medium risk').className).not.toContain('capitalize');
  });

  it('names the browser tab after the place, with the waiting count first', () => {
    expect(documentTitle('attention', 'Kori', 5)).toBe('(5) Needs You · OpenSUI 水');
    expect(documentTitle('home', 'Kori', 0)).toBe('Kori · OpenSUI 水');
    expect(documentTitle('home', 'Kori', 3, 'locked')).toBe('Locked · OpenSUI 水');
  });
});

describe('page frame', () => {
  it('centres one shared frame and applies each view width to a left-aligned column inside it', () => {
    render(
      <Page width="max-w-[760px]">
        <PageHeader title="Needs You" />
      </Page>,
    );
    const column = screen.getByRole('heading', { level: 1 }).closest('header')!.parentElement!;
    expect(column.className).toContain('max-w-[760px]');
    expect(column.className).not.toContain('mx-auto');
    expect(column.parentElement!.className).toContain('mx-auto');
    expect(column.parentElement!.className).toContain('max-w-[1220px]');
  });
});

describe('layered keyboard dismissal', () => {
  function Nested() {
    const [dialog, setDialog] = useState(true);
    const [menu, setMenu] = useState(false);
    return dialog ? <Dialog onClose={() => setDialog(false)} menu={menu} setMenu={setMenu} /> : <span>closed</span>;
  }
  function Dialog({ onClose, menu, setMenu }: { onClose: () => void; menu: boolean; setMenu: (open: boolean) => void }) {
    const dialogRef = useRef<HTMLDivElement>(null);
    const menuRef = useRef<HTMLDivElement>(null);
    useDialogFocus(true, onClose, dialogRef);
    useDismissable(menu, () => setMenu(false), menuRef);
    return (
      <div ref={dialogRef} role="dialog" aria-label="Outer">
        <button type="button" onClick={() => setMenu(true)}>Open menu</button>
        {menu && <div ref={menuRef} role="menu">menu</div>}
      </div>
    );
  }

  it('closes the popover first and the dialog on the next Escape', () => {
    render(<Nested />);
    fireEvent.click(screen.getByRole('button', { name: 'Open menu' }));
    expect(screen.getByRole('menu')).toBeTruthy();
    fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' });
    expect(screen.queryByRole('menu')).toBeNull();
    expect(screen.getByRole('dialog')).toBeTruthy();
    fireEvent.keyDown(document.body, { key: 'Escape' });
    expect(screen.getByText('closed')).toBeTruthy();
  });
});

describe('useSelectedInView', () => {
  const rect = (left: number, width: number) => ({ left, right: left + width, width, top: 0, bottom: 40, height: 40, x: left, y: 0, toJSON: () => ({}) }) as DOMRect;
  const scrolls: number[] = [];

  beforeEach(() => {
    scrolls.length = 0;
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (this.getAttribute('role') === 'tablist') return rect(0, 300);
      return rect(Number(this.dataset.left ?? 0) - this.parentElement!.scrollLeft, 120);
    });
    Object.defineProperty(HTMLElement.prototype, 'scrollWidth', { configurable: true, get: () => 600 });
    Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 300 });
    Object.defineProperty(HTMLElement.prototype, 'scrollTo', {
      configurable: true,
      value(this: HTMLElement, options: ScrollToOptions) {
        scrolls.push(options.left!);
        this.scrollLeft = options.left!;
      },
    });
  });

  afterEach(() => {
    for (const name of ['scrollWidth', 'clientWidth', 'scrollTo']) delete (HTMLElement.prototype as unknown as Record<string, unknown>)[name];
  });

  function Tabs({ selected }: { selected: number }) {
    const ref = useRef<HTMLDivElement>(null);
    useSelectedInView(ref, selected);
    return (
      <div ref={ref} role="tablist">
        {[0, 1, 2, 3, 4].map((index) => (
          <button key={index} type="button" role="tab" aria-selected={index === selected} data-left={index * 120}>{index}</button>
        ))}
      </div>
    );
  }

  it('scrolls only as far as needed to clear the edge fade, and stays put when already visible', () => {
    const view = render(<Tabs selected={0} />);
    expect(scrolls).toEqual([]);
    view.rerender(<Tabs selected={2} />);
    // Tab 2 spans 240-360; it must end 32px inside the 300px row.
    expect(scrolls).toEqual([92]);
    view.rerender(<Tabs selected={4} />);
    // The last tab cannot scroll past the end of the row.
    expect(scrolls).toEqual([92, 300]);
  });
});

describe('ErrorBoundary recovery', () => {
  function Explodes(): never {
    throw new Error('boom');
  }

  it('forgets a crash when the same boundary starts hosting a different view', () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const view = render(<ErrorBoundary label="quota"><Explodes /></ErrorBoundary>);
    expect(screen.getByRole('heading', { name: 'Quota & cost needs a reload' })).toBeTruthy();
    view.rerender(<ErrorBoundary label="settings"><p>settings view</p></ErrorBoundary>);
    expect(screen.getByText('settings view')).toBeTruthy();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('floats an overlay crash above the shell and offers a way out', () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    let open = true;
    const onDismiss = vi.fn(() => { open = false; });
    function Studio() {
      if (open) throw new Error('studio');
      return null;
    }
    render(<ErrorBoundary label="Droplet Studio" overlay onDismiss={onDismiss}><Studio /></ErrorBoundary>);
    const overlay = screen.getByRole('alertdialog', { name: 'Droplet Studio needs a reload' });
    expect(overlay.className).toContain('fixed inset-0');
    expect(overlay.getAttribute('aria-modal')).toBe('true');
    expect(document.activeElement).toBe(screen.getByRole('button', { name: /Reload panel/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onDismiss).toHaveBeenCalledOnce();
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });
});

describe('ToastStack', () => {
  const dismissNotice = vi.fn();
  const set = (activeView: string, tone: 'success' | 'error' = 'success') => {
    workspace.current = { state: { activeView, studioOpen: false, notices: [{ id: 7, tone, message: 'Saved' }] }, dismissNotice };
  };

  beforeEach(() => {
    dismissNotice.mockClear();
    vi.useFakeTimers();
  });
  afterEach(() => vi.useRealTimers());

  it('waits while the viewer is using a notice, then resumes', () => {
    set('quota');
    render(<ToastStack />);
    const dismiss = screen.getByRole('button', { name: 'Dismiss notification' });
    fireEvent.focus(dismiss);
    act(() => void vi.advanceTimersByTime(20_000));
    expect(dismissNotice).not.toHaveBeenCalled();
    fireEvent.blur(dismiss);
    act(() => void vi.advanceTimersByTime(5_300));
    expect(dismissNotice).toHaveBeenCalledWith(7);
  });

  it('keeps errors until dismissed', () => {
    set('quota', 'error');
    render(<ToastStack />);
    act(() => void vi.advanceTimersByTime(60_000));
    expect(dismissNotice).not.toHaveBeenCalled();
  });

  it('drops from the top in a chat so the composer stays clear, and rises from the bottom elsewhere', () => {
    set('home');
    const view = render(<ToastStack />);
    expect(screen.getByRole('region', { name: 'Notifications' }).dataset.placement).toBe('top');
    set('quota');
    view.rerender(<ToastStack />);
    expect(screen.getByRole('region', { name: 'Notifications' }).dataset.placement).toBe('bottom');
  });
});

describe('UnlockCard', () => {
  it('copies the opensui link command through the non-secure-context clipboard fallback', async () => {
    workspace.current = { state: { refreshing: false }, unlockDaemon: vi.fn(), refreshWorkspace: vi.fn() };
    let copied = '';
    const original = Object.getOwnPropertyDescriptor(document, 'execCommand');
    Object.defineProperty(document, 'execCommand', {
      configurable: true,
      value: vi.fn(() => {
        copied = document.activeElement instanceof HTMLTextAreaElement ? document.activeElement.value : '';
        return true;
      }),
    });
    try {
      render(<UnlockCard />);
      fireEvent.click(screen.getByRole('button', { name: 'Copy opensui link command' }));
      expect(await screen.findByText('Copied')).toBeTruthy();
      expect(copied).toBe('opensui link');
    } finally {
      if (original) Object.defineProperty(document, 'execCommand', original);
      else delete (document as unknown as { execCommand?: unknown }).execCommand;
    }
  });

  it('explains an empty submit and a rejected token next to the field, and never keeps the token', async () => {
    const unlockDaemon = vi.fn().mockResolvedValue(false);
    workspace.current = { state: { refreshing: false }, unlockDaemon, refreshWorkspace: vi.fn() };
    render(<UnlockCard />);
    expect(screen.getByText('opensui link')).toBeTruthy();
    expect(screen.queryByLabelText('Daemon access token')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Use an access token instead' }));
    const field = screen.getByLabelText('Daemon access token') as HTMLInputElement;
    expect(screen.getByText('/var/lib/opensui/daemon.token')).toBeTruthy();
    expect(screen.queryByText(/sign in automatically/)).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'Unlock' }));
    expect(screen.getByText('Paste your daemon token first.')).toBeTruthy();
    expect(field.getAttribute('aria-invalid')).toBe('true');
    expect(unlockDaemon).not.toHaveBeenCalled();

    fireEvent.change(field, { target: { value: 'wrong-token' } });
    await act(async () => void fireEvent.click(screen.getByRole('button', { name: 'Unlock' })));
    expect(unlockDaemon).toHaveBeenCalledWith('wrong-token', false);
    expect(field.value).toBe('');
    expect(screen.getByText(/didn’t unlock the daemon/)).toBeTruthy();
    expect(document.activeElement).toBe(field);
  });
});

describe('ThemeToggle', () => {
  it('returns to whichever light theme the viewer had before going dark', () => {
    const setTheme = vi.fn();
    workspace.current = { state: { theme: 'clean' }, setTheme };
    const view = render(<ThemeToggle />);
    fireEvent.click(screen.getByRole('button', { name: 'Switch to dark theme' }));
    expect(setTheme).toHaveBeenLastCalledWith('onsen');
    workspace.current = { state: { theme: 'onsen' }, setTheme };
    view.rerender(<ThemeToggle />);
    fireEvent.click(screen.getByRole('button', { name: 'Switch to light theme' }));
    expect(setTheme).toHaveBeenLastCalledWith('clean');
  });
});

describe('shared stylesheet contracts', () => {
  const read = async () => (await import('node:fs')).readFileSync('src/styles.css', 'utf8');

  it('never uses the background shorthand on fields, which would wipe the select chevron', async () => {
    const css = await read();
    const fieldRules = [...css.matchAll(/(^|\n)([^\n{}]*\.field[^\n{}]*)\{([^}]*)\}/g)];
    expect(fieldRules.length).toBeGreaterThan(5);
    for (const [, , selector, body] of fieldRules) expect(`${selector.trim()}: ${body}`).not.toMatch(/\bbackground:\s/);
    expect(css).toMatch(/select\.field:not\(\[multiple\]\) \{[^}]*appearance: none/);
  });

  it('styles every way a segment or tab can be selected', async () => {
    const css = await read();
    for (const base of ['.segmented > button', '.tab-bar button']) {
      expect(css).toContain(`${base}:is([aria-pressed="true"], [aria-current="page"], [aria-selected="true"], [aria-checked="true"])`);
    }
  });

  it('keeps section labels in sentence case', async () => {
    const css = await read();
    expect(css).toMatch(/\n  \.eyebrow \{[^}]*\}/);
    expect(css.match(/\n  \.eyebrow \{[^}]*\}/)![0]).not.toContain('uppercase');
  });
});
