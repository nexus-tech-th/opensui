import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { groupConversationMessages, MessageBubble } from './ChatStream';
import { ChatStream } from './ChatStream';
import { createDemoProjects } from '../../lib/demo-data';
import { agent, installFakeDaemon, json, message, renderWithWorkspace, thread, type FakeDaemon } from '../../test/fake-daemon';

let daemon: FakeDaemon;
beforeEach(() => {
  daemon = installFakeDaemon();
});

describe('first-run empty state', () => {
  async function renderEmpty({ projects = false }: { projects?: boolean } = {}) {
    daemon.data.agents = [];
    daemon.data.threads = [];
    daemon.data.projects = projects ? structuredClone(createDemoProjects()) : [];
    const harness = renderWithWorkspace(<ChatStream />);
    await harness.ready('live');
    return harness;
  }

  it('leads brand-new people with Add existing project', async () => {
    await renderEmpty();
    expect(screen.getByText('Start with your project')).toBeTruthy();
    expect(screen.getByText('Add a folder you already work in, then summon a droplet to work there with you.')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Add existing project' }).className).toContain('cute-button');
    expect(screen.getByRole('button', { name: /New Droplet/ }).className).toContain('outline-button');
  });

  it('leads with summoning once a project already exists', async () => {
    await renderEmpty({ projects: true });
    expect(screen.getByRole('heading', { name: 'Summon a droplet' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Summon a droplet' }).className).toContain('cute-button');
    expect(screen.getByRole('button', { name: 'Add another project' }).className).toContain('outline-button');
  });
});

describe('ready-to-chat card', () => {
  it('shows the project folder for a project thread instead of the droplet workspace', async () => {
    daemon.data.agents = [agent({ workspace_path: '/home/dev/code/service-api' })];
    daemon.data.threads = [thread({ project_id: 'prj_erp', repo_path: '/home/dev/code/erp', worktree_path: '/home/dev/code/erp', title: 'erp' })];
    daemon.data.messages = { live_thread: [] };
    const harness = renderWithWorkspace(<ChatStream />);
    await harness.ready('live');
    await waitFor(() => expect(screen.getByText(/is ready to chat/)).toBeTruthy());
    expect(screen.getByText('/home/dev/code/erp')).toBeTruthy();
    expect(screen.queryByText('/home/dev/code/service-api')).toBeNull();
  });
});

describe('message type treatment and grouping', () => {
  it('groups only consecutive user or assistant messages inside the short time window', () => {
    const at = '2026-11-28T10:00:00.000Z';
    const grouped = groupConversationMessages([
      message({ id: 'a1', created_at: at }),
      message({ id: 'a2', created_at: '2026-11-28T10:02:00.000Z' }),
      message({ id: 'u1', role: 'user', created_by: 'user', created_at: '2026-11-28T10:03:00.000Z' }),
      message({ id: 'u2', role: 'user', created_by: 'user', created_at: '2026-11-28T10:04:00.000Z' }),
      message({ id: 'sys', role: 'system', created_by: 'system', created_at: '2026-11-28T10:04:30.000Z' }),
      message({ id: 'sys2', role: 'system', created_by: 'system', created_at: '2026-11-28T10:05:00.000Z' }),
    ]);
    expect(grouped.map((group) => group.messages.map((item) => item.id))).toEqual([['a1', 'a2'], ['u1', 'u2'], ['sys'], ['sys2']]);
  });

  it('never shows routine or system-authored user-role input as the human, and distinguishes subagent reports', () => {
    const systemInput = render(<MessageBubble message={message({ role: 'user', created_by: 'system', content: 'Nightly routine started.' })} agents={[]} />);
    expect(screen.getByText('System input')).toBeTruthy();
    expect(systemInput.container.textContent).not.toContain('not you');
    systemInput.unmount();

    render(<MessageBubble message={message({ role: 'subagent_result', created_by: 'subagent_wakeup', content: 'Child evidence is ready.' })} agents={[]} />);
    expect(screen.getByText('Subagent report')).toBeTruthy();
    expect(screen.queryByText(/^You$/)).toBeNull();
  });

  it('tints Unicode mentions without stealing email-like text, and exposes exact times and branching', () => {
    const onBranch = vi.fn();
    const rin = agent({ name: 'Rin', droplet_config: { ...agent().droplet_config, primary_color: '#34d3a6' } });
    const nam = agent({ id: 'thai', name: 'มิซู', droplet_config: { ...agent().droplet_config, primary_color: '#a996fb' } });
    const { container } = render(
      <MessageBubble message={message({ content: 'Ask @มิซู, not mail@Rin.example', seq: 7 })} agent={agent()} agents={[rin, nam]} onBranch={onBranch} />,
    );
    expect(container.querySelector('.mention')?.textContent).toBe('@มิซู');
    expect(container.textContent).toContain('mail@Rin.example');
    expect(container.querySelector('time')?.title).toContain('2026');
    fireEvent.click(screen.getByRole('button', { name: 'Branch from message 7' }));
    expect(onBranch).toHaveBeenCalledWith(expect.objectContaining({ seq: 7 }));
  });

  it('forks live threads with up_to_message_id when Branch from here is used', async () => {
    daemon.on('POST /api/threads/live_thread/fork', () => json(thread({ id: 'forked_thread', parent_thread_id: 'live_thread', relationship_to_parent: 'fork', title: '🧵 Branch from message 1' }), 201));
    const harness = renderWithWorkspace(<ChatStream />);
    await harness.ready('live');
    const button = await screen.findByRole('button', { name: 'Branch from message 1' });
    await act(async () => fireEvent.click(button));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads/live_thread/fork')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/threads/live_thread/fork')[0].body).toEqual({ title: '🧵 Branch from message 1', up_to_message_id: 'live_msg' });
    await waitFor(() => expect(harness.value().state.selectedThreadId).toBe('forked_thread'));
  });
});
