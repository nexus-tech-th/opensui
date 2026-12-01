import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import {
  createDemoExternalChatGroups,
  createDemoExternalChatMessages,
  createDemoLineChannels,
  createDemoProjects,
} from '../../lib/demo-data';
import { agent, installFakeDaemon, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { LineChannelsCard } from './LineChannelsCard';

function seedLineData(daemon: FakeDaemon, options: { channels?: boolean } = {}) {
  daemon.data.agents = [
    agent({ id: 'agent_kori', name: 'Kori', role_title: 'Backend Lead' }),
    agent({ id: 'agent_mizu', name: 'Mizu', role_title: 'QA Engineer' }),
    agent({ id: 'agent_sora', name: 'Sora', role_title: 'Reviewer' }),
    agent({ id: 'agent_aqua', name: 'Aqua', role_title: 'Researcher' }),
  ];
  daemon.data.projects = structuredClone(createDemoProjects());
  daemon.data.lineChannels = options.channels === false ? [] : structuredClone(createDemoLineChannels());
  daemon.data.externalGroups = structuredClone(createDemoExternalChatGroups());
  const messages = structuredClone(createDemoExternalChatMessages());
  daemon.data.externalMessages = {
    line_group_team: messages.filter((message) => message.group_id === 'line_group_team'),
    line_group_parity: messages.filter((message) => message.group_id === 'line_group_parity'),
  };
}

async function renderLineCard(daemon: FakeDaemon) {
  const harness = renderWithWorkspace(<LineChannelsCard />);
  await harness.ready('live');
  await screen.findByRole('heading', { name: /LINE OA multi-agent channels/ });
  return harness;
}

function fillCommonChannelFields(editor: ReturnType<typeof within>, name: string) {
  fireEvent.change(editor.getByLabelText('Channel name'), { target: { value: name } });
  fireEvent.change(editor.getByLabelText('Owner LINE user IDs'), { target: { value: 'Uowner_test' } });
  fireEvent.change(editor.getByLabelText('Allowed approver user IDs'), { target: { value: 'Ulead_test' } });
  fireEvent.change(editor.getByLabelText('Mention aliases'), { target: { value: '@mizu, @agent1' } });
}

describe('LINE OA multi-agent channels settings', () => {
  it('creates Dedicated and Group Hub channels while keeping both secrets write-only', async () => {
    const daemon = installFakeDaemon();
    seedLineData(daemon, { channels: false });
    await renderLineCard(daemon);

    let editor = within(screen.getByRole('form', { name: 'Add LINE OA channel' }));
    expect(editor.getByText(/Leave empty to allow any group that invites this bot/)).toBeTruthy();
    expect(editor.getByText(/Approval buttons still stay Owner\/Allowed Approvers Only by default/)).toBeTruthy();
    fillCommonChannelFields(editor, 'Ops Dedicated OA');
    fireEvent.change(editor.getByLabelText('Routing mode'), { target: { value: 'dedicated' } });
    fireEvent.change(editor.getByLabelText('Bound droplet'), { target: { value: 'agent_kori' } });
    const dedicatedSecret = editor.getByLabelText('Channel secret') as HTMLInputElement;
    const dedicatedToken = editor.getByLabelText('Channel access token') as HTMLInputElement;
    fireEvent.change(dedicatedSecret, { target: { value: 'line-secret-dedicated' } });
    fireEvent.change(dedicatedToken, { target: { value: 'line-token-dedicated' } });
    expect(dedicatedSecret.value).toBe('line-secret-dedicated');
    fireEvent.click(editor.getByRole('button', { name: 'Create channel' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/channels/line')).toHaveLength(1));
    const dedicatedBody = daemon.callsTo('POST', '/api/channels/line')[0].body as Record<string, unknown>;
    expect(dedicatedBody).toMatchObject({
      name: 'Ops Dedicated OA',
      routing_mode: 'dedicated',
      agent_id: 'agent_kori',
      channel_secret: 'line-secret-dedicated',
      channel_access_token: 'line-token-dedicated',
    });
    expect(dedicatedSecret.value).toBe('');
    expect(dedicatedToken.value).toBe('');
    expect(document.body.textContent).not.toContain('line-secret-dedicated');
    expect(document.body.textContent).not.toContain('line-token-dedicated');
    expect(daemon.data.lineChannels[0]).not.toHaveProperty('channel_secret');
    expect(daemon.data.lineChannels[0]).not.toHaveProperty('channel_access_token');
    expect(await screen.findByText('Ops Dedicated OA')).toBeTruthy();
    expect(screen.getAllByText('Secret stored')).toHaveLength(1);
    expect(screen.getAllByText('Token stored')).toHaveLength(1);

    editor = within(screen.getByRole('form', { name: 'Add LINE OA channel' }));
    fillCommonChannelFields(editor, 'Company Group Hub');
    fireEvent.change(editor.getByLabelText('Routing mode'), { target: { value: 'group_hub' } });
    expect(editor.queryByLabelText('Bound droplet')).toBeNull();
    fireEvent.change(editor.getByLabelText('Allowed group IDs'), { target: { value: 'Cteam_group' } });
    const hubSecret = editor.getByLabelText('Channel secret') as HTMLInputElement;
    const hubToken = editor.getByLabelText('Channel access token') as HTMLInputElement;
    fireEvent.change(hubSecret, { target: { value: 'line-secret-hub' } });
    fireEvent.change(hubToken, { target: { value: 'line-token-hub' } });
    fireEvent.click(editor.getByRole('button', { name: 'Create channel' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/channels/line')).toHaveLength(2));
    const hubBody = daemon.callsTo('POST', '/api/channels/line')[1].body as Record<string, unknown>;
    expect(hubBody).toMatchObject({
      name: 'Company Group Hub',
      routing_mode: 'group_hub',
      allowed_group_ids: ['Cteam_group'],
      channel_secret: 'line-secret-hub',
      channel_access_token: 'line-token-hub',
    });
    expect(hubBody).not.toHaveProperty('agent_id');
    expect(hubSecret.value).toBe('');
    expect(hubToken.value).toBe('');
    expect(document.body.textContent).not.toContain('line-secret-hub');
    expect(document.body.textContent).not.toContain('line-token-hub');
    expect(await screen.findByText('Company Group Hub')).toBeTruthy();
  });


  it('validates required routing fields and write-only secrets before any mutation', async () => {
    const daemon = installFakeDaemon();
    seedLineData(daemon, { channels: false });
    await renderLineCard(daemon);

    const editor = within(screen.getByRole('form', { name: 'Add LINE OA channel' }));
    fireEvent.click(editor.getByRole('button', { name: 'Create channel' }));
    expect(editor.getByText('Name this LINE OA channel.')).toBeTruthy();
    expect(editor.getByText('Choose the droplet that answers this dedicated bot.')).toBeTruthy();
    expect(editor.getByText('Add at least one owner LINE user ID.')).toBeTruthy();
    expect(editor.getByText('Paste both write-only secrets before creating the channel.')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/channels/line')).toHaveLength(0);

    fireEvent.change(editor.getByLabelText('Channel name'), { target: { value: 'Validated OA' } });
    fireEvent.change(editor.getByLabelText('Owner LINE user IDs'), { target: { value: 'Uowner_valid' } });
    fireEvent.change(editor.getByLabelText('Bound droplet'), { target: { value: 'agent_kori' } });
    expect(editor.queryByText('Name this LINE OA channel.')).toBeNull();
    expect(editor.queryByText('Add at least one owner LINE user ID.')).toBeNull();
    const secret = editor.getByLabelText(/Channel secret/) as HTMLInputElement;
    const token = editor.getByLabelText(/Channel access token/) as HTMLInputElement;
    fireEvent.change(secret, { target: { value: 'validated-secret' } });
    fireEvent.click(editor.getByRole('button', { name: 'Create channel' }));
    expect(editor.getByText('Paste both write-only secrets before creating the channel.')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/channels/line')).toHaveLength(0);
    // A failed validation still clears what was pasted: secrets never linger in the page.
    expect(secret.value).toBe('');
    expect(token.value).toBe('');

    fireEvent.change(secret, { target: { value: 'validated-secret' } });
    fireEvent.change(token, { target: { value: 'validated-token' } });
    expect(editor.queryByText('Paste both write-only secrets before creating the channel.')).toBeNull();
    fireEvent.click(editor.getByRole('button', { name: 'Create channel' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/channels/line')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/channels/line')[0].body).toMatchObject({
      name: 'Validated OA',
      agent_id: 'agent_kori',
      owner_user_ids: ['Uowner_valid'],
      channel_secret: 'validated-secret',
      channel_access_token: 'validated-token',
    });
  });


  it('demo mode uses local fallback channels and mutations without network writes or secret retention', async () => {
    const daemon = installFakeDaemon();
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<LineChannelsCard />);
    await harness.ready('demo');

    expect(await screen.findByText('Kori Direct OA')).toBeTruthy();
    expect(screen.getByText('Team Group Hub OA')).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/channels/line')).toHaveLength(0);

    const editor = within(screen.getByRole('form', { name: 'Add LINE OA channel' }));
    fillCommonChannelFields(editor, 'Offline Preview OA');
    fireEvent.change(editor.getByLabelText('Bound droplet'), { target: { value: 'agent_kori' } });
    const secret = editor.getByLabelText('Channel secret') as HTMLInputElement;
    const token = editor.getByLabelText('Channel access token') as HTMLInputElement;
    fireEvent.change(secret, { target: { value: 'offline-secret' } });
    fireEvent.change(token, { target: { value: 'offline-token' } });
    fireEvent.click(editor.getByRole('button', { name: 'Create channel' }));

    expect(await screen.findByText('Offline Preview OA')).toBeTruthy();
    expect(secret.value).toBe('');
    expect(token.value).toBe('');
    expect(document.body.textContent).not.toContain('offline-secret');
    expect(daemon.callsTo('POST', '/api/channels/line')).toHaveLength(0);

    const group = screen.getByRole('article', { name: 'Shared LINE group OpenSUI Team Group' });
    const projectSelect = within(group).getByLabelText('Default project for OpenSUI Team Group') as HTMLSelectElement;
    fireEvent.change(projectSelect, { target: { value: 'proj_parity' } });
    await waitFor(() => expect(projectSelect.value).toBe('proj_parity'));
    expect(daemon.callsTo('PATCH', '/api/channels/groups/line_group_team')).toHaveLength(0);
  });

  it('copies the exact webhook URL and displays only vault stored/missing badges', async () => {
    const daemon = installFakeDaemon();
    seedLineData(daemon);
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    await renderLineCard(daemon);

    const dedicated = await screen.findByRole('article', { name: 'LINE OA channel Kori Direct OA' });
    fireEvent.click(within(dedicated).getByRole('button', { name: /Copy webhook URL/ }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('/webhooks/line/line_chan_dedicated'));
    expect(within(dedicated).getByText(/\/webhooks\/line\/line_chan_dedicated/)).toBeTruthy();
    expect(within(dedicated).getByText('Secret stored')).toBeTruthy();
    expect(within(dedicated).getByText('Token stored')).toBeTruthy();
    expect(daemon.data.lineChannels.find((channel) => channel.id === 'line_chan_dedicated')).toMatchObject({ has_channel_secret: true, has_access_token: true });

    const hub = screen.getByRole('article', { name: 'LINE OA channel Team Group Hub OA' });
    const tokenBadge = within(hub).getByLabelText('Vault token: missing');
    expect(tokenBadge.textContent).toBe('Token missing');
    expect(document.body.textContent).not.toContain('channel_secret');
    expect(document.body.textContent).not.toContain('channel_access_token');
  });

  it('rotates a secret through a blank password input without rendering it back', async () => {
    const daemon = installFakeDaemon();
    seedLineData(daemon);
    await renderLineCard(daemon);

    const dedicated = await screen.findByRole('article', { name: 'LINE OA channel Kori Direct OA' });
    fireEvent.click(within(dedicated).getByRole('button', { name: 'Edit' }));
    const editor = within(await screen.findByRole('form', { name: 'Edit LINE OA channel Kori Direct OA' }));
    const secret = editor.getByLabelText(/Channel secret/) as HTMLInputElement;
    const token = editor.getByLabelText(/Channel access token/) as HTMLInputElement;
    expect(secret.value).toBe('');
    expect(token.value).toBe('');
    fireEvent.change(secret, { target: { value: 'rotated-secret' } });
    fireEvent.click(editor.getByRole('button', { name: 'Save channel' }));

    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/channels/line/line_chan_dedicated')).toHaveLength(1));
    const body = daemon.callsTo('PATCH', '/api/channels/line/line_chan_dedicated')[0].body as Record<string, unknown>;
    expect(body.channel_secret).toBe('rotated-secret');
    expect(body).not.toHaveProperty('channel_access_token');
    expect(secret.value).toBe('');
    expect(document.body.textContent).not.toContain('rotated-secret');
    expect(daemon.data.lineChannels.find((channel) => channel.id === 'line_chan_dedicated')).not.toHaveProperty('channel_secret');
  });

  it('updates group project binding, multi-project mode, retention, and per-agent history access', async () => {
    const daemon = installFakeDaemon();
    seedLineData(daemon);
    await renderLineCard(daemon);

    const group = await screen.findByRole('article', { name: 'Shared LINE group OpenSUI Team Group' });
    expect(within(group).getByText('37 deduplicated messages')).toBeTruthy();
    fireEvent.change(within(group).getByLabelText('Default project for OpenSUI Team Group'), { target: { value: 'proj_parity' } });
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/channels/groups/line_group_team').length).toBe(1));
    expect(daemon.callsTo('PATCH', '/api/channels/groups/line_group_team')[0].body).toEqual({ default_project_id: 'proj_parity' });

    fireEvent.click(within(group).getByLabelText('Multi-project group OpenSUI Team Group'));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/channels/groups/line_group_team').length).toBe(2));
    expect(daemon.callsTo('PATCH', '/api/channels/groups/line_group_team')[1].body).toEqual({ multi_project: false });

    fireEvent.click(within(group).getByLabelText('Allow Aqua history access in OpenSUI Team Group'));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/channels/groups/line_group_team').length).toBe(3));
    expect(daemon.callsTo('PATCH', '/api/channels/groups/line_group_team')[2].body).toEqual({
      allowed_agent_ids: ['agent_kori', 'agent_mizu', 'agent_sora', 'agent_aqua'],
    });

    const retention = within(group).getByLabelText('Retention days for OpenSUI Team Group') as HTMLInputElement;
    fireEvent.change(retention, { target: { value: '45' } });
    fireEvent.blur(retention);
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/channels/groups/line_group_team').length).toBe(4));
    expect(daemon.callsTo('PATCH', '/api/channels/groups/line_group_team')[3].body).toEqual({ retention_days: 45 });
  });

  it('expands and searches the deduplicated shared group transcript', async () => {
    const daemon = installFakeDaemon();
    seedLineData(daemon);
    await renderLineCard(daemon);

    const group = await screen.findByRole('article', { name: 'Shared LINE group OpenSUI Team Group' });
    fireEvent.click(within(group).getByRole('button', { name: /Inspect shared transcript/ }));
    expect(await within(group).findByText(/please check whether checkout is ready/)).toBeTruthy();
    expect(within(group).getByText(/production migration notes/)).toBeTruthy();

    fireEvent.change(within(group).getByLabelText('Search shared group messages'), { target: { value: 'checkout rollout' } });
    fireEvent.click(within(group).getByRole('button', { name: 'Search' }));
    await waitFor(() => expect(daemon.calls.some((call) => call.method === 'GET' && call.path.startsWith('/api/channels/groups/line_group_team/messages') && call.path.includes('q=checkout+rollout'))).toBe(true));
    await waitFor(() => expect(within(group).queryByText(/production migration notes/)).toBeNull());
    expect(within(group).getByText('checkout rollout status?')).toBeTruthy();
  });
});
