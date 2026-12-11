import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ChannelSummaryDto, QueuedMailboxMessageDto, TeammateMessageDto } from '../../types/protocol';
import { createDemoProjects } from '../../lib/demo-data';
import { agent, installFakeDaemon, json, renderWithWorkspace, thread, type FakeDaemon } from '../../test/fake-daemon';
import { ChatHeader } from './ChatHeader';
import { Composer } from './Composer';
import { applyFolderCustomization, deriveWorkspaceFolders, findFolderForAgent, flattenFolders, folderTreeDepth, moveAgentToFolder } from './folders';
import { Sidebar } from './Sidebar';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

afterEach(() => {
  vi.unstubAllGlobals();
});

async function renderLive(ui: React.ReactNode) {
  const harness = renderWithWorkspace(ui);
  await harness.ready('live');
  return harness;
}

function queued(id: string, position: number, text: string): QueuedMailboxMessageDto {
  return {
    id,
    thread_id: 'live_thread',
    coalesce_key: null,
    mode: 'QUEUE',
    fresh_context: false,
    created_by: 'user',
    payload_text: text,
    metadata: {},
    status: 'PENDING',
    queue_position: position,
    created_at: '2026-11-28T10:00:00.000Z',
    dispatched_at: null,
  };
}

describe('@mention autocomplete', () => {
  it('supports ArrowDown, Enter, and Escape with listbox semantics', async () => {
    daemon.data.agents = [agent(), agent({ id: 'second', name: 'Mei', role_title: 'Reviewer' })];
    await renderLive(<Composer />);
    fireEvent.click(screen.getByRole('button', { name: 'Mention a droplet' }));
    const listbox = screen.getByRole('listbox', { name: 'Droplet choices' });
    expect(listbox.getAttribute('aria-activedescendant')).toContain('live_agent');

    fireEvent.keyDown(listbox, { key: 'ArrowDown' });
    expect(listbox.getAttribute('aria-activedescendant')).toContain('second');
    expect(screen.getByRole('option', { name: /@Mei/ }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(listbox, { key: 'Enter' });
    expect((screen.getByLabelText('Message') as HTMLTextAreaElement).value).toContain('@Mei');

    fireEvent.click(screen.getByRole('button', { name: 'Mention a droplet' }));
    fireEvent.keyDown(screen.getByRole('listbox', { name: 'Droplet choices' }), { key: 'Escape' });
    expect(screen.queryByRole('listbox', { name: 'Droplet choices' })).toBeNull();
  });
});

describe('queue control drawer', () => {
  function installQueueRoutes() {
    let queue = [queued('q1', 1, 'first queued'), queued('q2', 2, 'second queued')];
    const resequence = () => queue.forEach((item, index) => { item.queue_position = index + 1; });
    daemon.on('GET /api/threads/live_thread/queue', () => json({ queue }));
    daemon.on('PATCH /api/threads/live_thread/queue/q1', (call) => {
      queue = queue.map((item) => (item.id === 'q1' ? { ...item, payload_text: String((call.body as { content: string }).content) } : item));
      return json(queue.find((item) => item.id === 'q1'));
    });
    daemon.on('POST /api/threads/live_thread/queue/reorder', (call) => {
      const body = call.body as { msg_id: string; before_msg_id: string | null };
      const moving = queue.find((item) => item.id === body.msg_id)!;
      queue = queue.filter((item) => item.id !== body.msg_id);
      const index = body.before_msg_id ? queue.findIndex((item) => item.id === body.before_msg_id) : queue.length;
      queue.splice(index, 0, moving);
      resequence();
      return json({ queue });
    });
    daemon.on('POST /api/threads/live_thread/queue/q2/promote', () => {
      const mailbox = queue.find((item) => item.id === 'q2')!;
      queue = queue.filter((item) => item.id !== 'q2');
      resequence();
      return json({ mailbox, steering_message: { id: 'steered' } });
    });
    daemon.on('DELETE /api/threads/live_thread/queue/q1', () => {
      const cancelled = queue.find((item) => item.id === 'q1')!;
      queue = queue.filter((item) => item.id !== 'q1');
      resequence();
      return json(cancelled);
    });
  }

  it('lists, edits, reorders, promotes, and cancels against the live queue API', async () => {
    installQueueRoutes();
    await renderLive(<Composer />);
    await act(async () => {
      fireEvent.click(await screen.findByRole('button', { name: /Queued \(2\)/ }));
    });
    expect(screen.getByText('first queued')).toBeTruthy();
    expect(screen.getByText('second queued')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'Edit queued message 1' }));
    fireEvent.change(screen.getByLabelText('Edit queued message 1'), { target: { value: 'edited first' } });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /Save edit/ }));
    });
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/live_thread/queue/q1')).toHaveLength(1));
    expect((daemon.callsTo('PATCH', '/api/threads/live_thread/queue/q1')[0].body as { content: string }).content).toBe('edited first');

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Move queued message 1 down' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads/live_thread/queue/reorder')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/threads/live_thread/queue/reorder')[0].body).toEqual({ msg_id: 'q1', before_msg_id: null });

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Promote queued message 1 to steer' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads/live_thread/queue/q2/promote')).toHaveLength(1));

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Cancel queued message 1' }));
    });
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/threads/live_thread/queue/q1')).toHaveLength(1));
    expect(screen.getByText(/Nothing is waiting in the queue/)).toBeTruthy();
  });

  it('surfaces initial queue load errors even when zero items are cached', async () => {
    daemon.on('GET /api/threads/live_thread/queue', () => json({ error: 'queue store busy' }, 503));
    await renderLive(<Composer />);
    const trigger = await screen.findByRole('button', { name: /Queue unavailable/ });
    fireEvent.click(trigger);
    expect(await screen.findByText(/Queue refresh is unavailable/)).toBeTruthy();
  });
});

