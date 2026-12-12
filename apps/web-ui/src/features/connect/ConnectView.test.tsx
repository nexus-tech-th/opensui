import { useState } from 'react';
import { act, cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { attention, FakeSocket, installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import type { AttentionItem, ConnectDeviceDto } from '../../types/protocol';
import { ConnectView } from './ConnectView';

let daemon: FakeDaemon;

async function renderConnect(mode: 'live' | 'demo' = 'live', ui = <ConnectView />) {
  const harness = renderWithWorkspace(ui);
  await harness.ready(mode);
  if (mode === 'live') {
    await waitFor(() => {
      expect(FakeSocket.instances.length).toBeGreaterThan(0);
      expect(screen.queryByLabelText('Loading remote access')).toBeNull();
    });
  }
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

function pairingAttention(overrides: Partial<AttentionItem> = {}): AttentionItem {
  const createdAt = overrides.created_at ?? new Date().toISOString();
  return attention({
    id: 'att_pairing',
    kind: 'DEVICE_PAIRING',
    thread_id: null,
    title: 'Approve remote device pairing',
    summary: 'Remote device `Pocket Phone` (dev_approved) requests scopes task-delegate, read-only. Compare SAS `AAAA-BBBB-CCCC` on both devices before approving.',
    options: ['Approve pairing', 'Reject pairing'],
    context: {
      type: 'device_pairing',
      pairing_session_id: 'sess_pair',
      device_id: 'dev_approved',
      device_label: 'Pocket Phone',
      platform: 'android',
      requested_scopes: ['read-only', 'task-delegate'],
      sas: 'AAAA-BBBB-CCCC',
      expires_at: new Date(Date.parse(createdAt) + 90_000).toISOString(),
    },
    created_at: createdAt,
    ...overrides,
  });
}

function device(overrides: Partial<ConnectDeviceDto> = {}): ConnectDeviceDto {
  return {
    device_id: 'dev_approved',
    name: 'Pocket Phone',
    platform: 'android',
    access_level: 'task-delegate',
    fingerprint: 'noise:key-fingerprint',
    last_seen_at: new Date().toISOString(),
    trust_state: 'trusted',
    revoked: false,
    ...overrides,
  };
}

async function flushMicrotasks(rounds = 12) {
  for (let index = 0; index < rounds; index += 1) {
    await Promise.resolve();
  }
}

async function flushTimers(ms = 0) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
    await flushMicrotasks();
  });
}

async function startPairing() {
  await act(async () => {
    fireEvent.click(screen.getByRole('button', { name: /Pair a companion device|Start a new pairing session/ }));
    await flushMicrotasks();
  });
}

beforeEach(() => {
  daemon = installFakeDaemon();
  daemon.data.attention = [];
  daemon.on('POST /api/connect/pair', () => pairingOffer());
});

afterEach(() => {
  cleanup();
  vi.clearAllTimers();
  vi.useRealTimers();
});

