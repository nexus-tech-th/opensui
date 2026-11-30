import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { ConnectView } from './ConnectView';

let daemon: FakeDaemon;

async function renderConnect(mode: 'live' | 'demo' = 'live') {
  const harness = renderWithWorkspace(<ConnectView />);
  await harness.ready(mode);
  return harness;
}

const pairingOffer = (expiresInMs = 300_000) => json({
  session_id: 'sess_pair',
  qr_uri: 'opensui://pair?session=sess_pair&psk=PAIRING_SECRET',
  short_code: '0123-4567-89AB',
  sas_fingerprint: 'UNVERIFIED-PRE-HANDSHAKE',
  sas_verified: false,
  expires_at: new Date(Date.now() + expiresInMs).toISOString(),
}, 201);

beforeEach(() => {
  daemon = installFakeDaemon();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('companion pairing form', () => {
  it('validates relay URLs with the same rules as the daemon before sending them', async () => {
    daemon.on('POST /api/connect/pair', () => pairingOffer());
    await renderConnect();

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

  it('shows an honest waiting state and never offers browser completion', async () => {
    daemon.on('POST /api/connect/pair', () => pairingOffer());
    await renderConnect();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Pair a companion device' }));
    });

    expect(await screen.findByTestId('pairing-code')).toBeTruthy();
    expect(screen.getByRole('img', { name: /pairing QR code/ })).toBeTruthy();
    expect(screen.getByText(/Waiting for a daemon-verified handshake/)).toBeTruthy();
    expect(screen.getByText(/Scan the QR with the OpenSUI companion app/)).toBeTruthy();
    expect(screen.getByText(/appears under Paired devices/)).toBeTruthy();
    expect(screen.queryByLabelText('Code on the paired device')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Complete pairing' })).toBeNull();
    expect(screen.queryByText(/Codes match/)).toBeNull();
    expect(daemon.callsTo('POST', '/api/connect/pair/complete')).toHaveLength(0);
  });

  it('refreshes devices, highlights a new enrolment with its SAS, announces it, and drops the QR', async () => {
    daemon.on('POST /api/connect/pair', () => pairingOffer());
    const harness = await renderConnect();
    vi.useFakeTimers();
    const initialDeviceReads = daemon.callsTo('GET', '/api/connect/devices').length;

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Pair a companion device' }));
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(daemon.callsTo('GET', '/api/connect/devices').length).toBe(initialDeviceReads + 1);
    expect(screen.queryByText('Pocket Phone')).toBeNull();

    daemon.data.devices = [{
      device_id: 'dev_new_noise',
      name: 'Pocket Phone',
      platform: 'android',
      access_level: 'task-delegate',
      fingerprint: 'dev:noise-key-fingerprint',
      paired_via: 'remote-noise-xxpsk3',
      sas_fingerprint: 'AAAA-BBBB-CCCC',
      last_seen_at: new Date().toISOString(),
      revoked: false,
    }];
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3_000);
    });

    expect(screen.getByText('Pocket Phone')).toBeTruthy();
    expect(harness.value().state.activePairing).toBeNull();
    expect(screen.getByText('AAAA-BBBB-CCCC')).toBeTruthy();
    expect(screen.getByText('Newly enrolled — compare before trusting')).toBeTruthy();
    expect(screen.getByText('New — compare')).toBeTruthy();
    expect(document.querySelector('[data-newly-paired="true"]')?.textContent).toContain('Pocket Phone');
    expect(harness.value().state.notices.some((notice) => notice.message.includes('Pocket Phone appeared in Paired devices'))).toBe(true);
    expect(screen.queryByRole('img', { name: /pairing QR code/ })).toBeNull();
    expect(daemon.callsTo('POST', '/api/connect/pair/complete')).toHaveLength(0);
  });

  it('polls at a bounded cadence and stops when the session expires', async () => {
    daemon.on('POST /api/connect/pair', () => pairingOffer(4_000));
    const harness = await renderConnect();
    vi.useFakeTimers();
    const initialDeviceReads = daemon.callsTo('GET', '/api/connect/devices').length;

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Pair a companion device' }));
      await vi.advanceTimersByTimeAsync(0);
    });
    const afterFirstPoll = daemon.callsTo('GET', '/api/connect/devices').length;
    expect(afterFirstPoll).toBe(initialDeviceReads + 1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(3_000);
    });
    expect(daemon.callsTo('GET', '/api/connect/devices').length).toBe(afterFirstPoll + 1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_500);
    });
    expect(harness.value().state.activePairing).toBeNull();
    const stoppedAt = daemon.callsTo('GET', '/api/connect/devices').length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(9_000);
    });
    expect(daemon.callsTo('GET', '/api/connect/devices').length).toBe(stoppedAt);
  });

  it('stops polling when the connect page unmounts', async () => {
    daemon.on('POST /api/connect/pair', () => pairingOffer());
    const harness = await renderConnect();
    vi.useFakeTimers();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Pair a companion device' }));
      await vi.advanceTimersByTimeAsync(0);
    });
    const readsBeforeUnmount = daemon.callsTo('GET', '/api/connect/devices').length;

    harness.view.unmount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(9_000);
    });
    expect(daemon.callsTo('GET', '/api/connect/devices').length).toBe(readsBeforeUnmount);
  });

  it('says plainly when a local TOFU device has no Noise SAS', async () => {
    daemon.data.devices = [{
      device_id: 'dev_tofu',
      name: 'Operator Console',
      platform: 'linux',
      access_level: 'read-only',
      fingerprint: 'dev:local-tofu-key',
      paired_via: 'local-tofu',
      sas_fingerprint: null,
      last_seen_at: null,
      revoked: false,
    }];
    await renderConnect();

    expect(await screen.findByText('Local TOFU pairing — no Noise SAS exists for this device.')).toBeTruthy();
    expect(screen.queryByText(/verified by Noise/i)).toBeNull();
  });

  it('keeps the offline demo honest while simulating a device appearing', async () => {
    daemon.setOffline(true);
    const harness = await renderConnect('demo');
    vi.useFakeTimers();
    fireEvent.change(screen.getByLabelText('Device name'), { target: { value: 'Pocket Demo Phone' } });

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Pair a companion device' }));
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByText(/Waiting for a daemon-verified handshake/)).toBeTruthy();
    expect(screen.queryByLabelText('Code on the paired device')).toBeNull();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_700);
    });
    expect(screen.getByText('Pocket Demo Phone')).toBeTruthy();
    expect(screen.getByText('Newly enrolled — compare before trusting')).toBeTruthy();
    expect(harness.value().state.activePairing).toBeNull();
    expect(screen.getByText(/DEMO SAS/)).toBeTruthy();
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
    await renderConnect();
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