describe('thread organize menu and plan mode', () => {
  it('pins, snoozes, toggles Plan mode via set_interaction_mode without touching pin, and forks through the live API', async () => {
    let revision = 0;
    daemon.on('PATCH /api/threads/live_thread/organize', (call) => {
      const body = call.body as { action: string; snoozed_until?: string; interaction_mode?: 'default' | 'plan' };
      const base = daemon.data.threads[0];
      revision += 1;
      const updated = {
        ...base,
        pinned: body.action === 'pin' ? true : body.action === 'unpin' ? false : base.pinned,
        snoozed_until: body.action === 'snooze' ? body.snoozed_until : body.action === 'unsnooze' ? null : base.snoozed_until,
        interaction_mode: body.interaction_mode ?? base.interaction_mode ?? 'default',
        updated_at: `2026-11-28T10:05:0${revision}.000Z`,
      };
      daemon.data.threads = [updated, ...daemon.data.threads.slice(1)];
      return json(updated);
    });
    daemon.on('POST /api/threads/live_thread/fork', (call) => json(thread({
      id: 'forked_thread',
      parent_thread_id: 'live_thread',
      relationship_to_parent: 'fork',
      title: String((call.body as { title: string }).title),
    }), 201));

    await renderLive(<><ChatHeader /><Composer /></>);
    fireEvent.click(screen.getByRole('button', { name: 'Organize thread' }));
    await act(async () => {
      fireEvent.click(screen.getByRole('menuitem', { name: /Pin thread/ }));
    });
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/live_thread/organize').some((call) => (call.body as { action: string }).action === 'pin')).toBe(true));
    expect(daemon.data.threads[0].pinned).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: 'Organize thread' }));
    await act(async () => {
      fireEvent.click(screen.getByRole('menuitem', { name: '1h' }));
    });
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/live_thread/organize').some((call) => Boolean((call.body as { snoozed_until?: string }).snoozed_until))).toBe(true));
    expect(daemon.data.threads[0].pinned).toBe(true);

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Switch to plan mode' }));
    });
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/threads/live_thread/organize').some((call) => {
      const body = call.body as { action?: string; interaction_mode?: string };
      return body.action === 'set_interaction_mode' && body.interaction_mode === 'plan';
    })).toBe(true));
    expect(daemon.data.threads[0].pinned).toBe(true);
    expect(screen.getByRole('button', { name: 'Switch to default mode' }).getAttribute('aria-pressed')).toBe('true');

    fireEvent.click(screen.getByRole('button', { name: 'Organize thread' }));
    fireEvent.click(screen.getByRole('menuitem', { name: /Fork thread/ }));
    fireEvent.change(screen.getByLabelText('Fork title'), { target: { value: 'Review the fork' } });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Create fork' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads/live_thread/fork')).toHaveLength(1));
    expect((daemon.callsTo('POST', '/api/threads/live_thread/fork')[0].body as { title: string }).title).toBe('Review the fork');
  });
});

