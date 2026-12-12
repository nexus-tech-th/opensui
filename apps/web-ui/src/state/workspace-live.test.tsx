import { act, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../lib/api';
import { defaultDroplet } from '../lib/demo-data';
import { enqueueOfflineAction } from '../lib/offline-outbox';
import {
  agent,
  attention,
  FakeSocket,
  installFakeDaemon,
  json,
  message,
  mission,
  renderWithWorkspace,
  text,
  thread,
  type FakeDaemon,
} from '../test/fake-daemon';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

async function liveWorkspace() {
  const harness = renderWithWorkspace();
  await harness.ready('live');
  return harness;
}

function holdAgentsResponse(agents: FakeDaemon['data']['agents']) {
  let release!: () => void;
  const handler = vi.fn(() => new Promise<Response>((resolve) => {
    daemon.restore('GET /api/agents');
    const snapshot = json(agents);
    release = () => resolve(snapshot);
  }));
  daemon.on('GET /api/agents', handler);
  return {
    started: () => waitFor(() => expect(handler).toHaveBeenCalledOnce()),
    release: () => release(),
  };
}

const demoIds = /agent_kori|agent_sora|mission_parity|att_pr_review/;

describe('live hydration and graceful degradation', () => {

  it('automatically flushes a safe queued action when live hydration succeeds again', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace();
    await harness.ready('demo');
    await enqueueOfflineAction({ method: 'POST', path: '/api/quota/probe', idempotencyKey: 'reconnect-probe', body: {} });
    expect(daemon.callsTo('POST', '/api/quota/probe')).toHaveLength(0);

    daemon.setOffline(false);
    await act(async () => {
      await harness.value().refreshWorkspace();
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/quota/probe')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/quota/probe')[0].headers['x-idempotency-key']).toBe('reconnect-probe');
  });

  it('syncs the ACP registry against the real daemon summary response and refreshes the catalog', async () => {
    const harness = await liveWorkspace();
    let ok = false;
    await act(async () => {
      ok = await harness.value().syncAcpRegistry();
    });
    expect(ok).toBe(true);
    expect(daemon.callsTo('POST', '/api/acp/registry/sync')).toHaveLength(1);
    expect(daemon.callsTo('GET', '/api/acp/registry')).toHaveLength(1);
    expect(harness.value().state.acpRegistry?.agents).toHaveLength(2);
  });
  it('hydrates live data and only fetches the open thread', async () => {
    daemon.data.threads = [thread(), thread({ id: 'live_side', relationship_to_parent: 'fork', parent_thread_id: 'live_thread', title: 'Side quest', created_at: '2026-11-28T10:05:00.000Z' })];
    const harness = await liveWorkspace();
    expect(harness.value().state.agents.map((item) => item.name)).toEqual(['Rin']);
    expect(daemon.callsTo('GET', '/api/threads/live_thread/messages')).toHaveLength(1);
    expect(daemon.callsTo('GET', '/api/threads/live_side/messages')).toHaveLength(0);

    await act(async () => harness.value().selectThread('live_side'));
    await waitFor(() => expect(harness.value().state.threadStatus.live_side).toBe('loaded'));
    expect(daemon.callsTo('GET', '/api/threads/live_side/messages')).toHaveLength(1);
  });

  it('degrades only the failing panel and recovers it with Retry — never demo mode', async () => {
    daemon.on('GET /api/missions', () => text('missions table is locked', 500));
    const harness = await liveWorkspace();
    expect(harness.value().state.panelErrors).toEqual({ missions: 'missions table is locked' });
    expect(harness.value().state.agents).toHaveLength(1);
    expect(JSON.stringify(harness.value().state)).not.toMatch(demoIds);

    daemon.restore('GET /api/missions');
    await act(async () => {
      await harness.value().retryPanel('missions');
    });
    expect(harness.value().state.panelErrors).toEqual({});
    expect(harness.value().state.missions).toHaveLength(1);
  });

  it('stays live when a core endpoint fails but the daemon is healthy', async () => {
    daemon.on('GET /api/attention', () => text('boom', 500));
    const harness = await liveWorkspace();
    expect(harness.value().state.panelErrors.attention).toBe('boom');
    expect(JSON.stringify(harness.value().state)).not.toMatch(demoIds);
  });

  it('uses the demo only when the daemon cannot be reached at all', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace();
    await harness.ready('demo');
    expect(harness.value().state.agents.some((item) => item.id === 'agent_kori')).toBe(true);
  });

  it('keeps real data, never demo data, when a live daemon goes away', async () => {
    const harness = await liveWorkspace();
    daemon.setOffline(true);
    await act(async () => {
      await harness.value().refreshWorkspace();
    });
    expect(harness.value().state.connectionMode).toBe('live');
    expect(harness.value().state.daemonReachable).toBe(false);
    expect(harness.value().state.agents.map((item) => item.name)).toEqual(['Rin']);
    expect(JSON.stringify(harness.value().state)).not.toMatch(demoIds);
  });

  it('locks, without any demo data, when the daemon rejects our credentials — then unlocks', async () => {
    const guard = () => text('unauthorized', 401);
    for (const route of ['agents', 'threads', 'attention', 'providers', 'missions', 'playbooks']) {
      daemon.on(`GET /api/${route}`, guard);
    }
    const harness = renderWithWorkspace();
    await harness.ready('locked');
    expect(harness.value().state.agents).toEqual([]);
    expect(JSON.stringify(harness.value().state)).not.toMatch(demoIds);

    for (const route of ['agents', 'threads', 'attention', 'providers', 'missions', 'playbooks']) {
      daemon.restore(`GET /api/${route}`);
    }
    await act(async () => {
      await harness.value().unlockDaemon('daemon-token-123', false);
    });
    expect(harness.value().state.connectionMode).toBe('live');
    const exchange = daemon.calls.find((call) => call.path === '/api/auth/session' && call.method === 'POST');
    expect(exchange?.headers.authorization).toBe('Bearer daemon-token-123');
    expect(JSON.stringify(harness.value().state)).not.toContain('daemon-token-123');
    expect(JSON.stringify(window.localStorage)).not.toContain('daemon-token-123');
    expect(JSON.stringify(window.sessionStorage)).not.toContain('daemon-token-123');
  });

  it('applies socket events and reloads durable state after a reconnect', async () => {
    const harness = await liveWorkspace();
    await waitFor(() => expect(FakeSocket.instances).toHaveLength(1));
    await act(async () => {
      FakeSocket.latest().open();
      FakeSocket.latest().emit({ type: 'token_delta', thread_id: 'live_thread', message_id: 'streaming_1', delta: 'Wor' });
      FakeSocket.latest().emit({ type: 'token_delta', thread_id: 'live_thread', message_id: 'streaming_1', delta: 'king' });
    });
    expect(harness.value().state.messagesByThread.live_thread.map((item) => item.content)).toContain('Working');

    const loadsBefore = daemon.callsTo('GET', '/api/agents').length;
    daemon.data.agents = [agent({ status: 'CODING' })];
    vi.useFakeTimers();
    try {
      await act(async () => {
        FakeSocket.latest().drop();
        await vi.advanceTimersByTimeAsync(1_100);
      });
    } finally {
      vi.useRealTimers();
    }
    await waitFor(() => expect(FakeSocket.instances).toHaveLength(2));
    await act(async () => FakeSocket.latest().open());
    await waitFor(() => expect(harness.value().state.agents[0].status).toBe('CODING'));
    expect(daemon.callsTo('GET', '/api/agents').length).toBeGreaterThan(loadsBefore);
  });
});

