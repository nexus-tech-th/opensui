import { act, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { api } from '../lib/api';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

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
});