describe('human takeover controls', () => {
  it('starts a takeover, shows the live banner, and releases control', async () => {
    const takeover = {
      id: 'takeover_1',
      thread_id: 'live_thread',
      mission_item_id: null,
      status: 'HUMAN_CONTROL',
      before_checkpoint_ref: null,
      after_checkpoint_ref: null,
      takeover_delta: null,
      user_note: null,
      started_at: '2026-11-28T10:00:00.000Z',
      completed_at: null,
    };
    let activeTakeovers: (typeof takeover)[] = [];
    daemon.on('GET /api/takeovers', () => json({ takeovers: activeTakeovers }));
    daemon.on('POST /api/threads/live_thread/takeovers', () => {
      activeTakeovers = [takeover];
      return json({ takeover }, 201);
    });
    daemon.on('POST /api/takeovers/takeover_1/release', () => {
      activeTakeovers = [];
      return json({ takeover: { ...takeover, status: 'COMPLETED', completed_at: '2026-11-28T10:03:00.000Z' } });
    });

    await renderLive(<ChatHeader />);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/takeovers').length).toBeGreaterThanOrEqual(1));
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Take control of Main Chat' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads/live_thread/takeovers')).toHaveLength(1));
    expect(await screen.findByText(/You have control/)).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /Release control/ }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/takeovers/takeover_1/release')).toHaveLength(1));
    await waitFor(() => expect(screen.queryByText(/You have control/)).toBeNull());
  });
});

