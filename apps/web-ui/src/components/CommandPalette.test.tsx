import { fireEvent, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { CommandPalette } from './CommandPalette';
import { LeftRail } from './layout/LeftRail';
import { installFakeDaemon, json, renderWithWorkspace, thread, type FakeDaemon } from '../test/fake-daemon';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

async function openPalette() {
  fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
  return await screen.findByRole('dialog', { name: 'Command palette' });
}

describe('CommandPalette', () => {
  it('opens with Ctrl+K, fuzzy-finds a droplet, and Enter jumps to its chat', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'rin' } });
    expect(screen.getByText('Rin')).toBeTruthy();
    fireEvent.keyDown(window, { key: 'Enter' });
    expect(harness.value().state.selectedAgentId).toBe('live_agent');
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
  });

  it('opens from the desktop rail search button', async () => {
    const harness = renderWithWorkspace(<><LeftRail /><CommandPalette /></>);
    await harness.ready('live');
    fireEvent.click(screen.getByRole('button', { name: 'Search or command (⌘K)' }));
    expect(await screen.findByRole('dialog', { name: 'Command palette' })).toBeTruthy();
  });

  it('opens with Cmd+K, supports arrow navigation, and closes with Escape', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(await screen.findByRole('dialog', { name: 'Command palette' })).toBeTruthy();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'quota' } });
    fireEvent.keyDown(window, { key: 'ArrowDown' });
    fireEvent.keyDown(window, { key: 'ArrowUp' });
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
  });

  it('jumps to Team Projects and finds LINE OA settings', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'team projects' } });
    fireEvent.keyDown(window, { key: 'Enter' });
    await waitFor(() => expect(harness.value().state.activeView).toBe('projects'));

    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'line oa' } });
    expect(await screen.findByText('LINE OA Channel Settings')).toBeTruthy();
    fireEvent.keyDown(window, { key: 'Enter' });
    await waitFor(() => expect(harness.value().state.activeView).toBe('settings'));
  });

  it('executes instant actions such as Probe Quota Now', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'probe quota' } });
    fireEvent.keyDown(window, { key: 'Enter' });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/quota/probe')).toHaveLength(1));
  });

  it('executes ACP registry sync and living wiki regeneration actions', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');

    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'sync acp' } });
    fireEvent.keyDown(window, { key: 'Enter' });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/sync')).toHaveLength(1));

    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'regenerate wiki' } });
    fireEvent.keyDown(window, { key: 'Enter' });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/index/wiki/regenerate')).toHaveLength(1));
  });

  it('traps Tab inside the dialog and restores focus on Escape', async () => {
    renderWithWorkspace(<><button type="button">before palette</button><CommandPalette /></>);
    const before = screen.getByText('before palette');
    before.focus();
    expect(document.activeElement).toBe(before);

    const dialog = await openPalette();
    const search = screen.getByLabelText('Search commands');
    await waitFor(() => expect(document.activeElement).toBe(search));

    fireEvent.keyDown(window, { key: 'Tab' });
    expect(document.activeElement).not.toBe(search);
    expect(dialog.contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(window, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(search);
    fireEvent.keyDown(window, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).not.toBe(search);
    expect(dialog.contains(document.activeElement)).toBe(true);

    fireEvent.keyDown(window, { key: 'Escape' });
    await waitFor(() => expect(document.activeElement).toBe(before));
  });

  it('debounces live backend thread search and jumps to a backend-only hit', async () => {
    const remote = thread({ id: 'thread_remote', title: 'Remote incident room' });
    daemon.on('GET /api/threads/search', () => json({ results: [{ thread: remote, snippet: 'database failover evidence', matched_in: 'message' }] }));
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'remote incident' } });

    expect(daemon.callsTo('GET', '/api/threads/search')).toHaveLength(0);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/threads/search')).toHaveLength(1));
    expect(daemon.callsTo('GET', '/api/threads/search')[0].path).toContain('q=remote+incident');
    expect(await screen.findByText('Remote incident room')).toBeTruthy();
    expect(screen.getByText(/database failover evidence/)).toBeTruthy();
    fireEvent.click(screen.getByText('Remote incident room'));
    expect(harness.value().state.selectedThreadId).toBe('thread_remote');
    expect(harness.value().state.selectedAgentId).toBe(remote.agent_id);
    expect(harness.value().state.threads.some((item) => item.id === remote.id)).toBe(true);
  });


});
