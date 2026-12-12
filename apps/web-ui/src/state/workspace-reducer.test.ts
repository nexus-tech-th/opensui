import { describe, expect, it } from 'vitest';
import { createLockedHydrationResult } from './workspace-data';
import { createInitialWorkspaceState, workspaceReducer, type WorkspaceState } from './workspace-reducer';
import type { AttentionItem } from '../types/protocol';

describe('live agent status boundaries', () => {
  it.each(['locked', 'demo'] as const)('clears pending statuses and ignores late events in %s mode', (mode) => {
    const change = {
      type: 'ws-event',
      event: { type: 'agent_status_changed', agent_id: 'newcomer', status: 'CODING', active_children: 0 },
      agentStatusRevision: 2,
    } as const;
    const live = workspaceReducer({ ...createInitialWorkspaceState(), connectionMode: 'live' }, change);
    expect(live.pendingAgentStatuses.size).toBe(1);
    const next = workspaceReducer(live, {
      type: 'hydrate',
      result: { ...createLockedHydrationResult(), mode },
      agentStatusRevision: 1,
    });
    expect(next.pendingAgentStatuses.size).toBe(0);
    expect(workspaceReducer(next, change)).toBe(next);
  });
});

const offer = {
  session_id: 'sess_pair',
  qr_uri: 'opensui://pair?session=sess_pair&psk=secret',
  short_code: '0123-4567-89AB',
  sas_fingerprint: 'UNVERIFIED',
  sas_verified: false,
  expires_at: new Date(Date.now() + 90_000).toISOString(),
};

function pairingItem(id: string, resolution_payload: Record<string, unknown>): AttentionItem {
  return {
    id,
    agent_id: 'agent',
    thread_id: null,
    delegated_task_id: null,
    kind: 'DEVICE_PAIRING',
    title: 'Approve remote device pairing',
    summary: 'summary',
    options: ['Approve pairing', 'Reject pairing'],
    context: {
      type: 'device_pairing',
      pairing_session_id: 'sess_pair',
      device_id: 'dev_approved',
      device_label: 'Pocket Phone',
      platform: 'android',
      requested_scopes: ['task-delegate'],
      sas: 'AAAA-BBBB-CCCC',
      expires_at: offer.expires_at,
    },
    resolved_at: new Date().toISOString(),
    resolution_payload,
    created_at: new Date().toISOString(),
  };
}

function started(): WorkspaceState {
  return workspaceReducer(createInitialWorkspaceState(), { type: 'start-pairing', pairing: offer, baselineDeviceIds: [] });
}

function resolve(state: WorkspaceState, id: string, payload: Record<string, unknown>): WorkspaceState {
  const item = pairingItem(id, payload);
  return workspaceReducer(state, { type: 'ws-event', event: { type: 'attention_resolved', attention_id: id, item } });
}

