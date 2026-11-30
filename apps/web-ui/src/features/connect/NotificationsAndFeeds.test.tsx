import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import type { IcsFeedTokenDto, NotificationWebhookDto, NotificationWebhookKind } from '../../types/protocol';
import { ConnectView } from './ConnectView';

let daemon: FakeDaemon;
let clipboardText: string[];

async function renderLive(ui: React.ReactNode) {
  const harness = renderWithWorkspace(ui);
  await harness.ready('live');
  return harness;
}

beforeEach(() => {
  daemon = installFakeDaemon();
  clipboardText = [];
  Object.defineProperty(window.navigator, 'clipboard', {
    configurable: true,
    value: { writeText: vi.fn(async (value: string) => { clipboardText.push(value); }) },
  });
});

function installWebhooks() {
  let webhooks: NotificationWebhookDto[] = [
    { id: 'hook_existing', kind: 'telegram', label: 'Phone alerts', enabled: true, created_at: '2026-11-28T09:00:00.000Z' },
  ];
  daemon.on('GET /api/notifications/webhooks', () => json({ webhooks }));
  daemon.on('POST /api/notifications/webhooks', (call) => {
    const body = call.body as { kind: NotificationWebhookKind; label: string; enabled?: boolean };
    const created = { id: 'hook_new', kind: body.kind, label: body.label, enabled: body.enabled ?? true, created_at: '2026-11-28T10:00:00.000Z' };
    webhooks = [created, ...webhooks];
    return json(created, 201);
  });
  daemon.on('DELETE /api/notifications/webhooks/hook_existing', () => {
    webhooks = webhooks.filter((hook) => hook.id !== 'hook_existing');
    return json({ deleted: true });
  });
  return {
    webhookCount: () => webhooks.length,
  };
}

function installIcsTokens() {
  const rawToken = 'ics_test_secret_token';
  let tokens: IcsFeedTokenDto[] = [
    { id: '0123456789abcdef', agent_id: 'live_agent', label: 'Evening digest', created_at: '2026-11-28T09:00:00.000Z', revoked_at: null },
  ];
  daemon.on('GET /api/routines/tokens', () => json({ tokens }));
  daemon.on('POST /api/routines/tokens', (call) => {
    const body = call.body as { agent_id?: string; label?: string };
    const created: IcsFeedTokenDto = {
      id: 'abcdef0123456789',
      token: rawToken,
      agent_id: body.agent_id ?? 'live_agent',
      label: body.label ?? 'calendar feed',
      created_at: '2026-11-28T10:00:00.000Z',
      feed_path: `/routines/${rawToken}.ics`,
    };
    tokens = [{ ...created, token: undefined, feed_path: undefined }, ...tokens];
    return json(created, 201);
  });
  daemon.on('DELETE /api/routines/tokens/abcdef0123456789', () => {
    tokens = tokens.map((token) => token.id === 'abcdef0123456789' ? { ...token, revoked: true, revoked_at: '2026-11-28T10:10:00.000Z' } : token);
    return json({ revoked: true });
  });
  return { rawToken };
}