describe('live agent status during list reads', () => {
  const change = { type: 'agent_status_changed', agent_id: 'live_agent', active_children: 0 };

  async function openWorkspace() {
    const harness = await liveWorkspace();
    await waitFor(() => expect(FakeSocket.instances).toHaveLength(1));
    const socket = FakeSocket.latest();
    act(() => socket.open());
    return { harness, socket };
  }

  async function reconnect(first: FakeSocket) {
    vi.useFakeTimers();
    try {
      await act(async () => {
        first.drop();
        await vi.advanceTimersToNextTimerAsync();
      });
    } finally {
      vi.useRealTimers();
    }
    const replacement = FakeSocket.latest();
    expect(replacement).not.toBe(first);
    return replacement;
  }

  async function holdRetry(harness: ReturnType<typeof renderWithWorkspace>, agents: FakeDaemon['data']['agents']) {
    const read = holdAgentsResponse(agents);
    let retry!: Promise<boolean>;
    act(() => { retry = harness.value().retryPanel('agents'); });
    await read.started();
    return () => act(async () => {
      read.release();
      expect(await retry).toBe(true);
    });
  }

  it('keeps live status when an older agents response finishes reconnect hydration', async () => {
    const { harness, socket: first } = await openWorkspace();
    const replacement = await reconnect(first);

    daemon.data.missions = [mission({ title: 'Missed during disconnect' })];
    const read = holdAgentsResponse([agent({ name: 'Renamed', status: 'IDLE' })]);
    act(() => replacement.open());
    await read.started();
    expect(harness.value().state.refreshing).toBe(true);
    act(() => replacement.emit({ ...change, status: 'CODING' }));
    expect(harness.value().state.agents[0].status).toBe('CODING');

    await act(async () => read.release());
    await waitFor(() => expect(harness.value().state.refreshing).toBe(false));
    expect(harness.value().state.missions[0].title).toBe('Missed during disconnect');
    expect(harness.value().state.agents[0].name).toBe('Renamed');
    expect(harness.value().state.agents[0].status).toBe('CODING');
  });

  it('waits for reconnect metadata before showing a new agent with its live status', async () => {
    const { harness, socket: first } = await openWorkspace();
    const socket = await reconnect(first);
    const newcomer = agent({ id: 'newcomer', name: 'Newcomer', status: 'IDLE' });
    const read = holdAgentsResponse([newcomer, agent()]);
    act(() => socket.open());
    await read.started();
    act(() => socket.emit({ ...change, agent_id: newcomer.id, status: 'CODING' }));
    expect(harness.value().state.agents.map(({ id }) => id)).toEqual(['live_agent']);

    await act(async () => read.release());
    await waitFor(() => expect(harness.value().state.refreshing).toBe(false));
    expect(harness.value().state.agents).toEqual([{ ...newcomer, status: 'CODING' }, agent()]);
  });

  it('keeps the latest first-seen status through overlapping agents retries and accepts a fresh read', async () => {
    const { harness, socket } = await openWorkspace();
    const newcomer = agent({ id: 'newcomer', status: 'IDLE' });
    const renamed = { ...newcomer, name: 'New name', role_title: 'Reviewer' };
    const finishFirst = await holdRetry(harness, [newcomer]);
    act(() => {
      socket.emit({ ...change, agent_id: newcomer.id, status: 'PLANNING' });
      socket.emit({ ...change, agent_id: newcomer.id, status: 'CODING' });
    });
    const finishSecond = await holdRetry(harness, [agent(), renamed]);
    act(() => socket.emit({ ...change, agent_id: newcomer.id, status: 'CODING' }));
    expect(harness.value().state.agents.map(({ id }) => id)).toEqual(['live_agent']);
    await finishFirst();
    expect(harness.value().state.agents).toEqual([{ ...newcomer, status: 'CODING' }]);
    await finishSecond();
    expect(harness.value().state.agents).toEqual([agent(), { ...renamed, status: 'CODING' }]);

    daemon.data.agents = [{ ...renamed, status: 'PAUSED' }];
    await act(async () => harness.value().refreshWorkspace());
    expect(harness.value().state.agents).toEqual(daemon.data.agents);
  });

  it('retains a pending status across an older omission and a failed newer agents load', async () => {
    const { harness, socket } = await openWorkspace();
    const newcomer = agent({ id: 'newcomer' });
    const finishInitial = await holdRetry(harness, [newcomer]);
    const finishEmpty = await holdRetry(harness, []);
    const finishWithMetadata = await holdRetry(harness, [newcomer]);
    act(() => socket.emit({ ...change, agent_id: newcomer.id, status: 'CODING' }));
    await finishInitial();
    expect(harness.value().state.agents[0].status).toBe('CODING');
    await finishEmpty();
    expect(harness.value().state.agents).toEqual([]);
    daemon.on('GET /api/agents', () => text('unavailable', 500));
    await act(async () => harness.value().refreshWorkspace());
    expect(harness.value().state.panelErrors.agents).toBe('unavailable');
    await finishWithMetadata();
    expect(harness.value().state.agents).toEqual([{ ...newcomer, status: 'CODING' }]);
  });

  it('bounds first-seen statuses to the 256 most recent IDs during a read and releases them afterwards', async () => {
    const { harness, socket } = await openWorkspace();
    const emit = (agent_id: string) => socket.emit({ ...change, agent_id, status: 'CODING' });
    act(() => emit('outside-a-read'));
    expect(harness.value().state.pendingAgentStatuses.size).toBe(0);
    const roster = [agent(), agent({ id: 'unknown-0' }), agent({ id: 'unknown-1' }), agent({ id: '__proto__' })];
    const finish = await holdRetry(harness, roster);
    act(() => {
      emit('live_agent');
      for (let i = 0; i < 256; i++) emit(`unknown-${i}`);
      emit('unknown-0');
      emit('__proto__');
      emit('x'.repeat(257));
      socket.emit({ ...change, agent_id: 'invalid', status: 'unrecognized' });
    });
    const pending = harness.value().state.pendingAgentStatuses;
    expect(pending.size).toBe(256);
    expect(pending.has('unknown-1')).toBe(false);
    expect(pending.has('unknown-2')).toBe(true);
    expect(harness.value().state.agents).toHaveLength(1);
    await finish();
    expect(harness.value().state.agents.map(({ status }) => status)).toEqual(['CODING', 'CODING', 'IDLE', 'CODING']);
    expect(harness.value().state.pendingAgentStatuses.size).toBe(0);
    expect(daemon.callsTo('GET', '/api/agents')).toHaveLength(2);
  });

  it('merges only overlapping live statuses into an agents retry and accepts a later refresh', async () => {
    daemon.data.agents = [agent(), agent({ id: 'second' }), agent({ id: 'removed' }), agent({ id: 'quiet' })];
    const { harness, socket } = await openWorkspace();
    const snapshot = [
      agent({ id: 'quiet', status: 'PLANNING' }),
      agent({ id: 'second', role_title: 'Reviewer', status: 'PAUSED' }),
      agent({ name: 'Renamed' }),
      agent({ id: 'new', status: 'CODING' }),
    ];
    const read = holdAgentsResponse(snapshot);
    let retry!: Promise<boolean>;
    act(() => { retry = harness.value().retryPanel('agents'); });
    await read.started();
    act(() => {
      socket.emit({ ...change, status: 'CODING' });
      socket.emit({ ...change, agent_id: 'second', status: 'VERIFYING' });
      socket.emit({ ...change, agent_id: 'removed', status: 'CODING' });
      socket.emit({ ...change, status: 'NEEDS_YOU' });
      socket.emit({ ...change, agent_id: 'second', status: 'IDLE' });
    });
    await act(async () => {
      read.release();
      expect(await retry).toBe(true);
    });
    expect(harness.value().state.agents).toEqual([
      snapshot[0],
      { ...snapshot[1], status: 'IDLE' },
      { ...snapshot[2], status: 'NEEDS_YOU' },
      snapshot[3],
    ]);
    expect(harness.value().state.agentStatusRevisions.has('removed')).toBe(false);

    await act(async () => harness.value().refreshWorkspace());
    expect(harness.value().state.agents).toEqual(daemon.data.agents);
  });

  it('keeps a newer authoritative status when an earlier retry finishes last', async () => {
    const { harness, socket } = await openWorkspace();
    const read = holdAgentsResponse([agent()]);
    let retry!: Promise<boolean>;
    act(() => { retry = harness.value().retryPanel('agents'); });
    await read.started();
    daemon.data.agents = [agent({ status: 'PAUSED' })];
    await act(async () => {
      socket.emit({ ...change, status: 'CODING' });
      await harness.value().refreshWorkspace();
    });
    expect(harness.value().state.agents[0].status).toBe('PAUSED');
    await act(async () => {
      read.release();
      expect(await retry).toBe(true);
    });
    expect(harness.value().state.agents[0].status).toBe('PAUSED');
  });

  it('keeps the newer roster and selection when an older hydration finishes last', async () => {
    const { harness, socket } = await openWorkspace();
    const newcomer = agent({ id: 'newcomer' });
    const read = holdAgentsResponse([agent(), newcomer, agent({ id: 'absent' })]);
    let refresh!: Promise<void>;
    act(() => { refresh = harness.value().refreshWorkspace(); });
    await read.started();
    act(() => {
      socket.emit({ ...change, status: 'CODING' });
      socket.emit({ ...change, agent_id: 'absent', status: 'CODING' });
      socket.emit({ ...change, agent_id: newcomer.id, status: 'CODING' });
    });
    const roster = [agent({ id: newcomer.id, name: 'Authoritative', status: 'PAUSED' })];
    const finishRetry = await holdRetry(harness, roster);
    await finishRetry();
    expect(harness.value().state.agents).toEqual(roster);
    await act(async () => {
      read.release();
      await refresh;
    });
    expect(harness.value().state.agents).toEqual(roster);
    expect(harness.value().state.selectedAgentId).toBe(newcomer.id);
    expect(harness.value().state.selectedThreadId).toBeNull();
    daemon.data.agents = [agent(), agent({ id: 'absent' })];
    await act(async () => harness.value().refreshWorkspace());
    expect(harness.value().state.agents).toEqual(daemon.data.agents);
  });

  it.each(['sign-out', 'daemon restart'])('does not replay live status across %s', async (boundary) => {
    const { harness, socket } = await openWorkspace();
    const read = holdAgentsResponse([agent(), agent({ id: 'newcomer' })]);
    let refresh!: Promise<void>;
    act(() => { refresh = harness.value().refreshWorkspace(); });
    await read.started();
    act(() => {
      socket.emit({ ...change, status: 'CODING' });
      socket.emit({ ...change, agent_id: 'newcomer', status: 'VERIFYING' });
    });
    expect(harness.value().state.agents[0].status).toBe('CODING');
    daemon.data.agents = [agent({ name: 'New session', status: 'PLANNING' }), agent({ id: 'newcomer' })];
    if (boundary === 'sign-out') {
      await act(async () => { expect(await harness.value().signOutEverywhere()).toBe(true); });
      expect(harness.value().state.agents).toEqual([]);
      expect(harness.value().state.pendingAgentStatuses.size).toBe(0);
      await act(async () => { expect(await harness.value().unlockDaemon('fake-token', false)).toBe(true); });
    } else {
      daemon.rotateBootId('replacement');
      await act(async () => { await api.health(); });
    }
    await waitFor(() => expect(harness.value().state.agents).toEqual(daemon.data.agents));
    expect(harness.value().state.pendingAgentStatuses.size).toBe(0);
    await act(async () => {
      read.release();
      await refresh;
    });
    expect(harness.value().state.agents).toEqual(daemon.data.agents);
  });
});

