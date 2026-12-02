import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';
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

describe('ApiError.code ownership', () => {
  it('does not leak a prior error code into a suppressed-error-body failure', async () => {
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
