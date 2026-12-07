/** The pet must say why it naps, and take you where its droplet is pointing. */
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from '../../App';
import { isInternalHashRoute } from '../../lib/router';
import { invokeTauri, isTauriRuntime } from '../../lib/tauri';
import { agent, installFakeDaemon, text, type FakeDaemon } from '../../test/fake-daemon';
import { deskPetDestination, pauseHint } from './destination';

vi.mock('../../lib/tauri', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../lib/tauri')>();
  return { ...actual, invokeTauri: vi.fn(), isTauriRuntime: vi.fn(() => false), startWindowDrag: vi.fn() };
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
const petButton = () => screen.getByRole('button', { name: /Sui Droplet desk pet:/ });

describe('desk pet click-through', () => {
  it('names the peek link so that it contains the word on it', () => {
    for (const mood of ['needs_you', 'working', 'offline', 'idle'] as const) {
      const { action, label } = deskPetDestination({ mood, focus: agent({ name: 'Mizu' }) });
      expect(label.toLowerCase(), mood).toContain(action.toLowerCase());
    }
  });

  it('sends waiting requests to Needs You and working droplets to their own chat', () => {
    expect(deskPetDestination({ mood: 'needs_you', focus: agent() })).toMatchObject({ hash: '#/needs-you', label: 'Review in Needs You' });
    expect(deskPetDestination({ mood: 'working', focus: agent({ id: 'a b', name: 'Mizu' }) })).toEqual({
      hash: '#/chat/a%20b',
      action: 'Chat',
      label: 'Open chat with Mizu',
    });
    // While it cannot see the workspace it does not guess where to go.
    expect(deskPetDestination({ mood: 'offline', focus: agent() }).hash).toBe('');
    expect(deskPetDestination({ mood: 'idle', focus: null }).label).toBe('Open OpenSUI');
  });

  it('accepts only internal hash routes for main-window delivery', () => {
    expect(isInternalHashRoute('#/needs-you')).toBe(true);
    expect(isInternalHashRoute('#/chat/agent%20one')).toBe(true);
    expect(isInternalHashRoute('https://example.test')).toBe(false);
    expect(isInternalHashRoute('#/chat/has space')).toBe(false);
    expect(isInternalHashRoute(42)).toBe(false);
  });

  it('offers the destination from the status peek and closes it with Escape', async () => {
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('needs_you'));
    expect(screen.queryByRole('button', { name: 'Review in Needs You' })).toBeNull();

    fireEvent.click(petButton());
    expect(screen.getByRole('button', { name: 'Review in Needs You' }).textContent).toBe('Review');

    fireEvent.keyDown(screen.getByRole('button', { name: 'Review in Needs You' }), { key: 'Escape' });
    expect(screen.queryByRole('button', { name: 'Review in Needs You' })).toBeNull();
    expect(document.activeElement).toBe(petButton());
  });

  it('raises the desktop window from the peek', async () => {
    vi.mocked(isTauriRuntime).mockReturnValue(true);
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('needs_you'));
    expect(pet().dataset.host).toBe('desktop');
    fireEvent.click(petButton());
    fireEvent.click(screen.getByRole('button', { name: 'Review in Needs You' }));
    expect(vi.mocked(invokeTauri)).toHaveBeenCalledWith('open_main_window', { hash: '#/needs-you' });
  });

  it('sends the focused droplet chat destination to the desktop window', async () => {
    vi.mocked(isTauriRuntime).mockReturnValue(true);
    daemon.data.attention = [];
    daemon.data.agents = [agent({ status: 'CODING' })];
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('working'));
    fireEvent.click(petButton());
    fireEvent.click(screen.getByRole('button', { name: 'Open chat with Rin' }));
    expect(vi.mocked(invokeTauri)).toHaveBeenCalledWith('open_main_window', { hash: '#/chat/live_agent' });
  });

  it('keeps the peek up while its link has focus, then lets it fade', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      render(<App />);
      await waitFor(() => expect(pet().dataset.mood).toBe('needs_you'));
      fireEvent.click(petButton());
      const link = screen.getByRole('button', { name: 'Review in Needs You' });
      fireEvent.focus(link);
      await vi.advanceTimersByTimeAsync(5_000);
      expect(screen.queryByRole('button', { name: 'Review in Needs You' })).not.toBeNull();
      fireEvent.blur(link);
      await vi.advanceTimersByTimeAsync(5_000);
      await waitFor(() => expect(screen.queryByRole('button', { name: 'Review in Needs You' })).toBeNull());
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('desk pet away states', () => {
  it('says Offline, so a nap is not mistaken for paused agents', async () => {
    daemon.setOffline(true);
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('offline'));
    expect(screen.getByTestId('desk-pet-chip').textContent).toBe('Offline');
    expect(pet().dataset.host).toBe('browser');
    // The peek replaces the chip, so the two never stack.
    fireEvent.click(petButton());
    expect(screen.queryByTestId('desk-pet-chip')).toBeNull();
  });

  it('says Locked when the daemon rejects the token', async () => {
    daemon.on('GET /api/agents', () => text('unauthorized', 401));
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('locked'));
    expect(screen.getByTestId('desk-pet-chip').textContent).toBe('Locked');
  });

  it('shows no state chip while it can see the workspace', async () => {
    render(<App />);
    await waitFor(() => expect(pet().dataset.mood).toBe('needs_you'));
    expect(screen.queryByTestId('desk-pet-chip')).toBeNull();
  });

  it('explains why pausing is unavailable', () => {
    expect(pauseHint({ mood: 'offline', focus: null })).toMatch(/offline/i);
    expect(pauseHint({ mood: 'paused', focus: agent() })).toMatch(/already paused/i);
    expect(pauseHint({ mood: 'working', focus: agent() })).toBe('Pause all agents');
  });
});
