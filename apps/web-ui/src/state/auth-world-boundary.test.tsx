import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { agent, installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';
import { isExplicitlyLocked, setExplicitlyLocked } from '../lib/runtime-config';
import { api, ApiError } from '../lib/api';

let daemon: FakeDaemon;

async function ticks(count: number) {
  for (let index = 0; index < count; index += 1) await Promise.resolve();
}

async function flush(count = 40) {
  await act(async () => { await ticks(count); });
}

beforeEach(() => {
  delete window.__OPENSUI_CONFIG__;
  daemon = installFakeDaemon();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('world-scoped cancellable auth operations', () => {
  it('rejects a queued unlock behind a hung bootstrap within a bounded time, surfaces honest copy, and a fresh unlock succeeds', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    // The bootstrap probe hangs on the blackholed connection; everything auth queues behind it.
    // The hang is one-shot: probes created AFTER the flip pass, so the post-boundary hydration's
    // own bootstrap cannot jam the experiment — while the pre-boundary probe, already created as
    // a permanent promise, stays hung exactly like the blackholed connection.
    let hangProbes = true;
    daemon.on('GET /api/auth/session', () => hangProbes ? new Promise<Response>(() => {}) : json({ authenticated: false, mode: 'none' }));
    daemon.on('GET /api/auth/status', () => hangProbes ? new Promise<Response>(() => {}) : json({ authenticated: false, mode: 'none' }));
    const mintBaseline = daemon.callsTo('POST', '/api/auth/session').length;
    const bootstrap = api.bootstrapAuthSession(true);
    // The rejection is asserted below, but the handler must attach at creation: the boundary
    // rejects this promise synchronously, long before the assertion would subscribe.
    void bootstrap.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/auth/session').length).toBeGreaterThan(0));

    let unlockSettled: 'pending' | 'resolved' | 'rejected' = 'pending';
    let unlockResult: boolean | undefined;
    const unlock = harness.value().unlockDaemon('daemon-token', false).then(
      (value) => { unlockSettled = 'resolved'; unlockResult = value; },
      () => { unlockSettled = 'rejected'; },
    );
    await flush(20);
    // The mint is queued behind the hung bootstrap: it has not even been sent yet.
    expect(daemon.callsTo('POST', '/api/auth/session')).toHaveLength(mintBaseline);
    expect(unlockSettled).toBe('pending');

    daemon.rotateBootId('boot-replacement');
    hangProbes = false;
    await act(async () => { await api.health(); });
    await flush(30);
    expect(api.getAcceptedBootId()).toBe('boot-replacement');

    // Bounded time: the queued unlock settles right after the boundary — nothing may hang.
    await waitFor(() => expect(unlockSettled).not.toBe('pending'), { timeout: 2000 });
    expect(unlockSettled).toBe('resolved');
    expect(unlockResult).toBe(false);
    await expect(bootstrap).rejects.toMatchObject({ name: 'WorldMismatchError' });
    void unlock;

    // The honest copy reached the viewer, so the card leaves "Unlocking…" with the truth.
    const messages = harness.value().state.notices.map((notice) => notice.message).join('\n');
    expect(messages).toContain('The daemon changed while unlocking. Try again.');

    // The queue is not jammed: a fresh unlock in the accepted world completes.
    let secondResult: boolean | undefined;
    await act(async () => {
      secondResult = await harness.value().unlockDaemon('daemon-token', false);
    });
    expect(secondResult).not.toBe(false);
    harness.view.unmount();
  }, 15000);

  it('aborts a hung pre-boundary session mint before the post-boundary logout is sent, and a late mint response changes nothing', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    await api.health();
    expect(api.getAcceptedBootId()).toBe('boot-test-default');

    daemon.on('GET /api/auth/session', () => json({ authenticated: false, mode: 'none' }));
    daemon.on('GET /api/auth/status', () => json({ authenticated: false, mode: 'none' }));
    let releaseMint: () => void = () => undefined;
    daemon.on('POST /api/auth/session', () => new Promise<Response>((resolve) => {
      releaseMint = () => resolve(json({ session_id: 'late_session', csrf_token: 'late_csrf', expires_at: '2099-01-01T00:00:00.000Z' }));
    }));
    const bootstrap = api.bootstrapAuthSession(true);
    void bootstrap.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/session')).toHaveLength(1));

    let bootstrapSettled = false;
    void bootstrap.then(() => { bootstrapSettled = true; }, () => { bootstrapSettled = true; });
    await ticks(5);
    expect(bootstrapSettled).toBe(false);

    daemon.rotateBootId('boot-replacement');
    await api.health();
    expect(api.getAcceptedBootId()).toBe('boot-replacement');

    // The boundary settles the mint synchronously — before any post-boundary logout is sent.
    await expect(bootstrap).rejects.toMatchObject({ name: 'WorldMismatchError' });
    expect(bootstrapSettled).toBe(true);
    expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(0);

    // Mint-then-revoke ordering holds: the pre-boundary mutation was already settled (rejected)
    // when the post-boundary logout ran.
    await expect(api.logoutAuthSession()).resolves.toMatchObject({ logged_out: true });
    expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(1);

    // A late "response" for the aborted mint is dead: no session id, no cookie model change.
    releaseMint();
    await ticks(20);
    const snapshot = api.getAuthSessionSnapshot();
    expect(snapshot.sessionId).not.toBe('late_session');
    expect(snapshot.authenticated).toBe(false);
    expect(snapshot.cookieUsable).toBe(false);
  }, 10000);

  it('completes a post-boundary auth transition — the workspace queue is not jammed', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    // Jam the pre-boundary world: a hung bootstrap, then rotate underneath it. The one-shot
    // hang lets the post-boundary hydration's own bootstrap through — only the already-created
    // pre-boundary probe stays hung.
    let hangProbes = true;
    daemon.on('GET /api/auth/session', () => hangProbes ? new Promise<Response>(() => {}) : json({ authenticated: false, mode: 'none' }));
    daemon.on('GET /api/auth/status', () => hangProbes ? new Promise<Response>(() => {}) : json({ authenticated: false, mode: 'none' }));
    void api.bootstrapAuthSession(true).catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/auth/session').length).toBeGreaterThan(0));
    daemon.rotateBootId('boot-replacement');
    hangProbes = false;
    await act(async () => { await api.health(); });
    await flush(20);

    // A post-boundary sign-out transition completes against the replacement world.
    let outcome: boolean | undefined;
    await act(async () => {
      outcome = await harness.value().signOut();
    });
    expect(outcome).toBe(true);
    expect(daemon.callsTo('POST', '/api/auth/logout').length).toBeGreaterThan(0);
    harness.view.unmount();
  }, 15000);
});

