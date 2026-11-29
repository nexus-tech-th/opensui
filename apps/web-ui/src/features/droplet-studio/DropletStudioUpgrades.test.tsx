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
    expect(screen.getByRole('tab', { name: 'Core Setup' }).getAttribute('aria-selected')).toBe('true');
    expect(document.getElementById('studio-panel-look')?.hasAttribute('inert')).toBe(true);
    expect(document.querySelector('.studio-stage')?.className).toContain('h-28');

    fireEvent.click(screen.getByRole('tab', { name: 'Look' }));
    expect(screen.getByRole('tab', { name: 'Look' }).getAttribute('aria-selected')).toBe('true');
    expect(document.getElementById('studio-panel-core')?.hasAttribute('inert')).toBe(true);
    expect(screen.getByRole('button', { name: 'Reset look' })).toBeTruthy();

    fireEvent.keyDown(tablist, { key: 'ArrowRight' });
    expect(screen.getByRole('tab', { name: 'Advanced' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(tablist, { key: 'End' });
    expect(screen.getByRole('tab', { name: 'Policy & Instructions' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(tablist, { key: 'Home' });
    expect(screen.getByRole('tab', { name: 'Core Setup' }).getAttribute('aria-selected')).toBe('true');
  });
  it('edits reasoning effort, failover chain, workspace, standing instructions, and provider instance in the agent patch', async () => {
    const harness = await openStudio('live_agent');
    fireEvent.change(screen.getByLabelText('Primary provider instance'), { target: { value: 'pi_claude' } });
    fireEvent.change(screen.getByLabelText('Reasoning effort'), { target: { value: 'xhigh' } });
    fireEvent.change(screen.getByLabelText(/Workspace path/), { target: { value: '/home/dev/code/service-api-next' } });
    fireEvent.change(screen.getByLabelText('Standing instructions'), { target: { value: 'Verify twice before asking.' } });

    fireEvent.click(screen.getByRole('button', { name: 'Add backup' }));
    const backupSection = screen.getByText('Backup failover models').closest('section') as HTMLElement;
    const rows = backupSection.querySelectorAll('.grid.gap-2.rounded-lg');
    const row = rows[0] as HTMLElement;
    fireEvent.change(row.querySelectorAll('input')[0], { target: { value: 'codex' } });
    fireEvent.change(row.querySelectorAll('input')[1], { target: { value: 'gpt-5-codex' } });
    fireEvent.change(row.querySelector('select') as HTMLSelectElement, { target: { value: 'medium' } });

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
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
    fireEvent.click(screen.getByRole('button', { name: 'Validate Path' }));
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
});
