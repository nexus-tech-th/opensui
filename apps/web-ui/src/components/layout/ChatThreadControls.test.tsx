import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { createDemoProjects } from '../../lib/demo-data';
import { installFakeDaemon, json, renderWithWorkspace, thread as makeThread, type FakeDaemon } from '../../test/fake-daemon';
import { ChatHeader, threadTabs } from './ChatHeader';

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
  it('orders pinned side threads first and keeps archived threads out of the tab strip', () => {
    const root = makeThread({ id: 'root' });
    const tabs = threadTabs([
      root,
      makeThread({ id: 'archived', relationship_to_parent: 'fork', parent_thread_id: 'root', title: 'Archived branch', archived: true, created_at: '2026-11-28T10:01:00.000Z' }),
      makeThread({ id: 'long', relationship_to_parent: 'fork', parent_thread_id: 'root', title: 'A very long Thai-mobile-parity branch name that must remain distinguishable', created_at: '2026-11-28T10:02:00.000Z' }),
      makeThread({ id: 'pinned', relationship_to_parent: 'fork', parent_thread_id: 'root', title: 'Pinned review', pinned: true, created_at: '2026-11-28T10:03:00.000Z' }),
      makeThread({ id: 'subagent', relationship_to_parent: 'subagent', parent_thread_id: 'root', title: 'Hidden child', created_at: '2026-11-28T10:04:00.000Z' }),
    ], 'live_agent');

    expect(tabs.map((tab) => tab.label)).toEqual(['Main chat', 'Pinned review', 'A very long Thai-mobile-parity branch name that must remain distinguishable']);
  });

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
      reset_session: true,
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
    fireEvent.click(screen.getByRole('menuitem', { name: /Checkpoints and recovery/ }));
    const dialog = within(await screen.findByRole('dialog', { name: /Checkpoints and worktree recovery/ }));
    expect(await dialog.findByText(/Turn 3 · 1 changed file/)).toBeTruthy();
    expect(dialog.getByText('refs/opensui/checkpoints/chk_live')).toBeTruthy();

    fireEvent.click(dialog.getByRole('button', { name: 'Restore checkpoint' }));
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
    fireEvent.click(screen.getByRole('menuitem', { name: /Checkpoints and recovery/ }));
    const dialog = within(await screen.findByRole('dialog', { name: /Checkpoints and worktree recovery/ }));
    fireEvent.click(await dialog.findByRole('button', { name: 'Safe worktree cleanup' }));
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

  it('supports roving tab keyboard navigation and closes a side thread by archiving it', async () => {
    daemon.data.threads.push(
      makeThread({
        id: 'thread_alpha',
        parent_thread_id: 'live_thread',
        relationship_to_parent: 'fork',
        title: 'Alpha branch',
        created_at: '2026-11-28T10:01:00.000Z',
      }),
      makeThread({
        id: 'thread_beta',
        parent_thread_id: 'live_thread',
        relationship_to_parent: 'fork',
        title: 'Beta branch',
        created_at: '2026-11-28T10:02:00.000Z',
      }),
    );
    daemon.on('PATCH /api/threads/thread_alpha/organize', (call) => {
      const body = call.body as { action?: string };
      const target = daemon.data.threads.find((item) => item.id === 'thread_alpha');
      if (!target) return json({ error: 'not_found' }, 404);
      Object.assign(target, {
        archived: body.action === 'archive' ? true : body.action === 'unarchive' ? false : target.archived,
        updated_at: '2026-11-28T10:06:00.000Z',
      });
      return json(target);
    });
    await renderHeader();

    const main = screen.getByRole('tab', { name: 'Main chat' });
    expect(main.getAttribute('tabindex')).toBe('0');
    expect(screen.getByRole('tab', { name: 'Alpha branch' }).getAttribute('tabindex')).toBe('-1');
    main.focus();
    fireEvent.keyDown(main, { key: 'ArrowRight' });
    const alpha = screen.getByRole('tab', { name: 'Alpha branch' });
    await waitFor(() => expect(alpha.getAttribute('aria-selected')).toBe('true'));
    expect(alpha.getAttribute('tabindex')).toBe('0');
    expect(document.activeElement).toBe(alpha);

    fireEvent.keyDown(alpha, { key: 'End' });
    const beta = screen.getByRole('tab', { name: 'Beta branch' });
    await waitFor(() => expect(beta.getAttribute('aria-selected')).toBe('true'));
    fireEvent.keyDown(beta, { key: 'Home' });
    await waitFor(() => expect(screen.getByRole('tab', { name: 'Main chat' }).getAttribute('aria-selected')).toBe('true'));

    fireEvent.keyDown(screen.getByRole('tab', { name: 'Main chat' }), { key: 'ArrowRight' });
    await waitFor(() => expect(screen.getByRole('tab', { name: 'Alpha branch' }).getAttribute('aria-selected')).toBe('true'));
    fireEvent.click(screen.getByRole('button', { name: 'Close Alpha branch' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/thread_alpha/organize')).toHaveLength(1));
    expect((daemon.callsTo('PATCH', '/api/threads/thread_alpha/organize')[0].body as { action: string }).action).toBe('archive');
    await waitFor(() => expect(screen.queryByRole('tab', { name: 'Alpha branch' })).toBeNull());
    await waitFor(() => expect(screen.getByRole('tab', { name: 'Beta branch' }).getAttribute('aria-selected')).toBe('true'));
    expect(screen.getByRole('tab', { name: 'Main chat' })).toBeTruthy();
    // Keyboard users land on the replacement tab instead of <body>.
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'Beta branch' })));
  });

  it('does not override a tab chosen while an archive request is still in flight', async () => {
    daemon.data.threads.push(
      makeThread({ id: 'thread_gamma', parent_thread_id: 'live_thread', relationship_to_parent: 'fork', title: 'Gamma branch', created_at: '2026-11-28T10:01:00.000Z' }),
      makeThread({ id: 'thread_delta', parent_thread_id: 'live_thread', relationship_to_parent: 'fork', title: 'Delta branch', created_at: '2026-11-28T10:02:00.000Z' }),
    );
    let release: () => void = () => undefined;
    daemon.on('PATCH /api/threads/thread_gamma/organize', () => new Promise<Response>((resolve) => {
      release = () => {
        const target = daemon.data.threads.find((item) => item.id === 'thread_gamma');
        if (target) Object.assign(target, { archived: true, updated_at: '2026-11-28T10:06:00.000Z' });
        resolve(json(target));
      };
    }));
    await renderHeader();

    fireEvent.click(screen.getByRole('tab', { name: 'Gamma branch' }));
    await waitFor(() => expect(screen.getByRole('tab', { name: 'Gamma branch' }).getAttribute('aria-selected')).toBe('true'));
    fireEvent.click(screen.getByRole('button', { name: 'Close Gamma branch' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/thread_gamma/organize')).toHaveLength(1));

    fireEvent.click(screen.getByRole('tab', { name: 'Main chat' }));
    await waitFor(() => expect(screen.getByRole('tab', { name: 'Main chat' }).getAttribute('aria-selected')).toBe('true'));
    release();
    await waitFor(() => expect(screen.queryByRole('tab', { name: 'Gamma branch' })).toBeNull());
    expect(screen.getByRole('tab', { name: 'Main chat' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByRole('tab', { name: 'Delta branch' }).getAttribute('aria-selected')).toBe('false');
  });

  it('keeps sandbox and access trust details explicit in the compact trust popover', async () => {
    await renderHeader();
    fireEvent.click(screen.getByRole('button', { name: /Thread trust:/ }));
    const details = within(await screen.findByRole('group', { name: 'Thread trust details' }));
    expect(details.getByText(/Host sandbox: Tier 1/)).toBeTruthy();
    expect(details.getByText(/does not prove which tier a given turn runs in/)).toBeTruthy();
    expect(details.getByText('Access: Ask first')).toBeTruthy();
    expect(details.getByText(/Checks with you before risky actions/)).toBeTruthy();
  });

  it('returns focus to the organize trigger after archiving from the menu instead of dropping it on the page', async () => {
    daemon.data.threads.push(
      makeThread({ id: 'thread_epsilon', parent_thread_id: 'live_thread', relationship_to_parent: 'fork', title: 'Epsilon branch', created_at: '2026-11-28T10:01:00.000Z' }),
    );
    daemon.on('PATCH /api/threads/thread_epsilon/organize', () => {
      const target = daemon.data.threads.find((item) => item.id === 'thread_epsilon');
      if (target) Object.assign(target, { archived: true, updated_at: '2026-11-28T10:06:00.000Z' });
      return json(target);
    });
    await renderHeader();
    fireEvent.click(screen.getByRole('tab', { name: 'Epsilon branch' }));
    await waitFor(() => expect(screen.getByRole('tab', { name: 'Epsilon branch' }).getAttribute('aria-selected')).toBe('true'));

    const trigger = screen.getByRole('button', { name: 'Organize thread' });
    fireEvent.click(trigger);
    const archive = screen.getByRole('menuitem', { name: /Archive thread/ });
    archive.focus();
    fireEvent.click(archive);

    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/thread_epsilon/organize')).toHaveLength(1));
    await waitFor(() => expect(screen.queryByRole('tab', { name: 'Epsilon branch' })).toBeNull());
    expect(screen.queryByRole('menu')).toBeNull();
    expect(screen.getByRole('tab', { name: 'Main chat' }).getAttribute('aria-selected')).toBe('true');
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Organize thread' })));
  });

  it('keeps focus on the menu item when an organize request fails', async () => {
    daemon.on('PATCH /api/threads/live_thread/organize', () => json({ error: 'organize store busy' }, 503));
    await renderHeader();
    fireEvent.click(screen.getByRole('button', { name: 'Organize thread' }));
    const settle = screen.getByRole('menuitem', { name: /Settle thread/ });
    settle.focus();
    fireEvent.click(settle);
    // Browsers drop focus to <body> once the focused item turns disabled while busy; jsdom keeps it
    // (and ignores blur() on a disabled button), so emulate the browser's focus fixup.
    expect((settle as HTMLButtonElement).disabled).toBe(true);
    settle.removeAttribute('disabled');
    settle.blur();
    settle.setAttribute('disabled', '');
    expect(document.activeElement).toBe(document.body);

    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/live_thread/organize')).toHaveLength(1));
    await waitFor(() => expect((screen.getByRole('menuitem', { name: /Settle thread/ }) as HTMLButtonElement).disabled).toBe(false));
    expect(screen.getByRole('menu')).toBeTruthy();
    expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: /Settle thread/ }));
  });

  it('leaves focus alone when the user dismisses the organize menu while a request is in flight', async () => {
    let release: () => void = () => undefined;
    daemon.on('PATCH /api/threads/live_thread/organize', () => new Promise<Response>((resolve) => {
      release = () => {
        const target = daemon.data.threads.find((item) => item.id === 'live_thread');
        if (target) Object.assign(target, { settled_at: '2026-11-28T10:06:00.000Z', updated_at: '2026-11-28T10:06:00.000Z' });
        resolve(json(target));
      };
    }));
    await renderHeader();
    fireEvent.click(screen.getByRole('button', { name: 'Organize thread' }));
    const settle = screen.getByRole('menuitem', { name: /Settle thread/ });
    settle.focus();
    fireEvent.click(settle);
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/live_thread/organize')).toHaveLength(1));

    // An outside press on a non-focusable spot dismisses the menu mid-request.
    fireEvent.pointerDown(document.body);
    await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
    expect(document.activeElement).toBe(document.body);

    release();
    await waitFor(() => expect(daemon.data.threads.find((item) => item.id === 'live_thread')?.settled_at).toBeTruthy());
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(document.activeElement).not.toBe(screen.getByRole('button', { name: 'Organize thread' }));
  });

  it('closes the recovery dialog with Escape and returns focus to the organize trigger', async () => {
    await renderHeader();
    const trigger = screen.getByRole('button', { name: 'Organize thread' });
    fireEvent.click(trigger);
    fireEvent.click(screen.getByRole('menuitem', { name: /Checkpoints and recovery/ }));
    expect(await screen.findByRole('dialog', { name: /Checkpoints and worktree recovery/ })).toBeTruthy();

    fireEvent.keyDown(document, { key: 'Escape' });
    await waitFor(() => expect(screen.queryByRole('dialog', { name: /Checkpoints and worktree recovery/ })).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

});
