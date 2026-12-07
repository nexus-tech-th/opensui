import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App, { isDeskPetMode } from '../../App';
import { invokeTauri, isTauriRuntime } from '../../lib/tauri';
import { agent, attention, FakeSocket, installFakeDaemon, json, text, type FakeDaemon } from '../../test/fake-daemon';
import { deriveDeskPet } from './mood';

vi.mock('../../lib/tauri', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../lib/tauri')>();
  return {
    ...actual,
    invokeTauri: vi.fn(),
    isTauriRuntime: vi.fn(() => false),
    startWindowDrag: vi.fn(),
  };
});

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
  daemon.establishSession();
  vi.mocked(isTauriRuntime).mockReturnValue(false);
  vi.mocked(invokeTauri).mockReset();
  vi.mocked(invokeTauri).mockResolvedValue(undefined);
  window.history.replaceState(null, '', '/?mode=desk-pet');
  return () => window.history.replaceState(null, '', '/');
});

const pet = () => screen.getByTestId('desk-pet');

describe('?mode=desk-pet', () => {
  it('detects the mode from the query string only', () => {
    expect(isDeskPetMode('?mode=desk-pet')).toBe(true);
    expect(isDeskPetMode('?mode=full')).toBe(false);
    expect(isDeskPetMode('')).toBe(false);
  });

  it('renders only the floating droplet: no rail, sidebar, header, or cards', async () => {
    const view = render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('needs_you'));
    expect(screen.queryByRole('navigation')).toBeNull();
    expect(screen.queryByRole('complementary')).toBeNull();
    expect(view.container.querySelector('header, aside, article, .glass-panel, .soft-card, .app-shell')).toBeNull();
    expect(screen.getAllByRole('button')).toHaveLength(1);
    expect(document.documentElement.classList.contains('desk-pet-mode')).toBe(true);
    view.unmount();
    expect(document.documentElement.classList.contains('desk-pet-mode')).toBe(false);
  });

  it('opens the main window from a keyboard-accessible button by click, Enter, or Space', async () => {
    vi.mocked(isTauriRuntime).mockReturnValue(true);
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('needs_you'));

    fireEvent.focus(screen.getByRole('button', { name: /Sui Droplet desk pet:/ }));
    const open = await screen.findByRole('button', { name: 'Open main window' });
    fireEvent.click(open);
    expect(vi.mocked(invokeTauri)).toHaveBeenCalledTimes(1);
    expect(vi.mocked(invokeTauri)).toHaveBeenLastCalledWith('open_main_window', { hash: '#/needs-you' });

    fireEvent.keyDown(open, { key: 'Enter' });
    expect(vi.mocked(invokeTauri)).toHaveBeenCalledTimes(2);
    fireEvent.keyUp(open, { key: ' ' });
    expect(vi.mocked(invokeTauri)).toHaveBeenCalledTimes(3);
    expect(vi.mocked(invokeTauri)).toHaveBeenLastCalledWith('open_main_window', { hash: '#/needs-you' });
  });

  it('shows a counter pill, follows live events, and celebrates a cleared inbox', async () => {
    daemon.data.attention = [attention({ id: 'a1' }), attention({ id: 'a2' })];
    render(<App />);
    await waitFor(() => expect(screen.getByTestId('desk-pet-count').textContent).toBe('2'));
    expect(screen.getByTestId('desk-pet-count').getAttribute('title')).toBe('2 need you');
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
    await act(async () => FakeSocket.latest().emit({ type: 'attention_resolved', attention_id: 'a1' }));
    expect(screen.getByTestId('desk-pet-count').textContent).toBe('1');
    await act(async () => FakeSocket.latest().emit({ type: 'attention_resolved', attention_id: 'a2' }));
    expect(pet().dataset.mood).toBe('celebrating');
    expect(screen.queryByTestId('desk-pet-count')).toBeNull();
  });

  it('pauses active droplets from the revealed quick controls', async () => {
    daemon.data.attention = [];
    daemon.data.agents = [agent({ status: 'CODING' })];
    daemon.on('POST /api/agents/pause-all', () => {
      daemon.data.agents = daemon.data.agents.map((entry) => ({ ...entry, status: 'PAUSED' }));
      return json({ paused_count: 1 });
    });
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('working'));

    fireEvent.focus(screen.getByRole('button', { name: /Sui Droplet desk pet:/ }));
    const pause = await screen.findByRole('button', { name: 'Pause all agents' });
    fireEvent.click(pause);

    await waitFor(() => expect(daemon.callsTo('POST', '/api/agents/pause-all')).toHaveLength(1));
    await waitFor(() => expect(pet().dataset.mood).toBe('paused'));
  });

  it('works and naps according to real agent statuses', async () => {
    daemon.data.attention = [];
    daemon.data.agents = [agent({ status: 'VERIFYING' })];
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('working'));
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
    await act(async () => FakeSocket.latest().emit({ type: 'agent_status_changed', agent_id: 'live_agent', status: 'PAUSED', active_children: 0 }));
    expect(pet().dataset.mood).toBe('paused');
  });

  it('bootstraps auth, then fetches only agents and the inbox — not the whole workspace', async () => {
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('needs_you'));
    expect(new Set(daemon.calls.map((call) => call.path))).toEqual(new Set(['/api/auth/session', '/api/agents', '/api/attention']));
    const paths = daemon.calls.map((call) => call.path);
    expect(paths.indexOf('/api/auth/session')).toBeLessThan(paths.indexOf('/api/agents'));
    expect(paths.indexOf('/api/auth/session')).toBeLessThan(paths.indexOf('/api/attention'));
  });

  it('sleeps when the daemon is offline and never invents demo droplets', async () => {
    daemon.setOffline(true);
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('offline'));
    expect(document.body.textContent).not.toMatch(/Kori|Mizu|Sora/);
    expect(screen.queryByTestId('desk-pet-count')).toBeNull();
  });

  it('shows locked when the daemon rejects the token', async () => {
    daemon.on('GET /api/agents', () => text('unauthorized', 401));
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('locked'));
  });

  it('reconnects its cookie-authenticated socket without exposing the token in the URL', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'pet-token' };
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      render(<App />);
      await waitFor(() => expect(FakeSocket.instances.length).toBe(1));
      expect(FakeSocket.latest().url).toBe('ws://127.0.0.1:4310/ws');
      expect(FakeSocket.latest().url).not.toContain('pet-token');
      await act(async () => {
        FakeSocket.latest().drop();
        await vi.advanceTimersByTimeAsync(1_100);
      });
      await waitFor(() => expect(FakeSocket.instances.length).toBe(2));
    } finally {
      vi.useRealTimers();
    }
  });

  it('keeps focused desk-pet controls visible even after pointer leaves', async () => {
    render(<App />);
    const pet = await screen.findByTestId('desk-pet');
    fireEvent.pointerEnter(pet);
    const openBtn = screen.getByRole('button', { name: /Open main window/ });
    fireEvent.focus(openBtn);
    fireEvent.pointerLeave(pet);
    const controlsContainer = openBtn.parentElement as HTMLElement;
    expect(controlsContainer.style.visibility).toBe('visible');
    expect(controlsContainer.style.opacity).toBe('1');
  });
});

describe('desk pet mood priority', () => {
  const base = { connection: 'live' as const, agents: [agent({ status: 'CODING' })], attention: [], celebrating: false };

  it('puts "needs you" above everything else while live', () => {
    const result = deriveDeskPet({ ...base, attention: [attention()], celebrating: true });
    expect(result).toMatchObject({ mood: 'needs_you', status: 'NEEDS_YOU', attentionCount: 1 });
  });

  it('orders celebrating, working, paused, and idle', () => {
    expect(deriveDeskPet({ ...base, celebrating: true }).mood).toBe('celebrating');
    expect(deriveDeskPet(base)).toMatchObject({ mood: 'working', status: 'CODING' });
    expect(deriveDeskPet({ ...base, agents: [agent({ status: 'PAUSED' })] })).toMatchObject({ mood: 'paused', status: 'PAUSED' });
    expect(deriveDeskPet({ ...base, agents: [agent()] }).mood).toBe('idle');
    expect(deriveDeskPet({ ...base, agents: [] }).caption).toBe('No droplets yet');
  });

  it('does not say all is quiet when the inbox is unreadable', () => {
    expect(deriveDeskPet({ ...base, agents: [agent()], attentionUnknown: true }).caption).toBe('Inbox unavailable');
  });
});
