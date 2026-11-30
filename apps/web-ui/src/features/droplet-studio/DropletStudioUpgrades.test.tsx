import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { agent, installFakeDaemon, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { DropletStudio } from './DropletStudio';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

async function openStudio(subject: string | null = 'live_agent') {
  const harness = renderWithWorkspace(<DropletStudio />);
  await harness.ready('live');
  await act(async () => harness.value().openStudio(subject));
  await screen.findByRole('dialog', { name: /3D Droplet Studio/ });
  return harness;
}

describe('Droplet Studio execution upgrades', () => {

  it('stages core, look, advanced, and policy inputs behind keyboard-accessible tabs', async () => {
    await openStudio(null);
    const tablist = screen.getByRole('tablist', { name: 'Droplet studio sections' });
    expect(screen.getByRole('tab', { name: /^Core setup/ }).getAttribute('aria-selected')).toBe('true');
    expect(document.getElementById('studio-panel-look')?.hasAttribute('inert')).toBe(true);
    expect(document.querySelector('.studio-stage')?.className).toContain('h-24');

    fireEvent.click(screen.getByRole('tab', { name: 'Look' }));
    expect(screen.getByRole('tab', { name: 'Look' }).getAttribute('aria-selected')).toBe('true');
    expect(document.getElementById('studio-panel-core')?.hasAttribute('inert')).toBe(true);
    expect(screen.getByRole('button', { name: 'Reset look' })).toBeTruthy();

    fireEvent.keyDown(tablist, { key: 'ArrowRight' });
    expect(screen.getByRole('tab', { name: 'Advanced' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(tablist, { key: 'End' });
    expect(screen.getByRole('tab', { name: /^Policy & instructions/ }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(tablist, { key: 'Home' });
    expect(screen.getByRole('tab', { name: /^Core setup/ }).getAttribute('aria-selected')).toBe('true');
  });
  it('edits reasoning effort, failover chain, workspace, standing instructions, and provider instance in the agent patch', async () => {
    const harness = await openStudio('live_agent');
    fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));
    fireEvent.change(screen.getByLabelText('Primary provider instance'), { target: { value: 'pi_claude' } });
    fireEvent.change(screen.getByLabelText('Reasoning effort'), { target: { value: 'xhigh' } });
    fireEvent.click(screen.getByRole('tab', { name: /^Core setup/ }));
    fireEvent.change(screen.getByLabelText(/Workspace path/), { target: { value: '/home/dev/code/service-api-next' } });
    fireEvent.click(screen.getByRole('tab', { name: /^Policy & instructions/ }));
    fireEvent.change(screen.getByLabelText('Standing instructions'), { target: { value: 'Verify twice before asking.' } });

    fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));
    fireEvent.click(screen.getByRole('button', { name: 'Add backup' }));
    const backupSection = screen.getByText('Backup failover models').closest('section') as HTMLElement;
    const rows = backupSection.querySelectorAll('.grid.gap-2.rounded-lg');
    const row = rows[0] as HTMLElement;
    fireEvent.change(row.querySelectorAll('input')[0], { target: { value: 'codex' } });
    fireEvent.change(row.querySelectorAll('input')[1], { target: { value: 'gpt-5-codex' } });
    fireEvent.change(row.querySelector('select') as HTMLSelectElement, { target: { value: 'medium' } });

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));
    });
    const patches = daemon.callsTo('PATCH', '/api/agents/live_agent');
    expect(patches).toHaveLength(1);
    expect(patches[0].body).toMatchObject({
      workspace_path: '/home/dev/code/service-api-next',
      standing_instructions: 'Verify twice before asking.',
      primary_provider_instance_id: 'pi_claude',
      reasoning_effort: 'xhigh',
      backup_models: [{ provider: 'codex', model: 'gpt-5-codex', reasoning_effort: 'medium' }],
    });
    expect(harness.value().state.studioOpen).toBe(false);
  });

  it('validates a workspace path and reports git branch evidence', async () => {
    await openStudio('live_agent');
    fireEvent.click(screen.getByRole('button', { name: 'Validate path' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/fs/validate-dir')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/fs/validate-dir')[0].body).toEqual({ path: '/home/dev/code/service-api' });
    expect(await screen.findByText(/Git repo \(main\)/)).toBeTruthy();
  });

  it('archives only after confirmation and restores archived droplets', async () => {
    await openStudio('live_agent');
    fireEvent.click(screen.getByRole('button', { name: 'Archive droplet' }));
    expect(daemon.callsTo('DELETE', '/api/agents/live_agent')).toHaveLength(0);
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Confirm archive' }));
    });
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/agents/live_agent')).toHaveLength(1));

    daemon.data.agents = [agent({ hidden_at: '2026-11-28T11:00:00.000Z' })];
    await openStudio('live_agent');
    fireEvent.click(screen.getByRole('button', { name: /Archived droplets/ }));
    const restore = await screen.findByRole('button', { name: /^Restore$/ });
    fireEvent.click(restore);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/agents/live_agent/restore')).toHaveLength(1));
  });

  it('explains missing requirements without truncation and jumps to the first incomplete tab', async () => {
    await openStudio(null);
    const summon = screen.getByRole('button', { name: 'Summon droplet' }) as HTMLButtonElement;
    expect(summon.disabled).toBe(true);
    expect(screen.getByText(/Missing: name, role title, workspace path, standing instructions\./)).toBeTruthy();

    fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'Nami' } });
    fireEvent.change(screen.getByLabelText('Role title'), { target: { value: 'Mobile QA' } });
    fireEvent.change(screen.getByLabelText(/Workspace path/), { target: { value: '/home/dev/code/parity' } });
    const jump = screen.getByRole('button', { name: /^Go to Policy & instructions/ });
    fireEvent.click(jump);
    expect(screen.getByRole('tab', { name: /^Policy & instructions/ }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByText(/Missing: standing instructions\./)).toBeTruthy();
  });

  it('uses sentence-case pose choices and live mini previews in the four look steps', async () => {
    await openStudio(null);
    const pose = screen.getByLabelText('Preview pose') as HTMLSelectElement;
    const options = Array.from(pose.options, (option) => option.textContent);
    expect(options).toContain('Routine checking');
    expect(options).toContain('Waiting for children');
    expect(options).not.toContain('Waiting For Children');

    fireEvent.click(screen.getByRole('tab', { name: 'Look' }));
    for (const heading of ['1 Shape', '2 3D material', '3 Body and core colors', '4 Friendly face and props']) {
      expect(screen.getByRole('heading', { name: heading })).toBeTruthy();
    }
    expect(screen.getByRole('button', { name: /Classic tear/ })).toBeTruthy();
    expect(screen.getByRole('button', { name: /Aqua glass/ })).toBeTruthy();
    expect(document.querySelectorAll('#studio-panel-look .css-droplet').length).toBeGreaterThan(10);
  });

  it('guards dirty closes through cancel, backdrop, Escape, and the close button', async () => {
    const harness = await openStudio(null);
    fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'Nami' } });

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(harness.value().state.studioOpen).toBe(true);
    expect(screen.getByRole('alert').textContent).toContain('Discard unsaved changes?');
    fireEvent.click(screen.getByRole('button', { name: 'Keep editing' }));
    expect(screen.queryByText('Discard unsaved changes?')).toBeNull();

    fireEvent.mouseDown(screen.getByTestId('studio-backdrop'));
    fireEvent.click(screen.getByTestId('studio-backdrop'));
    expect(screen.getByRole('alert').textContent).toContain('Discard unsaved changes?');
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(harness.value().state.studioOpen).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: 'Close droplet studio' }));
    expect(screen.getByRole('alert').textContent).toContain('Discard unsaved changes?');
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Discard changes' }));
    });
    expect(harness.value().state.studioOpen).toBe(false);
  });

});