describe('Sui Channels', () => {
  const channel: ChannelSummaryDto = {
    channel: { id: 'chn_team', name: 'team-room', description: 'Coordinate the release', lead_agent_id: 'live_agent', workspace_path: null, created_at: '2026-11-28T10:00:00.000Z', updated_at: '2026-11-28T10:00:00.000Z' },
    members: [
      { channel_id: 'chn_team', agent_id: 'live_agent', role: 'lead', joined_at: '2026-11-28T10:00:00.000Z' },
      { channel_id: 'chn_team', agent_id: 'second', role: 'member', joined_at: '2026-11-28T10:00:00.000Z' },
    ],
  };
  const rejected: TeammateMessageDto = {
    id: 'tm_rejected', channel_id: 'chn_team', from_agent_id: 'second', body: '@Rin please re-check the loop', reply_required: true, hop_count: 4, status: 'REJECTED', created_at: '2026-11-28T10:01:00.000Z',
  };

  it('lists channels, renders hop and anti-loop badges, posts, and creates a channel', async () => {
    daemon.data.agents = [agent(), agent({ id: 'second', name: 'Mei' })];
    daemon.on('GET /api/channels', () => json({ channels: [channel] }));
    daemon.on('GET /api/channels/chn_team/messages', () => json({ messages: [rejected] }));
    daemon.on('POST /api/channels/chn_team/messages', (call) => json({ ...rejected, id: 'tm_posted', status: 'QUEUED', hop_count: 0, body: String((call.body as { body: string }).body) }, 201));
    daemon.on('POST /api/channels', (call) => {
      const body = call.body as { name: string; description: string; lead_agent_id: string; member_agent_ids: string[] };
      return json({
        channel: { id: 'chn_new', name: body.name, description: body.description, lead_agent_id: body.lead_agent_id, workspace_path: null, created_at: '2026-11-28T10:02:00.000Z', updated_at: '2026-11-28T10:02:00.000Z' },
        members: body.member_agent_ids.map((agent_id) => ({ channel_id: 'chn_new', agent_id, role: agent_id === body.lead_agent_id ? 'lead' : 'member', joined_at: '2026-11-28T10:02:00.000Z' })),
      }, 201);
    });

    await renderLive(<Sidebar />);
    expect(screen.queryByRole('button', { name: /team-room/ })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /Sui Channels/ }));
    fireEvent.click(await screen.findByRole('button', { name: /team-room/ }));
    expect(await screen.findByText('@Rin please re-check the loop')).toBeTruthy();
    expect(screen.getByText('hop 4')).toBeTruthy();
    expect(screen.getByText('Rejected · anti-loop')).toBeTruthy();

    fireEvent.change(screen.getByLabelText('Message channel team-room'), { target: { value: 'Please review the release plan' } });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Post to team-room' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/channels/chn_team/messages')).toHaveLength(1));
    expect((daemon.callsTo('POST', '/api/channels/chn_team/messages')[0].body as { body: string }).body).toBe('Please review the release plan');

    fireEvent.click(screen.getByRole('button', { name: 'New channel' }));
    fireEvent.change(screen.getByLabelText('Channel name'), { target: { value: 'release-room' } });
    fireEvent.change(screen.getByLabelText('Purpose'), { target: { value: 'Release coordination' } });
    fireEvent.click(screen.getByLabelText('Mei'));
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Create channel' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/channels')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/channels')[0].body).toMatchObject({
      name: 'release-room',
      description: 'Release coordination',
      lead_agent_id: 'live_agent',
      member_agent_ids: ['live_agent', 'second'],
    });
  });
});