describe('honest approvals', () => {
  it('keeps the card and the error when resolving fails, even after a later success', async () => {
    daemon.on('POST /api/attention/att_live_diff/resolve', () => text('disk is full', 500));
    const harness = await liveWorkspace();
    let resolved = true;
    await act(async () => {
      resolved = await harness.value().resolveAttention(harness.value().state.attention[0], 'Approve');
    });
    expect(resolved).toBe(false);
    expect(harness.value().state.attention.map((item) => item.id)).toEqual(['att_live_diff']);
    const errors = () => harness.value().state.notices.filter((notice) => notice.tone === 'error');
    expect(errors()).toHaveLength(1);
    expect(errors()[0].message).toContain('disk is full');
    expect(harness.value().state.notices.some((notice) => notice.tone === 'success')).toBe(false);

    await act(async () => {
      for (let index = 0; index < 6; index += 1) harness.value().notify(`later success ${index}`, 'success');
    });
    expect(errors()).toHaveLength(1);
  });

  it('lets the daemon decide what happens to an already-resolved card', async () => {
    daemon.on('POST /api/attention/att_live_diff/resolve', () => text('already resolved', 409));
    const harness = await liveWorkspace();
    daemon.data.attention = [];
    await act(async () => {
      await harness.value().resolveAttention(harness.value().state.attention[0], 'Approve');
    });
    expect(harness.value().state.attention).toEqual([]);
    expect(harness.value().state.notices.some((notice) => notice.tone === 'success')).toBe(false);
    expect(daemon.callsTo('GET', '/api/attention').length).toBeGreaterThan(1);
  });

  it('removes the card only after the daemon confirms', async () => {
    daemon.on('POST /api/attention/att_live_diff/resolve', () => json({ resolved: true, attention_id: 'att_live_diff' }));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().resolveAttention(harness.value().state.attention[0], 'Approve');
    });
    expect(daemon.callsTo('POST', '/api/attention/att_live_diff/resolve')[0].body).toEqual({ choice: 'Approve' });
    expect(harness.value().state.attention).toEqual([]);
  });

  it('reviews a PR through the forge endpoint and never fuzzy-matches an inbox card', async () => {
    // The attention title shares long words with the PR title, which used to be enough to approve it.
    daemon.data.attention = [attention({ title: 'Harden retry middleware middleware approval' })];
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => {
      daemon.data.forgePrs = daemon.data.forgePrs.map((pr) => pr.id === 'pr_live_7'
        ? {
            ...pr,
            owner_review_decision: 'approved',
            owner_reviewed_head_sha: 'head-live-7',
            owner_reviewed_at: '2026-11-28T10:00:00.000Z',
          }
        : pr);
      return json({
        pr_id: 'pr_live_7',
        decision: 'approve',
        status: 'approved',
        owner_review_decision: 'approved',
        owner_reviewed_head_sha: 'head-live-7',
        owner_reviewed_at: '2026-11-28T10:00:00.000Z',
      });
    });
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().reviewPullRequest('pr_live_7', 'approve');
    });
    expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')[0].body).toEqual({ decision: 'approve', expected_head_sha: 'head-live-7' });
    expect(daemon.calls.filter((call) => call.path.includes('/resolve'))).toEqual([]);
    expect(harness.value().state.attention).toHaveLength(1);
    expect(harness.value().state.forgePrs[0].status).toBe('open');
    await waitFor(() => expect(harness.value().state.forgePrs[0].owner_review_decision).toBe('approved'));
    expect(harness.value().state.forgePrs[0].owner_reviewed_head_sha).toBe('head-live-7');
  });

  it('leaves a PR untouched when the review is not recorded', async () => {
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => text('github unreachable', 502));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().reviewPullRequest('pr_live_7', 'request_changes', 'needs a test');
    });
    expect(harness.value().state.forgePrs[0].status).toBe('open');
    expect(harness.value().state.notices.map((notice) => notice.tone)).toEqual(['error']);
  });
});

