/** The product owner's design rules, pinned down so they cannot quietly regress. */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { MessageBubble } from '../components/layout/ChatStream';
import { CommandPalette } from '../components/CommandPalette';
import { MobileNav } from '../components/layout/MobileNav';
import { Sidebar, WORKING_NOW_STATUSES } from '../components/layout/Sidebar';
import { PrGuide, reconcileRisk } from '../components/review/PrGuide';
import { CssDroplet } from '../components/sui-droplet-3d/CssDroplet';
import { EYE_COLOR, EYE_STYLES, eyeExpression, eyeStyle } from '../components/sui-droplet-3d/eyes';
import { DropletFace } from '../components/sui-droplet-3d/expressions';
import { DropletStudio } from '../features/droplet-studio/DropletStudio';
import { NeedsYouInbox } from '../features/needs-you-inbox/NeedsYouInbox';
import { createDemoForgePrGuide, createDemoWorkspace, defaultDroplet } from '../lib/demo-data';
import { sortAttention } from '../lib/status';
import { AGENT_STATUSES, DROPLET_SHAPES, RESTING_EXPRESSIONS, type AttentionItem } from '../types/protocol';
import { agent, attention, installFakeDaemon, json, message, renderWithWorkspace, type FakeDaemon } from './fake-daemon';

vi.mock('@react-three/fiber', () => ({ useFrame: () => undefined, useThree: () => undefined, Canvas: () => null }));

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

async function renderLive(ui: React.ReactNode) {
  const harness = renderWithWorkspace(ui);
  await harness.ready('live');
  return harness;
}

describe('the face is two jet-black eyes and nothing else', () => {
  it('uses a near-pure black', () => {
    expect(EYE_COLOR).toBe('#090d14');
  });

  it.each(RESTING_EXPRESSIONS)('draws exactly two black eyes for “%s” in the flat droplet', (resting_expression) => {
    for (const status of AGENT_STATUSES) {
      const view = render(<CssDroplet config={{ ...defaultDroplet, resting_expression }} status={status} />);
      const eyes = Array.from(view.container.querySelectorAll('.css-droplet-eye'));
      expect(eyes, status).toHaveLength(2);
      for (const eye of eyes) {
        // Ovals are filled, arcs are stroked; either way the only colour is the eye black.
        const paint = [eye.getAttribute('fill'), eye.getAttribute('stroke')].filter((value) => value && value !== 'none');
        expect(paint, status).toEqual([EYE_COLOR]);
      }
      // No third stroked path could be a mouth or a brow.
      expect(view.container.querySelectorAll('path[stroke]:not(.css-droplet-eye), .css-droplet-line')).toHaveLength(0);
      view.unmount();
    }
  });

  it.each(DROPLET_SHAPES)('gives the 3D %s two black eye meshes, adding only a blush when shy', (shape) => {
    // React DOM is standing in for the 3D reconciler, so it rightly complains about the tag names.
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    for (const expression of RESTING_EXPRESSIONS) {
      const view = render(<DropletFace shape={shape} expression={expression} status="IDLE" accentColor="#1d8fe8" gaze={{ gaze: { x: 0, y: 0 } }} />);
      const eyeMaterials = view.container.querySelectorAll('meshphysicalmaterial');
      expect(eyeMaterials, expression).toHaveLength(2);
      eyeMaterials.forEach((material) => expect(material.getAttribute('color')).toBe(EYE_COLOR));
      expect(view.container.querySelectorAll('mesh'), expression).toHaveLength(expression === 'shy' ? 4 : 2);
      view.unmount();
    }
  });

  it('tells state through eye shape: sleeping arcs, happy arcs, level cool eyes, close shy eyes', () => {
    expect(eyeStyle('cheerful', 'PAUSED').kind).toBe('sleep');
    expect(EYE_STYLES.calm_zen.kind).toBe('sleep');
    expect(eyeStyle('cheerful', 'IDLE', true).kind).toBe('happy');
    expect(EYE_STYLES.excited.kind).toBe('happy');
    expect(EYE_STYLES.cool.width).toBeGreaterThan(EYE_STYLES.cool.height * 2);
    expect(EYE_STYLES.cheerful.height).toBeGreaterThan(EYE_STYLES.cheerful.width);
    expect(EYE_STYLES.shy.spacing).toBeLessThan(EYE_STYLES.cheerful.spacing);
    expect(EYE_STYLES.shy.width).toBeLessThan(EYE_STYLES.cheerful.width);
    expect(EYE_STYLES.curious.right.scale).toBeGreaterThan(EYE_STYLES.curious.left.scale);
    expect(Object.entries(EYE_STYLES).filter(([, style]) => style.cheeks).map(([name]) => name)).toEqual(['shy']);
  });

  it('opens a working droplet’s eyes, even a zen one', () => {
    for (const status of ['CODING', 'VERIFYING', 'PLANNING'] as const) {
      expect(eyeExpression('calm_zen', status)).toBe('attentive');
    }
    expect(eyeExpression('calm_zen', 'IDLE')).toBe('calm_zen');
  });

  it('dresses new and demo droplets in nothing at all', () => {
    const configs = [defaultDroplet, ...createDemoWorkspace().agents.map((item) => item.droplet_config)];
    for (const config of configs) {
      expect(config).toMatchObject({ headgear: 'none', eyewear: 'none' });
    }
  });
});

