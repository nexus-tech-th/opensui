import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { useRef } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useDialogFocus } from '../hooks/useDialogFocus';
import { CommandPalette } from './CommandPalette';
import { LeftRail } from './layout/LeftRail';
import { AddProjectDialog } from '../features/projects/AddProjectDialog';
import { agent, installFakeDaemon, json, renderWithWorkspace, text, thread, type FakeDaemon } from '../test/fake-daemon';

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
    fireEvent.click(screen.getByRole('button', { name: 'Search or command' }));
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
    expect(await screen.findByText('LINE OA channel settings')).toBeTruthy();
    fireEvent.keyDown(window, { key: 'Enter' });
    await waitFor(() => expect(harness.value().state.activeView).toBe('settings'));
  });

  it('offers Add existing project and opens the shared dialog', async () => {
    const harness = renderWithWorkspace(<><CommandPalette /><AddProjectDialog /></>);
    await harness.ready('live');
    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'add existing' } });
    expect(await screen.findByText('Add existing project…')).toBeTruthy();
    fireEvent.keyDown(window, { key: 'Enter' });
    await waitFor(() => expect(harness.value().state.addProjectOpen).toBe(true));
    expect(await screen.findByRole('dialog', { name: 'Add a project' })).toBeTruthy();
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

  it('groups the empty state and remembers recent choices without duplicating them', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    expect(screen.getByText('Go to')).toBeTruthy();
    expect(screen.getByText('Droplets')).toBeTruthy();
    expect(screen.getByText('Quick actions')).toBeTruthy();

    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'rin' } });
    fireEvent.keyDown(window, { key: 'Enter' });
    expect(harness.value().state.selectedAgentId).toBe('live_agent');

    await openPalette();
    expect(screen.getByText('Recent')).toBeTruthy();
    const recentHeading = document.getElementById('palette-group-recent');
    expect(recentHeading).toBeTruthy();
    const recentGroup = recentHeading?.parentElement;
    expect(recentGroup).toBeTruthy();
    expect(within(recentGroup as HTMLElement).getByText('Rin')).toBeTruthy();
    expect(screen.getAllByText('Rin')).toHaveLength(1);
  });

  it('shows a warm empty state when nothing matches', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'zzzzzz' } });
    expect(await screen.findByText('No matches found')).toBeTruthy();
    expect(screen.getByText('Try a droplet, thread, view, or action.')).toBeTruthy();
  });

  it('marks live-only actions disabled in demo mode instead of pretending they can run', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('demo');
    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'probe quota' } });

    const title = await screen.findByText('Probe quota now');
    const row = title.closest('button');
    expect(row?.disabled).toBe(true);
    expect(row?.getAttribute('aria-selected')).toBe('false');
    expect(within(row as HTMLElement).getByText('Live only')).toBeTruthy();
  });

  it('surfaces backend search failure without hiding local results', async () => {
    daemon.on('GET /api/threads/search', () => text('search unavailable', 500));
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'rin' } });

    expect(await screen.findByText('Backend thread search is unavailable. Local results still work.')).toBeTruthy();
    expect(screen.getByText('Rin')).toBeTruthy();
  });

  it('keeps very long droplet names fully visible with wrapping instead of truncation', async () => {
    const longName = 'Rin the extraordinarily thorough verification droplet น้องหยดน้ำผู้ตรวจสอบทุกรายละเอียดก่อนส่งมอบ';
    daemon.data.agents = [agent({ id: 'long_agent', name: longName })];
    daemon.data.threads = [thread({ id: 'long_thread', agent_id: 'long_agent' })];
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'extraordinarily thorough' } });

    const title = await screen.findByText(longName);
    expect(title.className).toContain('break-words');
    expect(title.className).not.toContain('truncate');
  });

  it('exposes the virtual selection through aria-activedescendant while rows stay out of Tab order', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    const input = screen.getByLabelText('Search commands');
    expect(input.getAttribute('aria-activedescendant')).toBe('palette-option-0');

    fireEvent.keyDown(window, { key: 'ArrowDown' });
    await waitFor(() => expect(input.getAttribute('aria-activedescendant')).toBe('palette-option-1'));
    const option = document.getElementById('palette-option-1');
    expect(option?.getAttribute('tabindex')).toBe('-1');
    expect(option?.getAttribute('aria-selected')).toBe('true');
  });

  it('closes from its explicit close button', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    fireEvent.click(screen.getByRole('button', { name: 'Close command palette' }));
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
  });

  it('keeps Tab inside the palette when it opens over a modal dialog', async () => {
    function LowerDialog() {
      const ref = useRef<HTMLDivElement>(null);
      useDialogFocus(true, () => undefined, ref);
      return <div ref={ref} role="dialog" aria-label="Lower dialog"><button type="button">Inside lower dialog</button></div>;
    }
    const harness = renderWithWorkspace(<><LowerDialog /><CommandPalette /></>);
    await harness.ready('live');
    const palette = await openPalette();
    const search = screen.getByLabelText('Search commands');
    search.focus();

    fireEvent.keyDown(search, { key: 'Tab' });
    expect(palette.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).not.toBe(screen.getByRole('button', { name: 'Inside lower dialog' }));
  });

  it('closes only the palette on Escape when it opens over a modal dialog', async () => {
    const onLowerClose = vi.fn();
    function LowerDialog() {
      const ref = useRef<HTMLDivElement>(null);
      useDialogFocus(true, onLowerClose, ref);
      return <div ref={ref} role="dialog" aria-label="Lower dialog"><button type="button">Inside lower dialog</button></div>;
    }
    const harness = renderWithWorkspace(<><LowerDialog /><CommandPalette /></>);
    await harness.ready('live');
    await openPalette();
    fireEvent.keyDown(screen.getByLabelText('Search commands'), { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
    expect(onLowerClose).not.toHaveBeenCalled();
    expect(screen.getByRole('dialog', { name: 'Lower dialog' })).toBeTruthy();
  });

  it('consumes Escape before lower dialogs or window handlers see it', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    const lowerWindowEscape = vi.fn();
    window.addEventListener('keydown', lowerWindowEscape);
    try {
      await openPalette();
      lowerWindowEscape.mockClear();
      fireEvent.keyDown(screen.getByLabelText('Search commands'), { key: 'Escape' });
      expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
      expect(lowerWindowEscape).not.toHaveBeenCalled();
    } finally {
      window.removeEventListener('keydown', lowerWindowEscape);
    }
  });

  it('keeps sparse abbreviation noise out of long keyword haystacks', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    await openPalette();
    fireEvent.change(screen.getByLabelText('Search commands'), { target: { value: 'rin' } });
    expect(await screen.findByText('Rin')).toBeTruthy();
    expect(screen.queryByText('Lock / sign out')).toBeNull();
    expect(screen.queryByText('Regenerate living wiki')).toBeNull();
  });


});