describe('vault secrets', () => {
  const SECRET = 'FAKE-test-only-secret-value-9931';

  function secretCard() {
    return attention({ id: 'att_secret', kind: 'SECRET_REQUEST', title: 'Registry token needed', options: ['Provide once', 'Skip'] });
  }

  it('sends the raw value once to /api/secrets and only the reference to resolve', async () => {
    daemon.data.attention = [secretCard()];
    daemon.on('POST /api/secrets', () => json({ secret_ref: 'opensui-secret://sec_42', name: 'registry-token' }, 201));
    daemon.on('POST /api/attention/att_secret/resolve', () => json({ resolved: true, attention_id: 'att_secret' }));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().provideSecret(harness.value().state.attention[0], SECRET);
    });
    const [submitted] = daemon.callsTo('POST', '/api/secrets');
    expect(submitted.body).toMatchObject({ value: SECRET, scope_thread_id: 'live_thread' });
    expect((submitted.body as { name: string }).name).toContain('registry-token');
    const carryingSecret = daemon.calls.filter((call) => `${call.url} ${call.rawBody}`.includes(SECRET));
    expect(carryingSecret.map((call) => call.path)).toEqual(['/api/secrets']);
    const [resolve] = daemon.callsTo('POST', '/api/attention/att_secret/resolve');
    expect(resolve.body).toEqual({ choice: 'Provide once', secret_ref: 'opensui-secret://sec_42' });
    expect(resolve.rawBody).not.toContain('vault://local');
    expect(JSON.stringify(harness.value().state)).not.toContain(SECRET);
    expect(JSON.stringify(window.localStorage)).not.toContain(SECRET);
    expect(harness.value().state.attention).toEqual([]);
  });

  it('keeps the card and hides an echoed secret when storing fails', async () => {
    daemon.data.attention = [secretCard()];
    daemon.on('POST /api/secrets', () => text(`vault refused ${SECRET}`, 400));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().provideSecret(harness.value().state.attention[0], SECRET);
    });
    expect(harness.value().state.attention).toHaveLength(1);
    expect(daemon.calls.some((call) => call.path.includes('/resolve'))).toBe(false);
    expect(JSON.stringify(harness.value().state)).not.toContain(SECRET);
  });

  it('can finish resolving without asking for the secret again', async () => {
    daemon.data.attention = [secretCard()];
    daemon.on('POST /api/secrets', () => json({ secret_ref: 'opensui-secret://sec_43', name: 'registry-token' }, 201));
    daemon.on('POST /api/attention/att_secret/resolve', () => text('busy', 503));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().provideSecret(harness.value().state.attention[0], SECRET);
    });
    expect(harness.value().state.attention).toHaveLength(1);
    expect(harness.value().state.vaultReceipts).toEqual({ att_secret: 'registry-token' });
    expect(JSON.stringify(harness.value().state)).not.toContain('sec_43');

    daemon.on('POST /api/attention/att_secret/resolve', () => json({ resolved: true, attention_id: 'att_secret' }));
    await act(async () => {
      await harness.value().retrySecretResolve(harness.value().state.attention[0]);
    });
    expect(daemon.callsTo('POST', '/api/secrets')).toHaveLength(1);
    expect(harness.value().state.attention).toEqual([]);
  });
});