describe('three-level folders', () => {
  it('derives three levels and moves droplets immutably', () => {
    const tree = deriveWorkspaceFolders([agent({ workspace_path: '/home/dev/code/service-api' })]);
    expect(folderTreeDepth(tree)).toBe(3);
    expect(flattenFolders(tree).map(({ node, depth }) => `${node.name}:${depth}`)).toEqual(['dev:0', 'code:1', 'service-api:2']);
    const root = flattenFolders(tree).find(({ node }) => node.name === 'dev')!.node;
    const moved = moveAgentToFolder(tree, 'live_agent', root.id);
    expect(findFolderForAgent(moved, 'live_agent')?.id).toBe(root.id);
    expect(findFolderForAgent(tree, 'live_agent')?.name).toBe('service-api');
  });

  it('supports button moves and HTML5 drops in the sidebar', async () => {
    await renderLive(<Sidebar />);
    const parent = document.querySelector('[data-folder-drop-target="dir:home/dev/code"]')!;
    fireEvent.drop(parent, { dataTransfer: { getData: () => 'live_agent' } });
    expect(JSON.parse(window.localStorage.getItem('opensui.folderAssignments') ?? '{}')).toEqual({ live_agent: 'dir:home/dev/code' });

    fireEvent.click(screen.getByRole('button', { name: 'Move Rin to folder' }));
    const group = screen.getByRole('group', { name: 'Move Rin to folder' });
    fireEvent.click(within(group).getByRole('button', { name: /^dev/ }));
    expect(JSON.parse(window.localStorage.getItem('opensui.folderAssignments') ?? '{}')).toEqual({ live_agent: 'dir:home/dev' });
  });

  it('creates, renames, nests at most three levels, and ignores cyclic persisted folders', () => {
    const customized = applyFolderCustomization([], [
      { id: 'custom_grandchild', name: 'Grandchild', parentId: 'custom_child' },
      { id: 'custom_root', name: 'Root crew', parentId: null },
      { id: 'custom_child', name: 'Child crew', parentId: 'custom_root' },
      { id: 'custom_fourth', name: 'Too deep', parentId: 'custom_grandchild' },
      { id: 'cycle_a', name: 'Cycle A', parentId: 'cycle_b' },
      { id: 'cycle_b', name: 'Cycle B', parentId: 'cycle_a' },
    ]);
    const flat = flattenFolders(customized);
    expect(flat.map(({ node, depth }) => `${node.name}:${depth}`)).toEqual(['Root crew:0', 'Child crew:1', 'Grandchild:2']);
    expect(flat.some(({ node }) => node.name === 'Too deep')).toBe(false);
    expect(flat.some(({ node }) => node.name.startsWith('Cycle'))).toBe(false);
  });

  it('creates, renames, and persists collapse state for custom folders in the sidebar', async () => {
    await renderLive(<Sidebar />);
    fireEvent.click(screen.getByRole('button', { name: 'New group' }));
    fireEvent.change(screen.getByLabelText('Folder name'), { target: { value: '  Release   crew  ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Create group' }));

    expect(await screen.findByRole('button', { name: /Collapse folder Release crew/ })).toBeTruthy();
    let stored = JSON.parse(window.localStorage.getItem('opensui.customFolders') ?? '[]') as Array<{ id: string; name: string; parentId: string | null }>;
    expect(stored).toHaveLength(1);
    expect(stored[0]).toMatchObject({ name: 'Release crew', parentId: null });

    fireEvent.click(screen.getByRole('button', { name: 'Rename folder Release crew' }));
    const renameInput = screen.getByLabelText('Rename folder') as HTMLInputElement;
    expect(renameInput.value).toBe('Release crew');
    fireEvent.change(renameInput, { target: { value: 'Launch crew' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save name' }));

    expect(await screen.findByRole('button', { name: /Collapse folder Launch crew/ })).toBeTruthy();
    stored = JSON.parse(window.localStorage.getItem('opensui.customFolders') ?? '[]') as Array<{ id: string; name: string; parentId: string | null }>;
    expect(stored[0].name).toBe('Launch crew');

    fireEvent.click(screen.getByRole('button', { name: /Collapse folder Launch crew/ }));
    const openState = JSON.parse(window.localStorage.getItem('opensui.folderOpen') ?? '{}') as Record<string, boolean>;
    expect(openState[stored[0].id]).toBe(false);
  });
});

describe('project folders in the sidebar', () => {
  it('shows an empty project folder by project name and summons with project prefill', async () => {
    daemon.data.agents = [];
    daemon.data.projects = [{ ...createDemoProjects()[0], id: 'proj_empty', name: 'Tea Shop', repo_path: '/home/demo/projects/tea-shop' }];
    const harness = await renderLive(<Sidebar />);

    expect(screen.getByLabelText('Projects')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'New group' }).getAttribute('title')).toBe("New group: organises droplets in the sidebar; doesn't touch your files");
    const projectFolder = await screen.findByRole('button', { name: /Collapse folder Tea Shop/ });
    expect(within(projectFolder).queryByText('0')).toBeNull();
    const summon = screen.getByRole('button', { name: 'Summon a droplet here' });
    expect(summon.textContent).toContain('Summon a droplet here');
    fireEvent.click(summon);
    expect(harness.value().state.studioOpen).toBe(true);
    expect(harness.value().state.studioPrefill).toEqual({ workspacePath: '/home/demo/projects/tea-shop', projectId: 'proj_empty' });
  });

  it('updates the demo sidebar when a project is added', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<Sidebar />);
    await harness.ready('demo');
    act(() => {
      harness.value().upsertProject({ ...createDemoProjects()[0], id: 'proj_new', name: 'New Bakery', repo_path: '/home/demo/projects/new-bakery' });
    });
    expect(await screen.findByRole('button', { name: /Collapse folder New Bakery/ })).toBeTruthy();
  });

  it('labels a matching droplet workspace with the project name and keeps the summon action', async () => {
    daemon.data.agents = [agent({ id: 'agent_shop', name: 'Shopkeeper', workspace_path: '/home/demo/projects/tea-shop', status: 'IDLE' })];
    daemon.data.projects = [{ ...createDemoProjects()[0], id: 'proj_shop', name: 'Tea Shop', repo_path: '/home/demo/projects/tea-shop/' }];
    const harness = await renderLive(<Sidebar />);

    const folder = await screen.findByRole('button', { name: /Collapse folder Tea Shop/ });
    expect(folder.getAttribute('title')).toBe('Tea Shop — /home/demo/projects/tea-shop');
    expect(screen.getByText('Shopkeeper')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Summon a droplet in project Tea Shop' }));
    expect(harness.value().state.studioPrefill).toEqual({ workspacePath: '/home/demo/projects/tea-shop', projectId: 'proj_shop' });
  });
});