describe('sidebar', () => {
  it('defines the exact covenant Working Now statuses', () => {
    expect(WORKING_NOW_STATUSES).toEqual([
      'CODING',
      'PLANNING',
      'VERIFYING',
      'SELF_HEALING',
      'WAITING_FOR_CHILDREN',
      'ROUTINE_CHECKING',
      'COMPACTING',
      'FAILOVER_SWITCHING',
      'RATE_LIMIT_WAITING',
      'WAITING_TEAMMATE',
    ]);
  });

  it('uses Working Now, Pinned, and folders as one deduplicated hierarchy', async () => {
    daemon.data.agents = [agent(), agent({ id: 'second', name: 'Mei', status: 'CODING' }), agent({ id: 'third', name: 'Tan' })];
    const harness = await renderLive(<Sidebar />);
    const rows = () => Array.from(document.querySelectorAll<HTMLElement>('[data-agent-row]'), (row) => row.dataset.agentRow).sort();
    expect(screen.getByText('Working Now')).toBeTruthy();
    expect(screen.getByText('Pinned')).toBeTruthy();
    expect(rows()).toEqual(['live_agent', 'second', 'third']);
    expect(screen.getAllByRole('img', { name: 'Mei droplet' })).toHaveLength(1);

    await act(async () => harness.value().togglePin('second'));
    expect(rows()).toEqual(['live_agent', 'second', 'third']);
    expect(screen.getAllByRole('img', { name: 'Mei droplet' })).toHaveLength(1);
    expect(screen.getByText(/Pinned working droplets are marked above/)).toBeTruthy();
  });
});


  it('says sign-in is needed when the workspace is locked', async () => {
    daemon.on('GET /api/agents', () => json({ error: 'unauthorized' }, 401));
    const harness = renderWithWorkspace(<Sidebar />);
    await harness.ready('locked');
    expect(screen.getByText('Locked')).toBeTruthy();
    expect(screen.getByText('sign-in needed')).toBeTruthy();
    expect(screen.queryByText('token needed')).toBeNull();
  });

describe('phone tab bar', () => {
  it('offers five always-visible tabs, stages access and overflow in More, and opens Search & Commands', async () => {
    daemon.data.attention = [attention({ id: 'a' }), attention({ id: 'b' })];
    const harness = await renderLive(<><MobileNav /><CommandPalette /></>);
    const bar = screen.getByRole('navigation', { name: 'Mobile navigation' });
    expect(within(bar).getAllByRole('button').map((button) => button.getAttribute('aria-label'))).toEqual([
      'Chats',
      'Needs You (2 waiting)',
      'Projects',
      'Missions',
      'More',
    ]);

    fireEvent.click(within(bar).getByRole('button', { name: 'More' }));
    const menu = screen.getByRole('menu', { name: 'More navigation' });
    expect(within(menu).getAllByRole('menuitem').map((item) => item.textContent)).toEqual(['Apps', 'Quota', 'Connect', 'Settings', 'Open on another device', 'Search or command⌘/Ctrl+K']);
    fireEvent.click(within(menu).getByRole('menuitem', { name: 'Apps' }));
    expect(harness.value().state.activeView).toBe('apps');
    expect(within(bar).getByRole('button', { name: 'More' }).getAttribute('aria-current')).toBe('page');

    fireEvent.click(within(bar).getByRole('button', { name: 'More' }));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Quota' }));
    expect(harness.value().state.activeView).toBe('quota');
    expect(within(bar).getByRole('button', { name: 'More' }).getAttribute('aria-current')).toBe('page');

    fireEvent.click(within(bar).getByRole('button', { name: 'More' }));
    fireEvent.click(screen.getByRole('menuitem', { name: /Search or command/ }));
    expect(await screen.findByRole('dialog', { name: 'Command palette' })).toBeTruthy();
  });
});

