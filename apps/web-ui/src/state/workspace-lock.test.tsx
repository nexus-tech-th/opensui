import { act, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { api } from '../lib/api';
import { isExplicitlyLocked } from '../lib/runtime-config';
import { captureSignInLink, hasPendingSignInCode } from '../lib/sign-in-link';
import { FAKE_SIGN_IN_CODE, installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => { resolve = res; });
  return { promise, resolve };
}

async function flushMicrotasks(count = 10): Promise<void> {
  for (let index = 0; index < count; index += 1) await act(async () => { await Promise.resolve(); });
}

function capture(code: string): void {
  window.location.hash = `#signin=${code}`;
  captureSignInLink();
}

describe('explicit lock / sign out', () => {
  it('suppresses ambient host bootstrap token reuse after sign out', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    let revoked = false;
    daemon.on('GET /api/agents', () => revoked ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    daemon.on('POST /api/auth/logout', () => {
      revoked = true;
      return json({ logged_out: true });
    });

    const harness = renderWithWorkspace();
    await harness.ready('live');
    expect(daemon.calls.some((call) => call.headers.authorization === 'Bearer daemon-token')).toBe(true);

    let signedOut = false;
    await act(async () => {
      signedOut = await harness.value().signOut();
    });
    expect(signedOut).toBe(true);
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));

    const logoutIndex = daemon.calls.findIndex((call) => call.method === 'POST' && call.path === '/api/auth/logout');
    expect(daemon.calls[logoutIndex].headers['x-opensui-csrf']).toBeTruthy();
    const laterAuthed = daemon.calls.slice(logoutIndex + 1).filter((call) => call.headers.authorization === 'Bearer daemon-token');
    expect(laterAuthed).toEqual([]);
  });


  it('clears a pending sign-in link on explicit sign-out but allows a fresh post-lock link', async () => {
    const harness = renderWithWorkspace();
    await harness.ready('live');
    capture(FAKE_SIGN_IN_CODE);
    expect(hasPendingSignInCode()).toBe(true);

    await act(async () => { expect(await harness.value().signOut()).toBe(true); });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    expect(hasPendingSignInCode()).toBe(false);
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(0);

    expect(isExplicitlyLocked()).toBe(true);
    capture(FAKE_SIGN_IN_CODE);
    await act(async () => { await harness.value().refreshWorkspace(); });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('live'));
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1);
    expect(isExplicitlyLocked()).toBe(false);
  });


  it('never restores a deferred retryable redemption that raced explicit sign-out', async () => {
    const firstRedemption = deferred<Response>();
    let signInAttempts = 0;
    daemon.on('POST /api/auth/sign-in', (call) => {
      signInAttempts += 1;
      return signInAttempts === 1 ? firstRedemption.promise : daemon.builtIn(call);
    });
    const harness = renderWithWorkspace();
    await harness.ready('live');

    capture(FAKE_SIGN_IN_CODE);
    const refresh = harness.value().refreshWorkspace();
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1));

    const signOut = harness.value().signOut();
    await flushMicrotasks(8);
    expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(0);

    firstRedemption.resolve(json({ error: 'bad_gateway', message: 'temporary upstream failure' }, 502));
    await act(async () => {
      await refresh.catch(() => undefined);
      expect(await signOut).toBe(true);
    });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    expect(hasPendingSignInCode()).toBe(false);

    await act(async () => { expect(await harness.value().unlockDaemon('daemon-token', false)).toBe(true); });
    await act(async () => { await harness.value().refreshWorkspace().catch(() => undefined); });
    await flushMicrotasks(20);
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1);
  });

  it('keeps a second sign-out teardown authoritative through the post-lock link lifecycle', async () => {
    const harness = renderWithWorkspace();
    await harness.ready('live');

    await act(async () => { expect(await harness.value().signOut()).toBe(true); });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    capture(FAKE_SIGN_IN_CODE);
    await act(async () => { await harness.value().refreshWorkspace().catch(() => undefined); });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('live'));
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1);
    expect(isExplicitlyLocked()).toBe(false);

    const mintedLinks = await api.createSignInLinks();
    const secondCode = (mintedLinks.links.find((link) => link.kind === 'local')?.url ?? '').split('#signin=')[1] ?? '';
    expect(secondCode.length).toBeGreaterThan(0);

    const slowFailure = deferred<Response>();
    let secondAttempts = 0;
    daemon.on('POST /api/auth/sign-in', (call) => {
      secondAttempts += 1;
      return secondAttempts === 1 ? slowFailure.promise : daemon.builtIn(call);
    });
    capture(secondCode);
    const refresh = harness.value().refreshWorkspace();
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(2));

    const logoutBaseline = daemon.callsTo('POST', '/api/auth/logout').length;
    const signOut = harness.value().signOut();
    await flushMicrotasks(8);
    expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(logoutBaseline);
    slowFailure.resolve(json({ error: 'bad_gateway', message: 'temporary upstream failure' }, 502));
    await act(async () => {
      await refresh.catch(() => undefined);
      expect(await signOut).toBe(true);
    });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));

    daemon.restore('POST /api/auth/sign-in');
    await act(async () => { await harness.value().refreshWorkspace().catch(() => undefined); });
    await flushMicrotasks(30);
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(2);
    expect(harness.value().state.connectionMode).toBe('locked');
  });

  it('keeps ambient bootstrap suppressed when an explicit unlock attempt fails', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    daemon.on('GET /api/agents', () => daemon.callsTo('POST', '/api/auth/logout').length ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await act(async () => {
      expect(await harness.value().signOut()).toBe(true);
    });

    const exchangeCount = () => daemon.callsTo('POST', '/api/auth/session')
      .filter((call) => call.headers.authorization === 'Bearer daemon-token').length;
    const beforeWrongAttempt = exchangeCount();
    daemon.on('POST /api/auth/session', () => json({ error: 'unauthorized' }, 401));
    await act(async () => {
      expect(await harness.value().unlockDaemon('wrong-token', false)).toBe(false);
    });
    await waitFor(() => expect(harness.value().state.connectionMode).not.toBe('live'));
    expect(exchangeCount()).toBe(beforeWrongAttempt);
  });

  it('never surfaces a bootstrap token that a failing daemon echoes back', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    daemon.on('GET /api/agents', () => daemon.callsTo('POST', '/api/auth/logout').length ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    const harness = renderWithWorkspace();
    await harness.ready('live');
    await act(async () => {
      expect(await harness.value().signOut()).toBe(true);
    });

    daemon.on('POST /api/auth/session', () => json({ error: 'invalid bearer leaky-token-123' }, 500));
    await act(async () => {
      expect(await harness.value().unlockDaemon('leaky-token-123', false)).toBe(false);
    });
    expect(document.body.textContent ?? '').not.toContain('leaky-token-123');
    expect(JSON.stringify(harness.value().state)).not.toContain('leaky-token-123');
  });

  it('serializes an in-flight bootstrap exchange before sign-out revocation', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const harness = renderWithWorkspace();
    await harness.ready('live');

    const exchange: { release: () => void } = { release: () => undefined };
    daemon.on('GET /api/auth/session', () => json({ authenticated: false, mode: 'none' }));
    daemon.on('GET /api/auth/status', () => json({ authenticated: false, mode: 'none' }));
    daemon.on('POST /api/auth/session', () => new Promise<Response>((resolve) => {
      exchange.release = () => resolve(json({ session_id: 'raced_session', csrf_token: 'raced_csrf', expires_at: '2099-01-01T00:00:00.000Z' }));
    }));
    const baselineCalls = daemon.calls.length;
    const bootstrap = api.bootstrapAuthSession(true);
    await waitFor(() => expect(daemon.calls.slice(baselineCalls).some((call) => call.method === 'POST' && call.path === '/api/auth/session')).toBe(true));

    const signOut = harness.value().signOut();
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(daemon.calls.slice(baselineCalls).some((call) => call.method === 'POST' && call.path === '/api/auth/logout')).toBe(false);
    exchange.release();
    await bootstrap;
    await signOut;

    const ordered = daemon.calls.slice(baselineCalls)
      .filter((call) => call.method === 'POST' && ['/api/auth/session', '/api/auth/logout'].includes(call.path))
      .map((call) => call.path);
    expect(ordered.indexOf('/api/auth/logout')).toBeGreaterThan(ordered.indexOf('/api/auth/session'));
  });

  it('attempts serialized revocation even when sign-out happens before initial live hydration', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const pendingAgents: Array<() => void> = [];
    daemon.on('GET /api/agents', () => new Promise<Response>((resolve) => {
      pendingAgents.push(() => resolve(
        daemon.callsTo('POST', '/api/auth/logout').length ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents),
      ));
    }));
    const harness = renderWithWorkspace();
    expect(harness.value().state.connectionMode).toBe('connecting');

    const signOut = harness.value().signOut();
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(1));
    pendingAgents.splice(0).forEach((release) => release());
    expect(await signOut).toBe(true);
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    expect(harness.value().state.agents).toEqual([]);
  });

  it('refetches advertised guide evidence after lock and unlock restore an identical summary', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 6 } as never)];
    daemon.on('GET /api/secrets/requests', () => json([]));
    let revoked = false;
    daemon.on('GET /api/agents', () => revoked ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    daemon.on('POST /api/auth/logout', () => { revoked = true; return json({ logged_out: true }); });
    daemon.on('POST /api/auth/session', () => { revoked = false; return json({ session_id: 'fake_session', csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' }); });
    const guide = {
      pr_id: 'pr_live_7', head_sha: 'head-live-8', generation_seq: 6, summary: 'Generation six',
      risk_level: 'low', estimated_review_seconds: 45, walkthrough_steps: [], status: 'ready',
      coverage_complete: true, evidence_state: 'diff_grounded',
    };
    let calls = 0;
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => { calls += 1; return json(guide); });

    const harness = renderWithWorkspace();
    await harness.ready('live');
    await waitFor(() => expect(calls).toBe(1));
    expect(harness.value().state.prGuidesById.pr_live_7?.generation_seq).toBe(6);

    let signedOut = false;
    await act(async () => { signedOut = await harness.value().signOut(); });
    expect(signedOut).toBe(true);
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    expect(harness.value().state.prGuidesById.pr_live_7).toBeUndefined();

    // Unlock: the restored canonical summary is byte-identical, yet the evidence is refetched
    // because no stale attempt state survives the world transition.
    await act(async () => { expect(await harness.value().unlockDaemon('daemon-token', false)).toBe(true); });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('live'));
    await waitFor(() => expect(calls).toBe(2));
    expect(harness.value().state.prGuidesById.pr_live_7?.generation_seq).toBe(6);
  });
});