describe('device pairing causal reducer ordering', () => {
  const causal = { choice: 'Approve pairing', approved: true, enrolled: true, reason: 'device enrollment committed' };
  const sibling = { approved: false, reason: 'paired_elsewhere', cause: 'paired_elsewhere', sibling: true };

  it.each([
    ['causal first', [causal, sibling]],
    ['sibling first', [sibling, causal]],
  ])('keeps polling after paired-elsewhere closure: %s', (_name, payloads) => {
    let state = started();
    state = resolve(state, payloads[0] === causal ? 'att_causal' : 'att_sibling', payloads[0]);
    state = resolve(state, payloads[1] === causal ? 'att_causal' : 'att_sibling', payloads[1]);
    expect(state.activePairing?.approvedDeviceId).toBe('dev_approved');
    expect(state.pairingEnd).toBeNull();
  });

  it('does not treat a bare approval as an enrolled device', () => {
    const state = resolve(started(), 'att_causal', { choice: 'Approve pairing' });
    expect(state.activePairing?.approvedDeviceId).toBeNull();
    expect(state.pairingEnd).toBeNull();
  });


  it('distinguishes enrollment failure from phone disconnection', () => {
    const state = resolve(started(), 'att_causal', { choice: 'Approve pairing', approved: true, enrolled: false, reason: 'pairing could not be completed' });
    expect(state.pairingEnd?.reason).toBe('failed');
  });

  it('keeps an expired approved row expired when the websocket arrives before cancel recovery', () => {
    const expiredPayload = {
      choice: 'Approve pairing',
      approved: true,
      expired: true,
      enrolled: false,
      reason: 'pairing session expired before enrollment completed',
      cause: 'expired',
    };
    let state = resolve(started(), 'att_causal', expiredPayload);
    expect(state.activePairing).toBeNull();
    expect(state.pairingEnd?.reason).toBe('expired');
    state = workspaceReducer(state, {
      type: 'pairing-outcome',
      outcome: {
        session_id: 'sess_pair',
        status: 'expired',
        reason: 'pairing session expired before enrollment completed',
        cause: 'expired',
        device_id: 'dev_approved',
        attention_id: 'att_causal',
      },
    });
    expect(state.pairingEnd?.reason).toBe('expired');
  });

  it.each([
    ['causal first', [{ choice: 'Reject pairing' }, { approved: false, reason: 'rejected', cause: 'rejected', sibling: true }]],
    ['sibling first', [{ approved: false, reason: 'rejected', cause: 'rejected', sibling: true }, { choice: 'Reject pairing' }]],
  ])('preserves rejection as the causal outcome: %s', (_name, payloads) => {
    let state = started();
    for (const [index, payload] of payloads.entries()) state = resolve(state, `att_${index}`, payload);
    expect(state.activePairing).toBeNull();
    expect(state.pairingEnd?.reason).toBe('rejected');
  });

  it('keeps terminal enrolled success dominant when another attempt fails first', () => {
    let state = started();
    state = resolve(state, 'att_failure', { choice: 'Approve pairing', approved: true, enrolled: false, reason: 'pairing could not be completed' });
    expect(state.activePairing).toBeNull();
    expect(state.pairingEnd?.reason).toBe('failed');
    state = resolve(state, 'att_success', causal);
    expect(state.pairingEnd?.enrolledDeviceId).toBe('dev_approved');
    expect(state.pairingEnd?.reason).toBe('failed');
    state = workspaceReducer(state, {
      type: 'set-connect-devices',
      devices: [{
        device_id: 'dev_approved',
        name: 'Pocket Phone',
        platform: 'android',
        access_level: 'task-delegate',
        fingerprint: 'noise:key-fingerprint',
        last_seen_at: new Date().toISOString(),
        trust_state: 'trusted',
        revoked: false,
      }],
    });
    expect(state.pairingEnd?.reason).toBe('paired');
    expect(state.pairingEnd?.deviceId).toBe('dev_approved');
  });

  it('settles device-backed local TOFU recovery without an attention id', () => {
    let state = started();
    state = workspaceReducer(state, {
      type: 'set-connect-devices',
      devices: [{
        device_id: 'dev_local_tofu',
        name: 'Trusted Phone',
        platform: 'ios',
        access_level: 'task-delegate',
        fingerprint: 'noise:key-fingerprint',
        last_seen_at: new Date().toISOString(),
        trust_state: 'trusted',
        revoked: false,
      }],
    });
    state = workspaceReducer(state, {
      type: 'pairing-outcome',
      outcome: {
        session_id: 'sess_pair',
        status: 'enrolled',
        device_id: 'dev_local_tofu',
        attention_id: null,
      },
    });
    expect(state.activePairing).toBeNull();
    expect(state.pairingEnd?.reason).toBe('paired');
    expect(state.pairingEnd?.deviceId).toBe('dev_local_tofu');
  });

  it('does not settle attention-id-less recovery before the trusted device is visible', () => {
    const state = workspaceReducer(started(), {
      type: 'pairing-outcome',
      outcome: {
        session_id: 'sess_pair',
        status: 'enrolled',
        device_id: 'dev_missing',
        attention_id: null,
      },
    });
    expect(state.activePairing).not.toBeNull();
    expect(state.pairingEnd).toBeNull();
  });

  it('ignores a later failure from another attempt after enrolled success claimed the session', () => {
    let state = started();
    state = resolve(state, 'att_success', causal);
    expect(state.activePairing?.approvedAttentionId).toBe('att_success');
    state = resolve(state, 'att_failure', { choice: 'Approve pairing', approved: true, enrolled: false, reason: 'pairing could not be completed' });
    expect(state.activePairing?.approvedDeviceId).toBe('dev_approved');
    expect(state.pairingEnd).toBeNull();
  });

  it('tracks enrollment_committed -> device_acknowledged -> ready monotonically and rejects stale generations', () => {
    let state = workspaceReducer(createInitialWorkspaceState(), {
      type: 'start-pairing',
      pairing: { ...offer, session_generation: 2 },
      baselineDeviceIds: [],
    });
    expect(state.activePairing?.sessionGeneration).toBe(2);

    // Stale generation-1 cancellation cannot abort generation 2.
    state = resolve(state, 'att_old_cancel', {
      approved: false,
      cancelled: true,
      session_generation: 1,
      cause: 'cancelled',
    });
    expect(state.activePairing).not.toBeNull();

    // Enrollment committed holds active pairing with stage tracking.
    state = resolve(state, 'att_gen2', {
      choice: 'Approve pairing',
      approved: true,
      enrolled: true,
      session_generation: 2,
      post_commit_stage: 'enrollment_committed',
    });
    expect(state.activePairing?.postCommitStage).toBe('enrollment_committed');

    // Device acknowledgement upgrades active stage before reconnect settles ready.
    state = workspaceReducer(state, {
      type: 'pairing-outcome',
      outcome: {
        session_id: 'sess_pair',
        session_generation: 2,
        status: 'enrolled',
        device_id: 'dev_approved',
        attention_id: 'att_gen2',
        post_commit_stage: 'device_acknowledged',
        device_acknowledged: true,
      },
    });
    expect(state.activePairing?.postCommitStage).toBe('device_acknowledged');

    // Settlement at acknowledged and later device upsert at ready upgrade monotonically.
    state = workspaceReducer(state, { type: 'end-pairing', reason: 'paired', deviceId: 'dev_approved' });
    expect(state.pairingEnd?.postCommitStage).toBe('device_acknowledged');
    state = workspaceReducer(state, {
      type: 'upsert-connect-device',
      device: {
        device_id: 'dev_approved',
        name: 'Pocket Phone',
        platform: 'android',
        access_level: 'task-delegate',
        fingerprint: 'noise:key-fingerprint',
        last_seen_at: new Date().toISOString(),
        trust_state: 'trusted',
        pairing_generation: 2,
        pairing_stage: 'ready',
        revoked: false,
      },
    });
    expect(state.pairingEnd?.postCommitStage).toBe('ready');
  });

  it('ignores stale-generation recovered pairing outcomes while active pairing is on a newer generation', () => {
    let state = workspaceReducer(createInitialWorkspaceState(), {
      type: 'start-pairing',
      pairing: { ...offer, session_generation: 2 },
      baselineDeviceIds: [],
    });
    expect(state.activePairing?.sessionGeneration).toBe(2);

    state = workspaceReducer(state, {
      type: 'pairing-outcome',
      outcome: {
        session_id: 'sess_pair',
        session_generation: 1,
        status: 'cancelled',
        resolved_at: new Date().toISOString(),
      },
    });
    expect(state.activePairing?.sessionGeneration).toBe(2);
    expect(state.pairingEnd).toBeNull();

    state = workspaceReducer(state, {
      type: 'pairing-outcome',
      outcome: {
        session_id: 'sess_pair',
        session_generation: 1,
        status: 'expired',
        resolved_at: new Date().toISOString(),
      },
    });
    expect(state.activePairing?.sessionGeneration).toBe(2);
    expect(state.pairingEnd).toBeNull();
  });
});