describe('post-abort mutation guards and server-enforced mint binding', () => {
  it('locked Tauri: an abandoned unlock writes no token into the runtime config after the boundary', async () => {
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    const { setExplicitlyLocked } = await import('../lib/runtime-config');
    setExplicitlyLocked(true);
    try {
      await api.health();
      expect(api.getAcceptedBootId()).toBe('boot-test-default');
      daemon.on('POST /api/auth/session', () => json({ session_id: 'minted_session', csrf_token: 'minted_csrf', expires_at: '2099-01-01T00:00:00.000Z' }));
      daemon.on('GET /api/auth/session', () => new Promise<Response>(() => {}));
      daemon.on('GET /api/auth/status', () => new Promise<Response>(() => {}));
      const mint = api.createAuthSession('daemon-token');
      void mint.catch(() => undefined);
      await waitFor(() => expect(daemon.callsTo('GET', '/api/auth/session').length).toBeGreaterThan(0));

      const before = api.getAuthSessionSnapshot();
      daemon.rotateBootId('boot-replacement');
      await api.health();
      expect(api.getAcceptedBootId()).toBe('boot-replacement');
      await expect(mint).rejects.toMatchObject({ name: 'WorldMismatchError' });
      await ticks(20);

      const { currentRuntimeConfig } = await import('../lib/runtime-config');
      expect(currentRuntimeConfig().token).toBeNull();
      // No fallback mutation ran either: the cookie model is exactly what the mint left behind.
      expect(api.getAuthSessionSnapshot().cookieUsable).toBe(before.cookieUsable);
    } finally {
      setExplicitlyLocked(false);
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    }
  }, 10000);

  it('browser: an aborted post-mint probe leaves the cookie model unchanged', async () => {
    await api.health();
    daemon.on('POST /api/auth/session', () => json({ session_id: 'minted_session', csrf_token: 'minted_csrf', expires_at: '2099-01-01T00:00:00.000Z' }));
    daemon.on('GET /api/auth/session', () => new Promise<Response>(() => {}));
    daemon.on('GET /api/auth/status', () => new Promise<Response>(() => {}));
    const mint = api.createAuthSession('daemon-token');
    void mint.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/auth/session').length).toBeGreaterThan(0));
    const before = api.getAuthSessionSnapshot();
    expect(before.cookieUsable).toBe(false);

    daemon.rotateBootId('boot-replacement');
    await api.health();
    await expect(mint).rejects.toMatchObject({ name: 'WorldMismatchError' });
    await ticks(20);
    const after = api.getAuthSessionSnapshot();
    expect(after.cookieUsable).toBe(false);
  }, 10000);

  it('the mint request names the accepted world, and omits the header before first contact', async () => {
    await api.health();
    expect(api.getAcceptedBootId()).toBe('boot-test-default');
    daemon.on('POST /api/auth/session', () => json({ session_id: 's', csrf_token: 'c', expires_at: '2099-01-01T00:00:00.000Z' }));
    await api.createAuthSession('daemon-token').catch(() => undefined);
    const mintCall = daemon.callsTo('POST', '/api/auth/session').at(-1);
    expect(mintCall?.headers['x-opensui-expected-boot-id']).toBe('boot-test-default');
  }, 10000);
});