describe('honest companion pairing', () => {
  it('validates relay URLs before creating a session', async () => {
    await renderConnect();
    const relay = screen.getByLabelText(/Relay URL/);
    fireEvent.change(relay, { target: { value: 'http://relay.example.com' } });
    fireEvent.blur(relay);
    expect(await screen.findByText(/Use wss:\/\/ for remote relays/)).toBeTruthy();
    expect((screen.getByRole('button', { name: 'Pair a companion device' }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: 'Pair a companion device' }));
    expect(daemon.callsTo('POST', '/api/connect/pair')).toHaveLength(0);
  });

  it('tells the real waiting story and keeps the short code and pre-handshake SAS out of the DOM', async () => {
    await renderConnect();
    await startPairing();
    expect(await screen.findByRole('img', { name: /pairing QR code/ })).toBeTruthy();
    expect(screen.getByText('Scan with the companion app')).toBeTruthy();
    expect(screen.getByText(/Scan the QR with the OpenSUI companion app/)).toBeTruthy();
    expect(screen.getByText(/Compare the safety code \(SAS\) on the phone with the one shown in the request/)).toBeTruthy();
    expect(screen.getByText(/about 90 seconds/)).toBeTruthy();
    expect(screen.getByText(/After approval, the phone appears under Paired devices/)).toBeTruthy();
    expect(screen.queryByTestId('pairing-code')).toBeNull();
    expect(screen.queryByText(/Can’t scan\? Type this code/)).toBeNull();
    expect(screen.queryByRole('button', { name: 'Copy pairing code' })).toBeNull();
    expect(document.body.innerHTML).not.toContain('0123-4567-89AB');
    expect(document.body.innerHTML).not.toContain('UNVERIFIED-PRE-HANDSHAKE');
    expect(document.body.innerHTML).not.toMatch(/psk=|PAIRING_SECRET|opensui:\/\//);
    expect(screen.queryByText(/compare its reported fingerprint or SAS there/i)).toBeNull();
  });

  it('takes a fresh devices baseline immediately before creating the offer', async () => {
    await renderConnect();
    const before = daemon.callsTo('GET', '/api/connect/devices').length;
    await startPairing();
    await waitFor(() => expect(daemon.callsTo('POST', '/api/connect/pair')).toHaveLength(1));
    const reads = daemon.callsTo('GET', '/api/connect/devices').length;
    const pairIndex = daemon.calls.findIndex((call) => call.method === 'POST' && call.path === '/api/connect/pair');
    expect(reads).toBeGreaterThan(before);
    const priorReads = daemon.calls.slice(0, pairIndex).map((call) => `${call.method} ${call.path}`);
    const latestDevicesRead = priorReads.lastIndexOf('GET /api/connect/devices');
    expect(latestDevicesRead).toBeGreaterThanOrEqual(0);
    expect(pairIndex - latestDevicesRead).toBeLessThanOrEqual(3);
  });

  it('shows inline approval with a guarded button and sends the exact resolve bytes', async () => {
    daemon.data.attention = [pairingAttention()];
    await renderConnect();
    const approve = await screen.findByRole('button', { name: 'Approve pairing' });
    const describedBy = approve.getAttribute('aria-describedby');
    expect(describedBy).toBeTruthy();
    expect(document.getElementById(describedBy!)?.textContent).toContain('Approve only if the code on your phone matches exactly');
    expect(approve.className).toContain('outline-button');
    expect(approve.className).not.toContain('cute-button');
    expect(screen.getByText('The phone requests pairing access.')).toBeTruthy();
    expect(screen.getByText('Name the phone reports')).toBeTruthy();
    expect(screen.getByText('Safety code from OpenSUI')).toBeTruthy();
    expect(screen.getByText('AAAA-BBBB-CCCC')).toBeTruthy();
    await act(async () => {
      fireEvent.click(approve);
      await Promise.resolve();
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/attention/att_pairing/resolve')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/attention/att_pairing/resolve')[0].rawBody).toBe('{"choice":"Approve pairing"}');
  });

  it('counts down the 90 second approval window, expires, and dismisses as a rejection', async () => {
    const harness = await renderConnect();
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-12-01T12:00:00.000Z'));
    const item = pairingAttention({ created_at: new Date(Date.now() - 89_000).toISOString() });
    daemon.data.attention = [item];
    await act(async () => {
      FakeSocket.latest().emit({ type: 'attention_raised', item });
    });
    expect(screen.getByText(/About 0:01 left/)).toBeTruthy();
    await flushTimers(1_000);
    expect(screen.getByText('The daemon stopped waiting and rejected this pairing; start a new session to try again')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Approve pairing' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Reject pairing' })).toBeNull();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
      await flushMicrotasks();
    });
    await flushTimers();
    expect(harness.value().state.attention).toHaveLength(0);
    expect(daemon.callsTo('POST', '/api/attention/att_pairing/resolve')).toHaveLength(1);
    expect(daemon.callsTo('POST', '/api/attention/att_pairing/resolve')[0].rawBody).toBe('{"choice":"Reject pairing"}');
  });

  it('binds only the approved device id: unrelated new devices do not end the session', async () => {
    daemon.data.attention = [pairingAttention()];
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    expect(harness.value().state.activePairing).not.toBeNull();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Approve pairing' }));
      await flushMicrotasks();
    });
    expect(harness.value().state.activePairing?.approvedDeviceId).toBeNull();
    const approvedItem = daemon.data.attention.find((item) => item.id === 'att_pairing')!;
    await act(async () => {
      FakeSocket.latest().emit({
        type: 'attention_resolved',
        attention_id: approvedItem.id,
        item: {
          ...approvedItem,
          resolved_at: new Date().toISOString(),
          resolution_payload: { choice: 'Approve pairing', approved: true, enrolled: true, reason: 'device enrollment committed' },
        },
      });
    });
    expect(harness.value().state.activePairing?.approvedDeviceId).toBe('dev_approved');

    daemon.data.devices = [device({ device_id: 'dev_unrelated', name: 'Someone Else' })];
    await flushTimers(3_100);
    expect(screen.getByText('Someone Else')).toBeTruthy();
    expect(harness.value().state.activePairing).not.toBeNull();
    expect(screen.getByRole('img', { name: /pairing QR code/ })).toBeTruthy();
    expect(screen.queryByText('Just paired')).toBeNull();

    daemon.data.devices = [...daemon.data.devices, device()];
    await flushTimers(3_100);
    expect(harness.value().state.activePairing).toBeNull();
    expect(screen.queryByRole('img', { name: /pairing QR code/ })).toBeNull();
    const row = screen.getByText('Pocket Phone').closest('article')!;
    expect(within(row).getByText('Just paired')).toBeTruthy();
    expect(within(row).getByText('noise:key-fingerprint')).toBeTruthy();
    expect(within(row).getByText(/fingerprint audit aid/)).toBeTruthy();
    expect(within(row).getByRole('button', { name: 'Revoke' })).toBeTruthy();
    expect(harness.value().state.notices.filter((notice) => notice.message.startsWith('Device paired:'))).toHaveLength(1);
  });

  it('does not bind a device when the daemon summary cannot be parsed exactly', async () => {
    daemon.data.attention = [pairingAttention({ kind: 'SECRET_REQUEST', context: null, summary: 'Remote device Pocket Phone (dev_approved) requests approval.' })];
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    expect(screen.getByText('The details of this request look malformed. Reject it unless you started this pairing.')).toBeTruthy();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Approve pairing' }));
      await flushMicrotasks();
    });
    expect(harness.value().state.activePairing?.approvedDeviceId).toBeNull();
    daemon.data.devices = [device()];
    await flushTimers(3_100);
    expect(harness.value().state.activePairing).not.toBeNull();
    expect(screen.queryByText('Just paired')).toBeNull();
  });

  it('does not settle session B when the user approves stale session A', async () => {
    daemon.data.attention = [pairingAttention({
      id: 'att_pairing_a',
      context: {
        type: 'device_pairing',
        pairing_session_id: 'sess_a',
        device_id: 'dev_a',
        device_label: 'Old Phone',
        platform: 'android',
        requested_scopes: ['read-only'],
        sas: 'AAAA-BBBB-CCCC',
        expires_at: new Date(Date.now() + 90_000).toISOString(),
      },
    })];
    const harness = await renderConnect();
    vi.useFakeTimers();
    daemon.on('POST /api/connect/pair', () => pairingOffer());
    await startPairing();
    await flushTimers();
    expect(harness.value().state.activePairing?.offer.session_id).toBe('sess_pair');

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Approve pairing' }));
      await flushMicrotasks();
    });
    expect(harness.value().state.activePairing?.approvedDeviceId).toBeNull();
    daemon.data.devices = [device({ device_id: 'dev_a', name: 'Old Phone' })];
    await flushTimers(3_100);
    expect(harness.value().state.activePairing).not.toBeNull();
    expect(screen.getByRole('img', { name: /pairing QR code/ })).toBeTruthy();
    expect(screen.queryByText('Just paired')).toBeNull();
  });

  it('settles the originating session when another browser approves it', async () => {
    const item = pairingAttention();
    daemon.data.attention = [item];
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    const resolved = {
      ...item,
      resolved_at: new Date().toISOString(),
      resolution_payload: { choice: 'Approve pairing', approved: true, enrolled: true, reason: 'device enrollment committed' },
    };
    await act(async () => {
      FakeSocket.latest().emit({ type: 'attention_resolved', attention_id: item.id, item: resolved });
    });
    expect(harness.value().state.activePairing?.approvedDeviceId).toBe('dev_approved');
    daemon.data.devices = [device()];
    await flushTimers(3_100);
    expect(harness.value().state.activePairing).toBeNull();
    expect(screen.queryByRole('img', { name: /pairing QR code/ })).toBeNull();
    expect(screen.getByText('Just paired')).toBeTruthy();
  });

  it('does not show pairing success for a pending or incomplete device row', async () => {
    const item = pairingAttention();
    daemon.data.attention = [item];
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    await act(async () => {
      FakeSocket.latest().emit({
        type: 'attention_resolved',
        attention_id: item.id,
        item: {
          ...item,
          resolved_at: new Date().toISOString(),
          resolution_payload: { choice: 'Approve pairing', approved: true, enrolled: true, reason: 'device enrollment committed' },
        },
      });
    });
    daemon.data.devices = [device({ trust_state: 'pending' })];
    await flushTimers(3_100);
    expect(harness.value().state.activePairing).not.toBeNull();
    expect(screen.queryByText('Just paired')).toBeNull();
    daemon.data.devices = [device({ trust_state: 'trusted' })];
    await flushTimers(3_100);
    expect(harness.value().state.activePairing).toBeNull();
    expect(screen.getByText('Just paired')).toBeTruthy();
  });

  it('shows the honest disconnected outcome instead of pairing success', async () => {
    const item = pairingAttention();
    daemon.data.attention = [item];
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    const resolved = {
      ...item,
      resolved_at: new Date().toISOString(),
      resolution_payload: { approved: true, enrolled: false, reason: 'the phone disconnected before pairing finished' },
    };
    await act(async () => {
      FakeSocket.latest().emit({ type: 'attention_resolved', attention_id: item.id, item: resolved });
    });
    expect(harness.value().state.activePairing).toBeNull();
    expect(harness.value().state.pairingEnd?.reason).toBe('disconnected');
    expect(screen.getByText('Approved, but the phone disconnected before pairing finished. Start a new pairing session.')).toBeTruthy();
    expect(screen.queryByText('Just paired')).toBeNull();
  });

  it.each([
    ['rejected', { choice: 'Reject pairing' }, 'Pairing was rejected. Start a new pairing session to try again.'],
    ['expired', { expired: true, approved: false }, 'That pairing session expired'],
    ['sibling-ended', { approved: false, reason: 'this pairing session already ended' }, 'That pairing session expired'],
  ])('ends the originating QR for a cross-browser %s resolution', async (_name, resolution_payload, copy) => {
    const item = pairingAttention();
    daemon.data.attention = [item];
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    await act(async () => {
      FakeSocket.latest().emit({ type: 'attention_resolved', attention_id: item.id, item: { ...item, resolved_at: new Date().toISOString(), resolution_payload } });
    });
    expect(harness.value().state.activePairing).toBeNull();
    expect(screen.getByText(copy)).toBeTruthy();
    expect(screen.queryByRole('img', { name: /pairing QR code/ })).toBeNull();
  });

  it('settles an inbox-approved pairing while Connect is unmounted', async () => {
    daemon.data.attention = [pairingAttention()];
    let setConnectMounted: (mounted: boolean) => void = () => undefined;
    function ToggleableConnect() {
      const [mounted, setMounted] = useState(true);
      setConnectMounted = setMounted;
      return mounted ? <ConnectView /> : null;
    }
    const harness = await renderConnect('live', <ToggleableConnect />);
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Approve pairing' }));
      await flushMicrotasks();
    });
    expect(harness.value().state.activePairing?.approvedDeviceId).toBeNull();
    const approvedItem = daemon.data.attention.find((item) => item.id === 'att_pairing')!;
    await act(async () => {
      FakeSocket.latest().emit({
        type: 'attention_resolved',
        attention_id: approvedItem.id,
        item: {
          ...approvedItem,
          resolved_at: new Date().toISOString(),
          resolution_payload: { choice: 'Approve pairing', approved: true, enrolled: true, reason: 'device enrollment committed' },
        },
      });
    });
    expect(harness.value().state.activePairing?.approvedDeviceId).toBe('dev_approved');
    act(() => setConnectMounted(false));
    daemon.data.devices = [device()];
    await flushTimers(3_100);
    expect(harness.value().state.activePairing).toBeNull();
    expect(harness.value().state.pairingEnd?.reason).toBe('paired');
    expect(harness.value().state.pairingEnd?.deviceId).toBe('dev_approved');
  });

  it('uses the exact too-late copy when the daemon already expired the approval', async () => {
    daemon.data.attention = [pairingAttention()];
    daemon.on('POST /api/attention/att_pairing/resolve', () => json({ error: 'already resolved' }, 409));
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Approve pairing' }));
      await flushMicrotasks();
    });
    await flushTimers();
    expect(harness.value().state.activePairing?.approvedDeviceId).toBeNull();
    expect(harness.value().state.notices.some((notice) => notice.message === 'Too late: OpenSUI already stopped waiting for this pairing')).toBe(true);
  });

  it.each([401, 403])('stops polling on %i and reports auth failure centrally at most once', async (status) => {
    const harness = await renderConnect();
    vi.useFakeTimers();
    let deny = false;
    daemon.on('GET /api/connect/devices', () => deny ? json({ error: 'locked' }, status) : json(daemon.data.devices));
    await startPairing();
    await flushTimers();
    expect(harness.value().state.activePairing).not.toBeNull();
    deny = true;
    const agentReads = daemon.callsTo('GET', '/api/agents').length;
    await flushTimers(3_000);
    expect(screen.getByText(/Paired devices could not be refreshed — sign in again/)).toBeTruthy();
    const expectedAgentReads = agentReads + (status === 401 ? 1 : 0);
    expect(daemon.callsTo('GET', '/api/agents')).toHaveLength(expectedAgentReads);
    const deviceReads = daemon.callsTo('GET', '/api/connect/devices').length;
    await flushTimers(12_000);
    expect(daemon.callsTo('GET', '/api/connect/devices')).toHaveLength(deviceReads);
    expect(screen.getByRole('button', { name: 'Retry' })).toBeTruthy();
  });

  it('backs off device polling and stops after five consecutive failures with a retry control', async () => {
    await renderConnect();
    vi.useFakeTimers();
    let fail = false;
    const failureTimes: number[] = [];
    daemon.on('GET /api/connect/devices', () => {
      if (!fail) return json(daemon.data.devices);
      failureTimes.push(Date.now());
      return json({ error: 'daemon busy' }, 500);
    });
    await startPairing();
    await flushTimers();
    fail = true;
    await flushTimers(70_000);
    expect(failureTimes).toHaveLength(5);
    expect(failureTimes.slice(1).map((time, index) => time - failureTimes[index])).toEqual([3_000, 6_000, 12_000, 30_000]);
    expect(screen.getByText(/after several tries/)).toBeTruthy();
    const callsWhenStopped = daemon.callsTo('GET', '/api/connect/devices').length;
    await flushTimers(60_000);
    expect(daemon.callsTo('GET', '/api/connect/devices')).toHaveLength(callsWhenStopped);
    expect(screen.getByRole('button', { name: 'Retry' })).toBeTruthy();
  });

  it('expires pairing material in workspace state while the Connect view is unmounted and reconciles on remount', async () => {
    let setVisible: ((visible: boolean) => void) | null = null;
    function SometimesConnect() {
      const [visible, set] = useState(true);
      setVisible = set;
      return visible ? <ConnectView /> : null;
    }
    daemon.on('POST /api/connect/pair', () => pairingOffer(4_000));
    const harness = await renderConnect('live', <SometimesConnect />);
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    expect(harness.value().state.activePairing).not.toBeNull();
    act(() => setVisible?.(false));
    await flushTimers(4_100);
    expect(harness.value().state.activePairing).toBeNull();
    expect(harness.value().state.pairingEnd?.reason).toBe('expired');
    act(() => setVisible?.(true));
    expect(screen.getByText('That pairing session expired')).toBeTruthy();
    expect(screen.queryByRole('img', { name: /pairing QR code/ })).toBeNull();
    expect(harness.value().state.notices.filter((notice) => notice.message.startsWith('Pairing session expired'))).toHaveLength(1);
  });

  it('Stop pairing durably cancels the live session, clears the QR, and stops polling', async () => {
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Stop pairing' }));
      await flushMicrotasks();
    });
    await flushTimers();
    expect(daemon.callsTo('POST', '/api/connect/pairing/sess_pair/cancel')).toHaveLength(1);
    expect(harness.value().state.activePairing).toBeNull();
    expect(harness.value().state.pairingEnd?.reason).toBe('cancelled');
    expect(screen.queryByRole('img', { name: /pairing QR code/ })).toBeNull();
    expect(screen.getByText('Pairing cancelled')).toBeTruthy();
    expect(screen.getByText('The daemon invalidated this session. That QR and short code can no longer be used.')).toBeTruthy();
    expect(harness.value().state.notices.some((notice) => notice.message === 'Pairing cancelled. That QR and short code can no longer be used.')).toBe(true);
    const reads = daemon.callsTo('GET', '/api/connect/devices').length;
    await flushTimers(10_000);
    expect(daemon.callsTo('GET', '/api/connect/devices')).toHaveLength(reads);
  });

  it('Stop pairing in the offline demo stays local and says so', async () => {
    daemon.setOffline(true);
    const harness = await renderConnect('demo');
    await startPairing();
    const cancelCalls = daemon.callsTo('POST', '/api/connect/pairing/sess_pair/cancel').length;
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Stop pairing' }));
      await flushMicrotasks();
    });
    expect(daemon.callsTo('POST', '/api/connect/pairing/sess_pair/cancel')).toHaveLength(cancelCalls);
    expect(harness.value().state.pairingEnd?.reason).toBe('stopped');
    expect(screen.getByText('Pairing stopped locally')).toBeTruthy();
    expect(screen.getByText('Offline demo pairing was cleared locally. No daemon session or real key material existed.')).toBeTruthy();
    expect(harness.value().state.notices.some((notice) => notice.message === 'Offline demo pairing stopped locally. No daemon session or real key material exists.')).toBe(true);
  });

  it('shows device provenance subtly and labels legacy provenance as unknown', async () => {
    const enrolledAt = new Date().toISOString();
    daemon.data.devices = [
      device({ paired_via: 'remote-noise-xxpsk3', enrolled_at: enrolledAt, pairing_session_id: 'sess_pair' }),
      device({ device_id: 'dev_legacy', name: 'Legacy Phone', fingerprint: 'legacy-fingerprint', paired_via: null, enrolled_at: null, pairing_session_id: null }),
    ];
    await renderConnect();
    expect(await screen.findByText('via relay QR')).toBeTruthy();
    expect(screen.getByText(/paired .*ago|paired just now/)).toBeTruthy();
    expect(screen.getByText('pairing origin unknown')).toBeTruthy();
  });

  it('keeps the offline demo honest, labelled, and approval-gated', async () => {
    daemon.setOffline(true);
    const harness = await renderConnect('demo');
    fireEvent.change(screen.getByLabelText('Device name'), { target: { value: 'Pocket Demo Phone' } });
    await startPairing();
    expect(screen.getAllByText(/offline demo/).length).toBeGreaterThan(0);
    expect(screen.getByText('Device pairing')).toBeTruthy();
    expect(harness.value().state.notices.filter((notice) => notice.message.startsWith('Device pairing approval waiting for'))).toHaveLength(1);
    const approvalCard = document.querySelector('[data-pairing-approval]') as HTMLElement;
    expect(within(approvalCard).queryByLabelText(/Secret value for/)).toBeNull();
    expect(within(approvalCard).queryByText(/vault/i)).toBeNull();
    expect(harness.value().state.connectDevices.some((item) => item.name === 'Pocket Demo Phone')).toBe(false);
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Approve pairing' }));
      await flushMicrotasks();
    });
    expect(await screen.findByText('Pocket Demo Phone', undefined, { timeout: 2_000 })).toBeTruthy();
    expect(screen.getByText('Just paired')).toBeTruthy();
    expect(harness.value().state.activePairing).toBeNull();
    expect(screen.getAllByText(/demo-device-fingerprint-/).length).toBeGreaterThan(0);
  });

  it('recovers a just-before-expiry enrollment after the local expiry reconciliation', async () => {
    const item = pairingAttention({
      resolved_at: new Date().toISOString(),
      resolution_payload: { choice: 'Approve pairing', approved: true, enrolled: true, reason: 'device enrollment committed' },
    });
    daemon.on('POST /api/connect/pair', () => pairingOffer(1_000));
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    daemon.data.attention = [item];
    daemon.data.devices = [device()];
    await flushTimers(1_100);
    expect(harness.value().state.pairingEnd?.reason).toBe('paired');
    expect(harness.value().state.pairingEnd?.deviceId).toBe('dev_approved');
    expect(screen.getByText('Just paired')).toBeTruthy();
  });

  it('keeps a bounded post-expiry recovery poll until a terminal outcome appears', async () => {
    daemon.on('POST /api/connect/pair', () => pairingOffer(1_000));
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    await flushTimers(1_100);
    expect(harness.value().state.pairingEnd?.reason).toBe('expired');
    daemon.data.attention = [pairingAttention({
      resolved_at: new Date().toISOString(),
      resolution_payload: { choice: 'Approve pairing', approved: true, enrolled: true, reason: 'device enrollment committed' },
    })];
    daemon.data.devices = [device()];
    await flushTimers(1_100);
    expect(harness.value().state.pairingEnd?.reason).toBe('paired');
    expect(screen.getByText('Just paired')).toBeTruthy();
  });

  it('recovers a missed terminal enrollment broadcast through the pairing outcome endpoint', async () => {
    const item = pairingAttention({
      resolved_at: new Date().toISOString(),
      resolution_payload: { choice: 'Approve pairing', approved: true, enrolled: true, reason: 'device enrollment committed' },
    });
    daemon.data.attention = [item];
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    daemon.data.devices = [device()];
    await flushTimers(3_100);
    expect(harness.value().state.activePairing).toBeNull();
    expect(harness.value().state.pairingEnd?.reason).toBe('paired');
    expect(screen.getByText('Just paired')).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/connect/pairing/sess_pair/outcome').length).toBeGreaterThan(0);
  });

  it('distinguishes enrollment_committed from device_acknowledged and ready in ConnectView', async () => {
    const item = pairingAttention({
      resolved_at: new Date().toISOString(),
      resolution_payload: {
        choice: 'Approve pairing',
        approved: true,
        enrolled: true,
        session_generation: 1,
        post_commit_stage: 'enrollment_committed',
        reason: 'device enrollment committed',
      },
    });
    daemon.data.attention = [item];
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    daemon.data.devices = [device({ pairing_generation: 1, pairing_stage: 'enrollment_committed' })];
    await flushTimers(3_100);
    // Still waiting for phone ack while enrollment_committed is the recovery floor.
    expect(harness.value().state.activePairing?.postCommitStage).toBe('enrollment_committed');
    expect(screen.getByText(/Enrollment committed on host/)).toBeTruthy();
    expect(screen.getByText('committed — awaiting phone')).toBeTruthy();

    // Phone cryptographic acknowledgement settles the pairing flow and shows acknowledged badge.
    daemon.data.devices = [device({ pairing_generation: 1, pairing_stage: 'device_acknowledged' })];
    await flushTimers(3_100);
    expect(harness.value().state.activePairing).toBeNull();
    expect(harness.value().state.pairingEnd?.reason).toBe('paired');
    expect(harness.value().state.pairingEnd?.postCommitStage).toBe('device_acknowledged');
    expect(screen.getByText('Device paired — acknowledged')).toBeTruthy();

    // First authenticated reconnect promotes the device badge to ready.
    await act(async () => {
      await harness.value().refreshConnectDevices();
    });
    daemon.data.devices = [device({ pairing_generation: 1, pairing_stage: 'ready' })];
    await act(async () => {
      await harness.value().refreshConnectDevices();
    });
    expect(screen.getByText('Device paired')).toBeTruthy();
    expect(screen.getByText('ready')).toBeTruthy();
  });

  it('sends session_generation on Stop pairing and keeps active pairing when daemon returns stale_generation', async () => {
    daemon.on('POST /api/connect/pair', () => json({
      session_id: 'sess_pair',
      session_generation: 2,
      qr_uri: 'opensui://pair?session=sess_pair&psk=PAIRING_SECRET',
      short_code: '0123-4567-89AB',
      sas_fingerprint: 'UNVERIFIED-PRE-HANDSHAKE',
      sas_verified: false,
      expires_at: new Date(Date.now() + 300_000).toISOString(),
    }, 201));
    const cancelBodies: unknown[] = [];
    daemon.on('POST /api/connect/pairing/sess_pair/cancel', (call) => {
      cancelBodies.push(call.body);
      return json({
        session_id: 'sess_pair',
        session_generation: 3,
        stale_generation: true,
        cancelled: false,
        status: 'stale_generation',
        enrollment_committed: false,
        device_id: null,
        message: 'stale generation cancellation ignored',
      });
    });
    const harness = await renderConnect();
    vi.useFakeTimers();
    await startPairing();
    await flushTimers();
    expect(harness.value().state.activePairing?.sessionGeneration).toBe(2);

    const outcomesBefore = daemon.callsTo('GET', '/api/connect/pairing/sess_pair/outcome').length;
    const devicesBefore = daemon.callsTo('GET', '/api/connect/devices').length;
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Stop pairing' }));
      await flushMicrotasks();
    });
    await flushTimers();

    expect(cancelBodies).toEqual([{ session_generation: 2 }]);
    expect(harness.value().state.activePairing).not.toBeNull();
    expect(harness.value().state.pairingEnd).toBeNull();
    expect(screen.getByRole('img', { name: /pairing QR code/ })).toBeTruthy();
    expect(screen.queryByText('Pairing cancelled')).toBeNull();
    expect(daemon.callsTo('GET', '/api/connect/pairing/sess_pair/outcome').length).toBeGreaterThan(outcomesBefore);
    expect(daemon.callsTo('GET', '/api/connect/devices').length).toBeGreaterThan(devicesBefore);
    expect(
      harness.value().state.notices.some(
        (notice) => notice.tone === 'info' && notice.message === 'stale generation cancellation ignored',
      ),
    ).toBe(true);
  });
});

describe('paired device revocation', () => {
  it('requires confirmation and keeps the device paired until the daemon succeeds', async () => {
    const existing = device({ device_id: 'dev_phone', name: 'Long Companion Phone Name', platform: 'ios', access_level: 'approve', fingerprint: '7F4A-9C2E-31D8' });
    daemon.data.devices = [existing];
    daemon.on('POST /api/connect/devices/dev_phone/revoke', () => json({ device_id: 'dev_phone', revoked: true }));
    await renderConnect();
    const row = (await screen.findByText('Long Companion Phone Name')).closest('article')!;
    fireEvent.click(within(row).getByRole('button', { name: 'Revoke' }));
    expect(await within(row).findByText(/immediately loses access/)).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/connect/devices/dev_phone/revoke')).toHaveLength(0);
    fireEvent.click(within(row).getByRole('button', { name: 'Cancel' }));
    fireEvent.click(within(row).getByRole('button', { name: 'Revoke' }));
    await act(async () => {
      fireEvent.click(within(row).getByRole('button', { name: 'Revoke device' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/connect/devices/dev_phone/revoke')).toHaveLength(1));
  });

});
