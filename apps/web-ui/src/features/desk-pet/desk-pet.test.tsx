import { act, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App, { isDeskPetMode } from '../../App';
import { agent, attention, FakeSocket, installFakeDaemon, text, type FakeDaemon } from '../../test/fake-daemon';
import { deriveDeskPet } from './mood';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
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

  it('shows a counter pill, follows live events, and celebrates a cleared inbox', async () => {
    daemon.data.attention = [attention({ id: 'a1' }), attention({ id: 'a2' })];
    render(<App />);
    await waitFor(() => expect(screen.getByTestId('desk-pet-count').textContent).toBe('2'));
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
    await act(async () => FakeSocket.latest().emit({ type: 'attention_resolved', attention_id: 'a1' }));
    expect(screen.getByTestId('desk-pet-count').textContent).toBe('1');
    await act(async () => FakeSocket.latest().emit({ type: 'attention_resolved', attention_id: 'a2' }));
    expect(pet().dataset.mood).toBe('celebrating');
    expect(screen.queryByTestId('desk-pet-count')).toBeNull();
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