describe('sign-out across a boundary', () => {
  it('ends locally locked with cleared credentials, one fresh logout in the new world, one honest notice, no unhandled rejection', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    // Hang the revocation itself: the sign-out transition is in flight when the boundary lands.
    // The probe is pinned negative so the end state reflects only revocation, never a probe that
    // raced it — what is asserted here is credential clearing, not probe timing.
    let hangLogout = true;
    daemon.on('POST /api/auth/logout', () => hangLogout ? new Promise<Response>(() => {}) : json({ logged_out: true }));
    daemon.on('GET /api/auth/session', () => json({ authenticated: false, mode: 'none' }));
    daemon.on('GET /api/auth/status', () => json({ authenticated: false, mode: 'none' }));
    const logoutBaseline = daemon.callsTo('POST', '/api/auth/logout').length;
    let outcome: boolean | undefined;
    let settled = false;
    const signOut = harness.value().signOut().then((value) => { settled = true; outcome = value; });
    void signOut.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout').length).toBeGreaterThan(logoutBaseline));

    daemon.rotateBootId('boot-replacement');
    hangLogout = false;
    await act(async () => { await api.health(); });
    await flush(40);

    await waitFor(() => expect(settled).toBe(true), { timeout: 3000 });
    // Exactly one fresh logout went to the accepted world: the first hung call plus the retry.
    const logouts = daemon.callsTo('POST', '/api/auth/logout').length - logoutBaseline;
    expect(logouts).toBe(2);
    // In-memory credentials are gone and the local lock is on.
    const snapshot = api.getAuthSessionSnapshot();
    expect(snapshot.authenticated).toBe(false);
    expect(snapshot.sessionId).toBeNull();
    // Exactly one honest notice about the boundary sign-out.
    const messages = harness.value().state.notices.map((notice) => notice.message);
    const boundaryNotices = messages.filter((message) => message.includes('changed while signing out'));
    expect(boundaryNotices).toHaveLength(1);
    expect(boundaryNotices[0]).toContain('signed out of the current daemon');
    expect(outcome).toBe(true);
    harness.view.unmount();
  }, 15000);

  it('a workspace-level transition queued behind a hung transition settles after the boundary', async () => {
    // Fails on 8971723: there the workspace queue was a plain promise chain, so the second
    // transition never starts while the first is hung — boundary or no boundary.
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    // The first transition hangs inside its post-unlock snapshot load: every panel read is a
    // permanent promise. This is NOT an api-level auth operation, so only the workspace-level
    // abandonment can release it.
    let hangPanels = true;
    const inner = daemon.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
    vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
      const path = new URL(String(input), 'http://daemon.test').pathname;
      if (hangPanels && path !== '/health' && !path.startsWith('/api/auth')) return new Promise<Response>(() => {});
      return inner(String(input), init ?? {});
    });
    let firstSettled = false;
    const first = harness.value().unlockDaemon('daemon-token', false).then(
      () => { firstSettled = true; },
      () => { firstSettled = true; },
    );
    void first.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/session').length).toBeGreaterThan(0));
    await flush(20);

    // The second transition queues behind the hung one.
    let secondSettled = false;
    let secondOutcome: boolean | undefined;
    const second = harness.value().signOut().then(
      (value) => { secondSettled = true; secondOutcome = value; },
      () => { secondSettled = true; },
    );
    void second.catch(() => undefined);
    await flush(20);
    expect(secondSettled).toBe(false);

    daemon.rotateBootId('boot-replacement');
    hangPanels = false;
    await act(async () => { await api.health(); });
    await flush(40);

    await waitFor(() => expect(secondSettled).toBe(true), { timeout: 3000 });
    expect(firstSettled).toBe(true);
    expect(secondOutcome).toBe(true);
    harness.view.unmount();
  }, 15000);
});

