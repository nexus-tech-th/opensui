import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invokeTauri, isTauriRuntime, listenTauri } from '../../lib/tauri';
import { DesktopUpdatesCard } from './DesktopUpdatesCard';

vi.mock('../../lib/tauri', () => ({
  invokeTauri: vi.fn(), isTauriRuntime: vi.fn(), listenTauri: vi.fn(),
}));

let revision: number;
let emit: (payload: unknown) => void;
const invoke = vi.mocked(invokeTauri);
const snapshot = (phase: string, data = {}) => ({
  current: '1.0.0', version: '2.0.0', revision: revision++, phase, problem: null,
  windows: false, downloaded: 0, total: null, ...data,
});

function progress(phase: string, data = {}) {
  act(() => emit(snapshot(phase, data)));
}

async function click(label: string, action: string, next: string) {
  invoke.mockResolvedValueOnce(snapshot(next));
  await act(async () => { fireEvent.click(screen.getByRole('button', { name: label })); });
  const request = action === 'check' ? { action } : { action, version: '2.0.0' };
  expect(invoke).toHaveBeenLastCalledWith('desktop_update', { request });
}

beforeEach(() => {
  revision = 0;
  invoke.mockReset();
  vi.mocked(isTauriRuntime).mockReturnValue(true);
  vi.mocked(listenTauri).mockReset().mockImplementation(async (_event, listener) => {
    emit = listener;
    return () => undefined;
  });
});

describe('desktop updates', () => {
  it('never opens the bridge on the web or offers actions for unconfigured builds', async () => {
    vi.mocked(isTauriRuntime).mockReturnValue(false);
    const view = render(<DesktopUpdatesCard />);
    expect(view.container.childElementCount).toBe(0);
    expect(listenTauri).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
    vi.mocked(isTauriRuntime).mockReturnValue(true);
    invoke.mockResolvedValueOnce(snapshot('disabled'));
    view.rerender(<DesktopUpdatesCard />);
    await screen.findByText(/unavailable for this build/);
    expect(screen.queryByRole('button')).toBeNull();
    expect(invoke).toHaveBeenCalledTimes(1);
  });

  it('keeps check, download, install and restart under separate user control', async () => {
    invoke.mockResolvedValueOnce(snapshot('idle'));
    render(<DesktopUpdatesCard />);
    await screen.findByText('Check for updates');
    expect(invoke).toHaveBeenCalledExactlyOnceWith('desktop_update', { request: { action: 'status' } });
    await click('Check for updates', 'check', 'checking');
    expect(screen.queryByRole('button')).toBeNull();
    progress('available');
    expect(screen.getByText(/2.0.0 is available/)).toBeTruthy();
    await click('Not now', 'dismiss', 'idle');
    await click('Check for updates', 'check', 'checking');
    progress('available');
    await click('Download update', 'download', 'downloading');
    progress('downloading', { downloaded: 1048576, total: 2097152 });
    expect(screen.getByRole('progressbar').getAttribute('value')).toBe('1048576');
    expect(screen.getByText('1.0 / 2.0 MiB')).toBeTruthy();
    progress('verifying');
    expect(screen.queryByRole('button')).toBeNull();
    progress('ready');
    expect(invoke).toHaveBeenCalledTimes(5);
    await click('Install update', 'install', 'installing');
    progress('ready', { problem: 'active' });
    expect(screen.getByRole('alert').textContent).toContain('busy');
    await click('Install update', 'install', 'installing');
    progress('installed');
    expect(invoke).toHaveBeenCalledTimes(7);
    await click('Restart now', 'restart', 'restarting');
    expect(screen.getByText('Restarting OpenSUI…')).toBeTruthy();
  });

  it('recovers in-progress state on mount and rejects stale command responses', async () => {
    const stale = snapshot('downloading');
    invoke.mockImplementationOnce(async () => {
      emit(snapshot('ready', { windows: true }));
      return stale;
    });
    render(<DesktopUpdatesCard />);
    await screen.findByRole('button', { name: 'Install and restart' });
    expect(screen.getByText(/installer will close/)).toBeTruthy();
    await click('Discard download', 'dismiss', 'idle');
    expect(invoke).toHaveBeenCalledTimes(2);
  });

  it('keeps verification failures fail closed and hides raw IPC errors', async () => {
    invoke.mockResolvedValueOnce(snapshot('available', { problem: 'signature' }));
    render(<DesktopUpdatesCard />);
    await screen.findByText(/Nothing was installed/);
    expect(screen.queryByText('Install update')).toBeNull();
    invoke.mockRejectedValueOnce(new Error('sensitive failure'));
    fireEvent.click(screen.getByText('Not now'));
    const reload = await screen.findByText('Reload status');
    expect(screen.queryByText(/sensitive/)).toBeNull();
    invoke.mockResolvedValueOnce(snapshot('current'));
    fireEvent.click(reload);
    await waitFor(() => expect(screen.getByText(/up to date/)).toBeTruthy());
  });
});