describe('connect section priority tabs', () => {
  it('puts companion pairing first and moves remote SSH servers behind the second tab', async () => {
    await renderLive(<ConnectView />);
    const tablist = screen.getByRole('tablist', { name: 'Connect sections' });
    expect(screen.getByRole('tab', { name: 'Companion devices' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByRole('heading', { name: 'Pair a companion device' })).toBeTruthy();
    expect(screen.getByText('Paired devices')).toBeTruthy();
    expect(screen.getByText('Sandbox & trust tier')).toBeTruthy();
    expect(screen.queryByRole('heading', { name: 'Remote SSH servers' })).toBeNull();

    fireEvent.keyDown(tablist, { key: 'ArrowRight' });
    expect(screen.getByRole('tab', { name: 'Remote SSH servers' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByRole('heading', { name: 'Remote SSH servers' })).toBeTruthy();
    expect(screen.queryByRole('heading', { name: 'Pair a companion device' })).toBeNull();

    fireEvent.keyDown(tablist, { key: 'ArrowLeft' });
    expect(screen.getByRole('tab', { name: 'Companion devices' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByRole('heading', { name: 'Pair a companion device' })).toBeTruthy();
  });
});

describe('notification webhooks manager', () => {
  it('creates through a masked uncontrolled input that is cleared immediately, lists, and deletes', async () => {
    installWebhooks();
    await renderLive(<ConnectView />);
    await screen.findByText('Phone alerts');

    fireEvent.change(screen.getByLabelText('Label'), { target: { value: 'Ops Slack' } });
    fireEvent.change(screen.getByLabelText('Kind'), { target: { value: 'slack' } });
    const urlInput = screen.getByLabelText('Webhook URL') as HTMLInputElement;
    expect(urlInput.type).toBe('password');
    fireEvent.change(urlInput, { target: { value: 'https://hooks.example/secret-webhook' } });

    act(() => {
      fireEvent.click(screen.getByRole('button', { name: 'Add webhook' }));
    });
    expect(urlInput.value).toBe('');
    await waitFor(() => expect(daemon.callsTo('POST', '/api/notifications/webhooks')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/notifications/webhooks')[0].body).toEqual({
      kind: 'slack',
      label: 'Ops Slack',
      url: 'https://hooks.example/secret-webhook',
      enabled: true,
    });
    await screen.findByText('Ops Slack');
    expect(document.body.textContent).not.toContain('https://hooks.example/secret-webhook');

    await act(async () => {
      fireEvent.click(within(screen.getByText('Phone alerts').closest('article')!).getByRole('button', { name: 'Delete' }));
    });
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/notifications/webhooks/hook_existing')).toHaveLength(1));
    await waitFor(() => expect(screen.queryByText('Phone alerts')).toBeNull());
  });
});

describe('private ICS calendar feed tokens', () => {
  it('shows the minted feed URL once, lists fingerprints without raw tokens, and revokes by id', async () => {
    const { rawToken } = installIcsTokens();
    await renderLive(<ConnectView />);
    await screen.findByText('Evening digest');
    expect(document.body.textContent).not.toContain(rawToken);
    expect(screen.getByText('012345…cdef')).toBeTruthy();

    fireEvent.change(screen.getByLabelText('Feed label'), { target: { value: 'Phone calendar' } });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Mint feed token' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/routines/tokens')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/routines/tokens')[0].body).toEqual({ agent_id: 'live_agent', label: 'Phone calendar' });

    const oneTime = await screen.findByTestId('one-time-ics-url');
    expect(oneTime.textContent).toContain(`/routines/${rawToken}.ics`);
    expect(screen.getByText(/shown exactly once/)).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Copy feed URL' }));
    });
    expect(clipboardText.some((value) => value.includes(rawToken))).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: 'Done — hide URL' }));
    expect(screen.queryByTestId('one-time-ics-url')).toBeNull();
    expect(document.body.textContent).not.toContain(rawToken);
    expect(screen.getByText('abcdef…6789')).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getAllByRole('button', { name: 'Revoke' })[0]);
    });
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/routines/tokens/abcdef0123456789')).toHaveLength(1));
    expect(daemon.calls.some((call) => call.path.includes(rawToken))).toBe(false);
  });

  it('distinguishes future expiry from expired unrevoked ICS tokens honestly', async () => {
    const futureIso = new Date(Date.now() + 3 * 24 * 60 * 60 * 1000).toISOString();
    const pastIso = new Date(Date.now() - 2 * 60 * 60 * 1000).toISOString();
    daemon.on('GET /api/routines/tokens', () => json({
      tokens: [
        { id: '1111222233334444', agent_id: 'live_agent', label: 'Upcoming feed', created_at: '2026-11-28T09:00:00.000Z', expires_at: futureIso, revoked_at: null },
        { id: '5555666677778888', agent_id: 'live_agent', label: 'Old feed', created_at: '2026-11-27T09:00:00.000Z', expires_at: pastIso, revoked_at: null },
      ],
    }));
    await renderLive(<ConnectView />);
    const upcomingCard = (await screen.findByText('Upcoming feed')).closest('article')!;
    const oldCard = screen.getByText('Old feed').closest('article')!;
    expect(within(upcomingCard).getByText('active')).toBeTruthy();
    expect(within(upcomingCard).getByText(/expires in 3d/)).toBeTruthy();
    expect(within(oldCard).getByText('expired')).toBeTruthy();
    expect(within(oldCard).getByText(/expired 2h ago/)).toBeTruthy();
  });
});