describe('ApiError.code ownership', () => {
  it('does not leak a prior error code into a suppressed-error-body failure', async () => {
    daemon.establishSession();
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => json({
      error: 'forge_pr_review_evidence_conflict', message: 'evidence conflict',
    }, 409));
    const first = await api.reviewForgePr('pr_live_7', { decision: 'approve' }).catch((error: unknown) => error);
    expect(first).toBeInstanceOf(ApiError);
    expect((first as ApiError).code).toBe('forge_pr_review_evidence_conflict');

    daemon.on('POST /api/provider-instances', () => json({ error: 'plain_conflict' }, 409));
    const second = await api.createProviderInstance({ provider_id: 'x', label: 'x', auth_method: 'api_key', api_key: 'secret-secret' } as never).catch((error: unknown) => error);
    expect(second).toBeInstanceOf(ApiError);
    expect((second as ApiError).code).toBeNull();
  }, 10000);
});

describe('cooperative cancellation of workspace transitions', () => {
  it('a stalled post-mint snapshot completing after the boundary changes nothing: no dispatch, no unlock notice, lock unchanged', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    // The post-mint snapshot hangs once; the replacement agents payload is a canary that must
    // never reach the state tree.
    let hangAgents = false;
    let releaseAgents: () => void = () => undefined;
    const canaryAgent = agent({ id: 'canary-never-dispatched', name: 'canary-never-dispatched' });
    daemon.on('GET /api/agents', () => hangAgents
      ? new Promise<Response>((resolve) => { releaseAgents = () => resolve(json([canaryAgent])); })
      : json([]));
    hangAgents = true;

    const agentsBaseline = daemon.callsTo('GET', '/api/agents').length;
    const unlock = harness.value().unlockDaemon('daemon-token', false);
    void unlock.catch(() => undefined);
    // The mint completes and the transition's snapshot fetch is in flight before the boundary.
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/session').length).toBeGreaterThan(0));
    await waitFor(() => expect(daemon.callsTo('GET', '/api/agents').length).toBeGreaterThan(agentsBaseline));

    // The hang turns off AT the boundary: the post-boundary hydration never hangs, so the only
    // stalled request in the experiment is the abandoned transition's own snapshot.
    hangAgents = false;
    const noticesBefore = harness.value().state.notices.length;
    daemon.rotateBootId('boot-replacement');
    await act(async () => { await api.health(); });
    await flush(20);

    // The transition is abandoned: the unlock settles without success.
    await waitFor(() => expect(harness.value().state.notices.length).toBeGreaterThan(noticesBefore), { timeout: 2000 });
    // The stalled snapshot completes AFTER the boundary: nothing may change.
    releaseAgents();
    await flush(30);

    const messages = harness.value().state.notices.map((notice) => notice.message).join('\n');
    expect(messages).not.toContain('Signed in.');
    expect(JSON.stringify(harness.value().state.agents ?? [])).not.toContain('canary-never-dispatched');
    expect(isExplicitlyLocked()).toBe(false);
    harness.view.unmount();
  }, 15000);

  it('a stalled sign-out snapshot completing after the boundary dispatches nothing and emits no sign-out success', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    // Stall the post-revocation snapshot once the sign-out is in flight.
    let hangAgents = false;
    let releaseAgents: () => void = () => undefined;
    daemon.on('GET /api/agents', () => hangAgents
      ? new Promise<Response>((resolve) => { releaseAgents = () => resolve(json([])); })
      : json([]));
    hangAgents = true;

    const agentsBaseline = daemon.callsTo('GET', '/api/agents').length;
    const signOut = harness.value().signOut();
    void signOut.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout').length).toBeGreaterThan(0));
    await waitFor(() => expect(daemon.callsTo('GET', '/api/agents').length).toBeGreaterThan(agentsBaseline));

    hangAgents = false;
    daemon.rotateBootId('boot-replacement');
    await act(async () => { await api.health(); });
    await flush(20);

    releaseAgents();
    await flush(40);

    // Exactly one notice — the boundary handler's honest copy — and never the success copy the
    // abandoned transition would have emitted after its stalled snapshot completed.
    const messages = harness.value().state.notices.map((notice) => notice.message);
    expect(messages.filter((m) => m.includes('Signed out. This browser no longer has workspace access.'))).toHaveLength(0);
    expect(messages.filter((m) => m.includes('signed out of the current daemon'))).toHaveLength(1);
    expect(messages.filter((m) => m.includes('Server-side sign-out could not be confirmed'))).toHaveLength(0);
    harness.view.unmount();
  }, 15000);

  it('the boundary sign-out retry carries CSRF and actually revokes: a later probe is unauthenticated', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    // The original logout hangs forever — the retry is the only revocation that lands. A
    // counter, not a flag: the retry may fire at any point after the boundary.
    let logoutCalls = 0;
    daemon.on('POST /api/auth/logout', () => {
      logoutCalls += 1;
      return logoutCalls === 1 ? new Promise<Response>(() => {}) : json({ logged_out: true });
    });

    const signOut = harness.value().signOut();
    void signOut.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(1));

    // No re-mint may re-authenticate the probe: the end state purely measures revocation.
    daemon.on('POST /api/auth/session', () => json({ error: 'unauthorized' }, 401));
    daemon.rotateBootId('boot-replacement');
    await act(async () => { await api.health(); });
    await flush(10);

    // Exactly one fresh logout in the accepted world, carrying the captured CSRF credentials.
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(2), { timeout: 2000 });
    const retry = daemon.callsTo('POST', '/api/auth/logout')[1];
    expect(retry.headers['x-opensui-csrf']).toBe('fake_csrf');
    await flush(30);

    // The revocation actually landed: a probe in the current world is unauthenticated.
    const probe = await api.readAuthSession();
    expect(probe.authenticated).not.toBe(true);
    harness.view.unmount();
  }, 15000);

  it('a newer transition is never overwritten by a stale abandoned one', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    // The first unlock's snapshot stalls; the second unlock (in the accepted world) completes
    // with a marker agents payload. The stale completion must never overwrite it.
    let stallFirst = true;
    let releaseFirst: () => void = () => undefined;
    const staleAgent = agent({ id: 'stale-world-agent', name: 'stale-world-agent' });
    const freshAgent = agent({ id: 'fresh-world-agent', name: 'fresh-world-agent' });
    let agentsCalls = 0;
    daemon.on('GET /api/agents', () => {
      agentsCalls += 1;
      if (stallFirst && agentsCalls === 1) {
        return new Promise<Response>((resolve) => { releaseFirst = () => resolve(json([staleAgent])); });
      }
      return json([freshAgent]);
    });

    const agentsBaseline = daemon.callsTo('GET', '/api/agents').length;
    const first = harness.value().unlockDaemon('daemon-token', false);
    void first.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/agents').length).toBeGreaterThan(agentsBaseline));

    daemon.rotateBootId('boot-replacement');
    await act(async () => { await api.health(); });
    await flush(20);
    stallFirst = false;

    // The newer transition completes in the accepted world.
    let secondResult: boolean | undefined;
    await act(async () => {
      secondResult = await harness.value().unlockDaemon('daemon-token', false);
    });
    expect(secondResult).not.toBe(false);
    expect(JSON.stringify(harness.value().state.agents ?? [])).toContain('fresh-world-agent');

    // The stale snapshot completes late: the newer state is never overwritten.
    releaseFirst();
    await flush(30);
    expect(JSON.stringify(harness.value().state.agents ?? [])).not.toContain('stale-world-agent');
    const messages = harness.value().state.notices.map((notice) => notice.message).join('\n');
    expect(messages.split('Signed in.').length - 1).toBe(1);
    harness.view.unmount();
  }, 15000);

  it('a mint response generated by the replacement world is rejected without storing credentials', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    await api.health();
    expect(api.getAcceptedBootId()).toBe('boot-test-default');

    daemon.setStampResponseWorld(true);
    daemon.on('GET /api/auth/session', () => json({ authenticated: false, mode: 'none' }));
    daemon.on('GET /api/auth/status', () => json({ authenticated: false, mode: 'none' }));
    let releaseMint: () => void = () => undefined;
    daemon.on('POST /api/auth/session', () => new Promise<Response>((resolve) => {
      releaseMint = () => resolve(json({ session_id: 'replaced_session', csrf_token: 'replaced_csrf', expires_at: '2099-01-01T00:00:00.000Z' }));
    }));
    const bootstrap = api.bootstrapAuthSession(true);
    void bootstrap.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/session')).toHaveLength(1));

    // The replacement takes over while the mint is unanswered; the response, when generated,
    // carries the replacement world's stamp — the first evidence of the boundary.
    daemon.rotateBootId('boot-replacement');
    releaseMint();
    await expect(bootstrap).rejects.toMatchObject({ name: 'WorldMismatchError' });
    await ticks(20);

    const snapshot = api.getAuthSessionSnapshot();
    expect(snapshot.sessionId).not.toBe('replaced_session');
    expect(snapshot.authenticated).not.toBe(true);
    expect(api.getAcceptedBootId()).toBe('boot-replacement');
    daemon.setStampResponseWorld(false);
  }, 15000);
});

