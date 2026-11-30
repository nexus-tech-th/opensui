import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { ConnectView } from './ConnectView';

let daemon: FakeDaemon;

async function renderLive() {
  const harness = renderWithWorkspace(<ConnectView />);
  await harness.ready('live');
  return harness;
}

const pairingOffer = () => json({
  session_id: 'sess_pair',
  qr_uri: 'opensui://pair?session=sess_pair&psk=PAIRING_SECRET',
  short_code: '0123-4567-89AB',
  sas_fingerprint: 'UNVERIFIED-PRE-HANDSHAKE',
  sas_verified: false,
  expires_at: new Date(Date.now() + 300_000).toISOString(),
}, 201);

beforeEach(() => {
  daemon = installFakeDaemon();
});

describe('companion pairing form', () => {
  it('validates relay URLs with the same rules as the daemon before sending them', async () => {
    daemon.on('POST /api/connect/pair', pairingOffer);
    await renderLive();

    const relay = screen.getByLabelText(/Relay URL/);
    const pairButton = screen.getByRole('button', { name: 'Pair a companion device' }) as HTMLButtonElement;
    fireEvent.change(relay, { target: { value: 'http://relay.example.com' } });
    fireEvent.blur(relay);
    expect(await screen.findByText(/Use wss:\/\/ for remote relays/)).toBeTruthy();
    expect(pairButton.disabled).toBe(true);
    fireEvent.click(pairButton);
    expect(daemon.callsTo('POST', '/api/connect/pair')).toHaveLength(0);

    fireEvent.change(relay, { target: { value: 'ws://127.evil.example.com' } });
    fireEvent.blur(relay);
    expect(await screen.findByText(/Use wss:\/\/ for remote relays/)).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/connect/pair')).toHaveLength(0);

    fireEvent.change(relay, { target: { value: 'wss://relay.example.com' } });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Pair a companion device' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/connect/pair')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/connect/pair')[0].body).toMatchObject({
      device_name: 'My Companion Phone',
      relay_url: 'wss://relay.example.com',
    });
  });

  it('blocks completion on a mismatched code before it reaches the daemon', async () => {
    daemon.on('POST /api/connect/pair', pairingOffer);
    daemon.on('POST /api/connect/pair/complete', () => json({ verified: true }));
    await renderLive();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Pair a companion device' }));
    });
    await screen.findByTestId('pairing-code');

    fireEvent.change(screen.getByLabelText('Code on the paired device'), { target: { value: '999999999999' } });
    expect(await screen.findByText(/The codes differ/)).toBeTruthy();
    expect((screen.getByRole('button', { name: 'Complete pairing' }) as HTMLButtonElement).disabled).toBe(true);
    expect(daemon.callsTo('POST', '/api/connect/pair/complete')).toHaveLength(0);
  });
});

describe('paired device revocation', () => {
  it('requires confirmation and keeps the device paired until the daemon succeeds', async () => {
    const device = {
      device_id: 'dev_phone',
      name: 'Long Companion Phone Name',
      platform: 'ios',
      access_level: 'approve',
      fingerprint: '7F4A-9C2E-31D8',
      revoked: false,
      last_seen_at: null,
    };
    daemon.on('GET /api/connect/devices', () => json([device]));
    daemon.on('POST /api/connect/devices/dev_phone/revoke', () => json({ device_id: 'dev_phone', revoked: true }));
    await renderLive();
    const row = (await screen.findByText('Long Companion Phone Name')).closest('article')!;

    fireEvent.click(within(row).getByRole('button', { name: 'Revoke' }));
    expect(await within(row).findByText(/immediately loses access/)).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/connect/devices/dev_phone/revoke')).toHaveLength(0);

    fireEvent.click(within(row).getByRole('button', { name: 'Cancel' }));
    expect(within(row).queryByText(/immediately loses access/)).toBeNull();
    fireEvent.click(within(row).getByRole('button', { name: 'Revoke' }));
    await act(async () => {
      fireEvent.click(within(row).getByRole('button', { name: 'Revoke device' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/connect/devices/dev_phone/revoke')).toHaveLength(1));
    expect(await within(row).findByText('revoked')).toBeTruthy();
    expect(within(row).queryByRole('button', { name: 'Revoke' })).toBeNull();
  });
});