describe('tablet teammate drawer', () => {
  it('opens as a modal drawer, traps tab focus, and restores the opener on Escape', async () => {
    vi.stubGlobal('matchMedia', (query: string) => ({
      matches: query === 'not all and (min-width: 1100px)',
      media: query,
      onchange: null,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      addListener: () => undefined,
      removeListener: () => undefined,
      dispatchEvent: () => false,
    }));

    await renderLive(<Sidebar />);
    const opener = screen.getByRole('button', { name: /Open teammate sidebar/ });
    fireEvent.click(opener);
    const dialog = screen.getByRole('dialog', { name: 'Teammates' });
    const close = screen.getByRole('button', { name: 'Close teammate sidebar' });
    await waitFor(() => expect(document.activeElement).toBe(close));

    const first = screen.getByRole('button', { name: 'Pause all agents' });
    first.focus();
    fireEvent.keyDown(dialog, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).not.toBe(first);
    expect(dialog.contains(document.activeElement)).toBe(true);

    fireEvent.keyDown(dialog, { key: 'Escape' });
    await waitFor(() => expect(document.activeElement).toBe(opener));
    expect(dialog.className).toContain('-translate-x-[calc(100%+5rem)]');
    expect(dialog.getAttribute('inert')).not.toBeNull();
  });
});

describe('effective access policy badge', () => {
  it('shows the narrower of agent access policy and thread ceiling, and narrows to Workspace only in Plan mode', async () => {
    daemon.data.agents = [agent({ access_policy: 'FULL_AUTO_MERGE' })];
    daemon.data.threads = [thread({ permission_ceiling: 'ASK_FIRST', interaction_mode: 'default' })];
    await renderLive(<ChatHeader />);
    expect(screen.getByText('Access: Ask first')).toBeTruthy();

    daemon.data.agents = [agent({ access_policy: 'WORKSPACE_ONLY' })];
    daemon.data.threads = [thread({ permission_ceiling: 'FULL_AUTO_MERGE', interaction_mode: 'default' })];
    await renderLive(<ChatHeader />);
    expect(screen.getByText('Access: Workspace only')).toBeTruthy();

    daemon.data.agents = [agent({ access_policy: 'FULL_AUTO_MERGE' })];
    daemon.data.threads = [thread({ permission_ceiling: 'FULL_AUTO_MERGE', interaction_mode: 'plan' })];
    await renderLive(<ChatHeader />);
    expect(screen.getAllByText('Access: Workspace only').length).toBeGreaterThanOrEqual(1);
  });
});