describe('Needs You priority and command safety', () => {
  const item = (id: string, kind: AttentionItem['kind']) => attention({ id, kind });

  it('puts held commands and diffs first and keeps the daemon order for ties', () => {
    const sorted = sortAttention([
      item('question', 'ARCHITECTURE_QUESTION'),
      item('blocker', 'BUILD_BLOCKER'),
      item('diff-1', 'DIFF_APPROVAL'),
      item('mystery', 'SOMETHING_NEW' as never),
      item('command', 'COMMAND_APPROVAL'),
      item('diff-2', 'DIFF_APPROVAL'),
      item('secret', 'SECRET_REQUEST'),
    ]);
    expect(sorted.map((entry) => entry.id)).toEqual(['command', 'diff-1', 'diff-2', 'secret', 'mystery', 'blocker', 'question']);
  });

  it('shows a held command verbatim: backticks there are shell syntax, not formatting', async () => {
    const summary = 'git push --force origin `git rev-parse HEAD`:main\n**not bold** <img src=x>';
    daemon.data.attention = [attention({ id: 'cmd', kind: 'COMMAND_APPROVAL', summary, options: ['Approve', 'Deny'] })];
    await renderLive(<NeedsYouInbox />);
    const terminal = document.querySelector('pre.terminal-body');
    expect(terminal?.textContent).toBe(summary);
    expect(terminal?.children).toHaveLength(0);
  });
});

describe('no raw backticks in prose', () => {
  it('renders chat code as chips, keeps line breaks, and tints mentions', () => {
    const { container } = render(
      <MessageBubble message={message({ content: 'Ran `cargo test` for @Rin.\nSecond line.' })} agents={[agent()]} />,
    );
    expect(container.textContent).not.toContain('`');
    expect(container.querySelector('code.md-inline-code')?.textContent).toBe('cargo test');
    expect(container.querySelector('.md-body[data-variant="chat"] p')?.textContent).toContain('.\nSecond line.');
    expect(container.querySelector('.mention')?.textContent).toBe('@Rin');
    // Without somewhere to go, a file reference is text, not a button that does nothing.
    expect(container.querySelector('button')).toBeNull();
  });

  it('renders review guide explanations as Markdown', () => {
    const guide = createDemoForgePrGuide('pr_login_parity');
    guide.walkthrough_steps[0].explanation = 'Inspect the change in `feature/auth/LoginScreen.kt` and `AuthState`.';
    const { container } = render(<PrGuide guide={guide} />);
    expect(container.textContent).not.toContain('`');
    expect(Array.from(container.querySelectorAll('code'), (node) => node.textContent)).toContain('AuthState');
  });

  it('never shows two risk ratings that disagree without saying so, and takes the cautious one', () => {
    expect(reconcileRisk('low', 'low')).toEqual({ risk: 'low', note: null });
    expect(reconcileRisk('low', 'medium').risk).toBe('medium');
    expect(reconcileRisk('high', 'low').risk).toBe('high');
    expect(reconcileRisk('low', 'medium').note).toContain('Review it as medium risk');
    render(<PrGuide guide={{ ...createDemoForgePrGuide('pr_login_parity'), risk_level: 'low' }} prRisk="medium" />);
    expect(screen.getByText('Medium risk')).toBeTruthy();
    expect(screen.queryByText(/^low risk$/i)).toBeNull();
  });
});

describe('droplet studio footer', () => {
  it('keeps Cancel and the primary action outside everything that scrolls', async () => {
    const harness = await renderLive(<DropletStudio />);
    await act(async () => harness.value().openStudio(null));
    const footer = screen.getByRole('button', { name: 'Cancel' }).closest('footer')!;
    expect(within(footer).getByRole('button', { name: 'Summon droplet' })).toBeTruthy();
    for (let node = footer.parentElement; node && node.getAttribute('role') !== 'dialog'; node = node.parentElement) {
      expect(node.className).not.toMatch(/overflow-(y-)?(auto|scroll)/);
    }
    expect(screen.getByRole('dialog').className).toContain('md:max-h-[86vh]');
    fireEvent.click(screen.getByRole('tab', { name: 'Look' }));
    expect(screen.getByRole('heading', { name: /Friendly face and props/ })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(harness.value().state.studioOpen).toBe(false));
  });
});