describe('live mutations', () => {
  it('persists studio edits with PATCH /api/agents/{id}', async () => {
    daemon.on('PATCH /api/agents/live_agent', (call) => json(agent(call.body as object)));
    const harness = await liveWorkspace();
    const config = { ...defaultDroplet, material: 'cyber_mercury' as const };
    await act(async () => {
      await harness.value().updateAgent('live_agent', { droplet_config: config });
    });
    expect(daemon.callsTo('PATCH', '/api/agents/live_agent')[0].body).toEqual({ droplet_config: config });
    expect(harness.value().state.agents[0].droplet_config.material).toBe('cyber_mercury');
  });

  it('does not change the agent when PATCH fails', async () => {
    daemon.on('PATCH /api/agents/live_agent', () => text('nope', 400));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().updateAgent('live_agent', { name: 'Other' });
    });
    expect(harness.value().state.agents[0].name).toBe('Rin');
  });

  it('handles full MissionSummaryDto replies from pause and resume', async () => {
    daemon.on('POST /api/missions/mis_live/pause', () => json(mission({ status: 'PAUSED', progress_pct: 42 })));
    daemon.on('POST /api/missions/mis_live/resume', () => json(mission({ status: 'ACTIVE', progress_pct: 43 })));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().pauseMission('mis_live');
    });
    expect(harness.value().state.missions[0]).toMatchObject({ status: 'PAUSED', progress_pct: 42, title: 'Keep platforms in step' });
    await act(async () => {
      await harness.value().resumeMission('mis_live');
    });
    expect(harness.value().state.missions[0]).toMatchObject({ status: 'ACTIVE', progress_pct: 43, mode: 'PARITY_SYNC' });
  });

  it('survives the older {id,status} pause reply without losing the card', async () => {
    daemon.on('POST /api/missions/mis_live/pause', () => json({ id: 'mis_live', status: 'paused' }));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().pauseMission('mis_live');
    });
    expect(harness.value().state.missions[0]).toMatchObject({ status: 'PAUSED', progress_pct: 40, title: 'Keep platforms in step' });
  });

  it('lets a steer message go out while an earlier turn is still running', async () => {
    const releases: Array<() => void> = [];
    daemon.on('POST /api/threads/live_thread/messages', (call) =>
      new Promise<Response>((resolve) => {
        releases.push(() => resolve(json(message({ id: `reply_${releases.length}`, seq: 10, content: `done ${(call.body as { mode: string }).mode}` }))));
      }),
    );
    const harness = await liveWorkspace();
    let first: Promise<boolean> | undefined;
    let second: Promise<boolean> | undefined;
    await act(async () => {
      first = harness.value().sendMessage('start the work', 'queue');
    });
    await act(async () => {
      second = harness.value().sendMessage('focus on tests', 'steer');
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads/live_thread/messages')).toHaveLength(2));
    expect(daemon.callsTo('POST', '/api/threads/live_thread/messages').map((call) => call.body)).toEqual([
      { content: 'start the work', mode: 'queue', fresh_context: false },
      { content: 'focus on tests', mode: 'steer', fresh_context: false },
    ]);
    expect(harness.value().state.pendingSends).toHaveLength(2);
    await act(async () => {
      releases.forEach((release) => release());
      await Promise.all([first, second]);
    });
    expect(harness.value().state.pendingSends).toEqual([]);
  });

  it('keeps an undelivered message so it can be retried', async () => {
    daemon.on('POST /api/threads/live_thread/messages', () => text('thread is busy', 409));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().sendMessage('hello', 'queue');
    });
    expect(harness.value().state.pendingSends).toMatchObject([{ content: 'hello', status: 'failed', error: 'thread is busy' }]);
  });

  it('does not offer a duplicate retry when the daemon saved the message but the turn failed', async () => {
    const harness = await liveWorkspace();
    daemon.on('POST /api/threads/live_thread/messages', () => {
      daemon.data.messages.live_thread = [message(), message({ id: 'saved', seq: 2, role: 'user', created_by: 'user', content: 'hello' })];
      return text('provider CLI exited 1', 400);
    });
    await act(async () => {
      await harness.value().sendMessage('hello', 'queue');
    });
    expect(harness.value().state.pendingSends).toEqual([]);
    expect(harness.value().state.messagesByThread.live_thread.filter((item) => item.content === 'hello')).toHaveLength(1);
    expect(harness.value().state.notices[0].message).toContain('saved, but the agent turn failed');
  });

  it('keeps a queued message on screen until it joins the history (202 {queued:true})', async () => {
    daemon.on('POST /api/threads/live_thread/messages', () => json({ queued: true, mailbox_id: 'mbx_1' }, 202));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().sendMessage('run the tests', 'queue');
    });
    expect(harness.value().state.pendingSends).toMatchObject([{ content: 'run the tests', status: 'queued' }]);
    expect(harness.value().state.notices.filter((notice) => notice.tone === 'error')).toEqual([]);

    // The mailbox worker runs it later and broadcasts the real message.
    await waitFor(() => expect(FakeSocket.instances).toHaveLength(1));
    await act(async () => {
      FakeSocket.latest().emit({
        type: 'message_appended',
        message: message({ id: 'delivered', seq: 5, role: 'user', created_by: 'user', content: 'run the tests' }),
      });
    });
    expect(harness.value().state.pendingSends).toEqual([]);
    expect(harness.value().state.messagesByThread.live_thread.filter((item) => item.content === 'run the tests')).toHaveLength(1);
  });

  it('settles queued messages from a reload, one history entry per placeholder', async () => {
    daemon.on('POST /api/threads/live_thread/messages', () => json({ queued: true, mailbox_id: 'mbx' }, 202));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().sendMessage('again', 'queue');
    });
    await act(async () => {
      await harness.value().sendMessage('again', 'queue');
    });
    expect(harness.value().state.pendingSends).toHaveLength(2);
    daemon.data.messages.live_thread = [message(), message({ id: 'first_again', seq: 2, role: 'user', created_by: 'user', content: 'again' })];
    await act(async () => {
      await harness.value().refreshWorkspace();
    });
    expect(harness.value().state.pendingSends).toHaveLength(1);
    await act(async () => {
      await harness.value().refreshWorkspace();
    });
    expect(harness.value().state.pendingSends).toHaveLength(1);
  });

  it('accepts raw device records in the devices panel without inventing verification data', async () => {
    daemon.data.devices = [{ id: 'dev_raw', environment_id: 'env', label: 'My Companion Phone', platform: 'ios', noise_public_key: 'noise:abc', key_fingerprint: 'noise:1234', scopes: ['task-delegate', 'read-only'], trust_state: 'trusted', last_seen_at: null, revoked_at: null } as never];
    const harness = await liveWorkspace();
    expect(harness.value().state.connectDevices).toEqual([
      {
        device_id: 'dev_raw',
        name: 'My Companion Phone',
        platform: 'ios',
        access_level: 'task-delegate',
        fingerprint: 'noise:1234',
        last_seen_at: null,
        trust_state: 'trusted',
        revoked: false,
      },
    ]);
  });

  it('creates side threads with POST /api/threads/{id}/fork', async () => {
    daemon.on('POST /api/threads/live_thread/fork', () =>
      json(thread({ id: 'live_fork', parent_thread_id: 'live_thread', relationship_to_parent: 'fork', title: '🧵 Side thread #1' }), 201),
    );
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().createSideThread();
    });
    expect(daemon.callsTo('POST', '/api/threads/live_thread/fork')[0].body).toEqual({ title: '🧵 Side thread #1' });
    expect(daemon.callsTo('POST', '/api/threads')).toHaveLength(0);
    expect(harness.value().state.selectedThreadId).toBe('live_fork');
  });

  it('pauses everyone with POST /api/agents/pause-all and reloads real statuses', async () => {
    daemon.on('POST /api/agents/pause-all', () => {
      daemon.data.agents = [agent({ status: 'PAUSED' })];
      return json({ paused_count: 1 });
    });
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().pauseAllAgents();
    });
    expect(daemon.callsTo('POST', '/api/agents/pause-all')).toHaveLength(1);
    expect(harness.value().state.agents[0].status).toBe('PAUSED');
  });

  it('cancels a delegation through the daemon, and keeps it running if that fails', async () => {
    const task = {
      id: 'task_1', client_request_id: null, parent_thread_id: 'live_thread', child_thread_id: 'child_1', role: 'review' as const,
      title: 'Review', task_prompt: 'Review', isolation: 'worktree' as const, target_paths: [], verify_command: null, max_retries: 1,
      retry_count: 0, output_schema: null, provider: 'gemini', model: 'gemini-2.5-pro', work_state: 'working' as const, summary: null,
      output_json: null, delivered_at: null, created_at: '2026-11-28T10:00:00.000Z', updated_at: '2026-11-28T10:00:00.000Z',
    };
    daemon.data.delegations = { live_thread: [task] };
    daemon.on('POST /api/delegations/task_1/cancel', () => text('cannot cancel', 500));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().cancelDelegation(task, 'wrong scope');
    });
    expect(harness.value().state.delegationsByThread.live_thread[0].work_state).toBe('working');

    daemon.on('POST /api/delegations/task_1/cancel', () => {
      daemon.data.delegations = { live_thread: [{ ...task, work_state: 'cancelled' as never }] };
      return json({ cancelled: ['task_1'] });
    });
    await act(async () => {
      await harness.value().cancelDelegation(task, 'wrong scope');
    });
    expect(daemon.callsTo('POST', '/api/delegations/task_1/cancel')[1].body).toEqual({ reason: 'wrong scope' });
    expect(harness.value().state.delegationsByThread.live_thread[0].work_state).toBe('cancelled');
  });

  it('delegates reviews to an installed provider other than the thread’s own', async () => {
    daemon.on('POST /api/threads/live_thread/delegate', () => text('stop here', 400));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().delegateReviewer();
    });
    expect((daemon.callsTo('POST', '/api/threads/live_thread/delegate')[0].body as { target: unknown }).target).toEqual({
      provider: 'gemini',
      model: 'gemini-2.5-pro',
      reasoning_effort: 'high',
    });
  });

  it('summons with the chosen role, path, and a delegation ceiling equal to the access policy', async () => {
    daemon.on('POST /api/agents', (call) => json(agent({ ...(call.body as object), id: 'live_new' }), 201));
    daemon.on('POST /api/threads', () => json(thread({ id: 'new_thread', agent_id: 'live_new' }), 201));
    const harness = await liveWorkspace();
    await act(async () => {
      await harness.value().summonDroplet({
        name: 'Nami', roleTitle: 'QA', prompt: 'You own the lead orchestration of nothing.', config: defaultDroplet,
        provider: 'gemini', model: 'gemini-2.5-pro', executionRole: 'SPECIALIST', workspacePath: '/home/dev/code/app', accessPolicy: 'WORKSPACE_ONLY',
      });
    });
    expect(daemon.callsTo('POST', '/api/agents')[0].body).toMatchObject({
      execution_role: 'SPECIALIST',
      workspace_path: '/home/dev/code/app',
      access_policy: 'WORKSPACE_ONLY',
      delegation_policy: { permission_ceiling: 'WORKSPACE_ONLY', allowed_providers: ['gemini', 'claude-code', 'mock'] },
    });
  });

  it('refuses to summon without a real workspace path', async () => {
    const harness = await liveWorkspace();
    let summoned = true;
    await act(async () => {
      summoned = await harness.value().summonDroplet({
        name: 'Nami', roleTitle: 'QA', prompt: 'x', config: defaultDroplet, provider: 'gemini', model: 'm',
        executionRole: 'SPECIALIST', workspacePath: 'relative/path', accessPolicy: 'ASK_FIRST',
      });
    });
    expect(summoned).toBe(false);
    expect(daemon.callsTo('POST', '/api/agents')).toHaveLength(0);
  });

});

describe('preferences', () => {
  it('remembers the theme and water backdrop', async () => {
    const harness = await liveWorkspace();
    await act(async () => {
      harness.value().setTheme('onsen');
      harness.value().setBackdrop('clean');
    });
    expect(window.localStorage.getItem('opensui.theme')).toBe('onsen');
    harness.view.unmount();
    const again = renderWithWorkspace();
    expect(again.value().state.theme).toBe('onsen');
    expect(again.value().state.backdrop).toBe('clean');
  });
});
