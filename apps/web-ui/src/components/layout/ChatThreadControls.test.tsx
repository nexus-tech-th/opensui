import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { createDemoProjects } from '../../lib/demo-data';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { ChatHeader } from './ChatHeader';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

async function renderHeader() {
  const harness = renderWithWorkspace(<ChatHeader />);
  await harness.ready('live');
  await screen.findByRole('button', { name: 'Create a new thread' });
  return harness;
}

describe('Chat thread daily-driver controls', () => {
  it('switches provider instance, model, effort, and optionally starts a fresh session', async () => {
    await renderHeader();
    fireEvent.click(screen.getByRole('button', { name: /Thread execution:/ }));
    const instanceSelect = await screen.findByLabelText(/Provider \/ instance/);
    fireEvent.change(instanceSelect, { target: { value: 'pi_claude' } });
    fireEvent.change(screen.getByLabelText('Model'), { target: { value: 'claude-sonnet-5-5' } });
    fireEvent.change(screen.getByLabelText('Reasoning effort'), { target: { value: 'xhigh' } });
    fireEvent.click(screen.getByLabelText(/Start fresh provider session/));
    fireEvent.click(screen.getByRole('button', { name: 'Apply execution target' }));

    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/live_thread/execution')).toHaveLength(1));
    expect(daemon.callsTo('PATCH', '/api/threads/live_thread/execution')[0].body).toMatchObject({
      provider: 'claude-code',
      provider_instance_id: 'pi_claude',
      model: 'claude-sonnet-5-5',
      reasoning_effort: 'xhigh',
      start_fresh_session: true,
    });
  });

  it('creates a project-aware thread with project id, repository path, provider instance, model, and effort', async () => {
    daemon.data.projects = structuredClone(createDemoProjects());
    await renderHeader();
    fireEvent.click(screen.getByRole('button', { name: 'Create a new thread' }));
    const projectSelect = await screen.findByLabelText(/Project/);
    fireEvent.change(projectSelect, { target: { value: 'proj_parity' } });
    fireEvent.change(screen.getByLabelText(/Title/), { target: { value: 'Parity fix' } });
    fireEvent.click(screen.getByRole('button', { name: 'Create project thread' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/threads')[0].body).toMatchObject({
      agent_id: 'live_agent',
      title: 'Parity fix',
      project_id: 'proj_parity',
      repo_path: '/workspace/opensui-mobile',
      provider: 'claude-code',
      provider_instance_id: null,
      model: 'claude-opus-5-5',
      reasoning_effort: 'high',
    });
  });

  it('opens checkpoints recovery and requires confirmation before restoring', async () => {
    await renderHeader();
    expect(screen.queryByRole('button', { name: 'Open checkpoints and worktree recovery' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Organize thread' }));
    fireEvent.click(screen.getByRole('menuitem', { name: /Checkpoints & recovery/ }));
    const dialog = within(await screen.findByRole('dialog', { name: /Checkpoints & Worktree Recovery/ }));
    expect(await dialog.findByText(/Turn 3 · 1 changed file/)).toBeTruthy();
    expect(dialog.getByText('refs/opensui/checkpoints/chk_live')).toBeTruthy();

    fireEvent.click(dialog.getByRole('button', { name: 'Restore Checkpoint' }));
    expect(daemon.callsTo('POST', '/api/threads/live_thread/checkpoints/chk_live/restore')).toHaveLength(0);
    fireEvent.click(dialog.getByRole('button', { name: 'Confirm restore' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads/live_thread/checkpoints/chk_live/restore')).toHaveLength(1));
    expect(await dialog.findByText(/pre-restore safety checkpoint/)).toBeTruthy();
  });
  it('reports canonical safe cleanup success with the captured checkpoint ref', async () => {
    daemon.data.threads[0].worktree_path = '/home/dev/code/service-api/.worktrees/live';
    daemon.data.threads[0].worktree_branch = 'opensui/live-thread';
    daemon.on('POST /api/worktrees/cleanup', () => json({
      removed_worktree: true,
      branch_deleted: true,
      branch_retained_reason: null,
      checkpoint: { git_ref: 'refs/opensui/checkpoints/dirty-work', commit_sha: 'abc', tree_sha: 'def', base_sha: 'ghi' },
    }));
    await renderHeader();
    expect(screen.queryByRole('button', { name: 'Open checkpoints and worktree recovery' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Organize thread' }));
    fireEvent.click(screen.getByRole('menuitem', { name: /Checkpoints & recovery/ }));
    const dialog = within(await screen.findByRole('dialog', { name: /Checkpoints & Worktree Recovery/ }));
    fireEvent.click(await dialog.findByRole('button', { name: 'Safe Worktree Cleanup' }));
    fireEvent.click(dialog.getByRole('button', { name: 'Confirm safe cleanup' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/worktrees/cleanup')).toHaveLength(1));
    expect(await dialog.findByText(/Worktree cleaned safely/)).toBeTruthy();
    expect(dialog.getByText(/refs\/opensui\/checkpoints\/dirty-work/)).toBeTruthy();
  });

  it('clears a missing provider account when switching to a legacy provider', async () => {
    daemon.data.threads[0].provider_instance_id = 'pi_missing';
    await renderHeader();
    fireEvent.click(screen.getByRole('button', { name: /Thread execution:/ }));
    expect(await screen.findByText(/Missing provider account/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText('Provider'), { target: { value: 'codex' } });
    fireEvent.change(screen.getByLabelText('Model'), { target: { value: 'gpt-5-codex' } });
    fireEvent.click(screen.getByRole('button', { name: 'Apply execution target' }));

    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/live_thread/execution')).toHaveLength(1));
    expect(daemon.callsTo('PATCH', '/api/threads/live_thread/execution')[0].body).toMatchObject({
      provider: 'codex',
      provider_instance_id: null,
      model: 'gpt-5-codex',
    });
  });

  it('locks execution switching while the thread is compacting or otherwise active', async () => {
    daemon.data.threads[0].work_state = 'compacting';
    await renderHeader();
    fireEvent.click(screen.getByRole('button', { name: /Thread execution:/ }));
    expect(await screen.findByText(/execution switching is temporarily locked/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Apply execution target' })).toHaveProperty('disabled', true);
  });

});