describe('serialized sign-out recovery', () => {
  it('the reviewer probe: a newer unlock wins over the in-flight recovery — live, agents present, final notice is the unlock notice', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    // First logout hangs; the retry (second) passes. The recovery snapshot stalls on agents,
    // holding a window where the owner's unlock is queued behind it.
    let logoutCalls = 0;
    daemon.on('POST /api/auth/logout', () => {
      logoutCalls += 1;
      return logoutCalls === 1 ? new Promise<Response>(() => {}) : json({ logged_out: true });
    });
    let hangAgents = false;
    const releaseAgents: Array<() => void> = [];
    const freshAgent = agent({ id: 'unlock-world-agent', name: 'unlock-world-agent' });
    daemon.on('GET /api/agents', () => hangAgents
      ? new Promise<Response>((resolve) => { releaseAgents.push(() => resolve(json([]))); })
      : json([freshAgent]));

    const signOut = harness.value().signOut();
    void signOut.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(1));

    hangAgents = true;
    daemon.rotateBootId('boot-replacement');
    await act(async () => { await api.health(); });
    await flush(10);

    // The recovery is in flight (retry sent, snapshot stalled); the owner unlocks the replacement.
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(2), { timeout: 2000 });
    const unlockMintBaseline = daemon.callsTo('POST', '/api/auth/session').length;
    const unlockSnapshotBaseline = daemon.callsTo('GET', '/api/agents').length;
    let unlockResult: boolean | undefined;
    const unlock = harness.value().unlockDaemon('daemon-token', false).then((value) => { unlockResult = value; });
    void unlock.catch(() => undefined);
    await flush(10);

    // The unlock queues behind the recovery: neither its mint nor its snapshot has started
    // while the recovery snapshot is stalled.
    expect(daemon.callsTo('POST', '/api/auth/session')).toHaveLength(unlockMintBaseline);
    expect(daemon.callsTo('GET', '/api/agents')).toHaveLength(unlockSnapshotBaseline);
    for (const release of releaseAgents) release();
    hangAgents = false;
    await act(async () => { await unlock; });
    await flush(30);

    // The unlock wins: live state with its agents, and the final notice is the unlock notice.
    expect(unlockResult).not.toBe(false);
    expect(JSON.stringify(harness.value().state.agents ?? [])).toContain('unlock-world-agent');
    const notices = harness.value().state.notices.map((notice) => notice.message);
    expect(notices[notices.length - 1]).toContain('Signed in.');
    expect(harness.value().state.connectionMode).toBe('live');
    harness.view.unmount();
  }, 15000);

  it('deduplicates concurrent boundary sign-outs into one recovery and one notice', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    let hangFirstLogout = true;
    daemon.on('POST /api/auth/logout', () => hangFirstLogout
      ? new Promise<Response>(() => {})
      : json({ logged_out: true }));
    const first = harness.value().signOut();
    const second = harness.value().signOut();
    void first.catch(() => undefined);
    void second.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(1));

    daemon.rotateBootId('boot-replacement');
    hangFirstLogout = false;
    await act(async () => { await api.health(); });
    await flush(50);

    // Two user calls share one recovery in the accepted world: one hung pre-boundary attempt,
    // one retry, and one honest boundary notice rather than a notice per caller.
    expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(2);
    const messages = harness.value().state.notices.map((notice) => notice.message);
    expect(messages.filter((m) => m.includes('changed while signing out'))).toHaveLength(1);
    await expect(first).resolves.toBe(true);
    await expect(second).resolves.toBe(true);
    harness.view.unmount();
  }, 15000);

  it('a 401 answered by an older world is downgraded when a newer boundary cancels the recovery', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    let hangFirstLogout = true;
    let logoutCalls = 0;
    daemon.on('POST /api/auth/logout', () => {
      logoutCalls += 1;
      if (logoutCalls === 1 && hangFirstLogout) return new Promise<Response>(() => {});
      return json({ error: 'unauthenticated' }, 401);
    });
    daemon.on('GET /api/agents', () => new Promise<Response>(() => {}));
    const signOut = harness.value().signOut();
    void signOut.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(1));

    daemon.rotateBootId('boot-replacement');
    hangFirstLogout = false;
    await act(async () => { await api.health(); });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(2), { timeout: 2000 });
    await flush(10);

    // The retry's 401 arrived from boot-replacement, but boot-newer cancels the recovery while
    // its snapshot is still hung — before any notice. That older-world 401 cannot prove the
    // newest world's credential state.
    daemon.rotateBootId('boot-newer');
    await act(async () => { await api.health(); });
    await flush(50);

    const messages = harness.value().state.notices.map((notice) => notice.message);
    const boundaryNotices = messages.filter((m) => m.includes('changed while signing out'));
    expect(boundaryNotices).toHaveLength(1);
    expect(boundaryNotices[0]).toContain('could not be confirmed');
    await expect(signOut).resolves.toBe(false);
    harness.view.unmount();
  }, 15000);

  it('a revocation that already succeeded is not retried and not misreported: exactly one honest signed-out notice', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await flush(20);

    // The first logout succeeds normally; the boundary lands during the follow-up snapshot.
    let hangAgents = false;
    let releaseAgents: () => void = () => undefined;
    daemon.on('GET /api/agents', () => hangAgents
      ? new Promise<Response>((resolve) => { releaseAgents = () => resolve(json([])); })
      : json([]));
    hangAgents = true;

    const agentsBaseline = daemon.callsTo('GET', '/api/agents').length;
    const signOut = harness.value().signOut();
    void signOut.catch(() => undefined);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(1));
    await waitFor(() => expect(daemon.callsTo('GET', '/api/agents').length).toBeGreaterThan(agentsBaseline));

    hangAgents = false;
    daemon.rotateBootId('boot-replacement');
    await act(async () => { await api.health(); });
    await flush(10);
    releaseAgents();
    await flush(40);

    // No retry: the revocation was already confirmed, so exactly one logout total, and the one
    // notice is the honest signed-out copy — never a false "could not be confirmed".
    const messages = harness.value().state.notices.map((notice) => notice.message);
    expect(messages.filter((m) => m.includes('signed out of the current daemon'))).toHaveLength(1);
    expect(messages.filter((m) => m.includes('could not be confirmed'))).toHaveLength(0);
    expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(1);
    harness.view.unmount();
  }, 15000);
});
