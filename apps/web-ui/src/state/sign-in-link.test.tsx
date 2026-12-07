import { act, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { ToastStack } from '../components/ui/ToastStack';
import { UnlockCard } from '../features/auth/UnlockCard';
import { api } from '../lib/api';
import { captureSignInLink, getSignInLinkProblem, hasPendingSignInCode } from '../lib/sign-in-link';
import { FAKE_SIGN_IN_CODE, installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';

let daemon: FakeDaemon;
const INVALID_CODE = 'used_signin_code_0123456789';

function capture(code: string) {
  window.location.hash = `#signin=${code}`;
  captureSignInLink();
}

beforeEach(() => {
  daemon = installFakeDaemon();
});

describe('sign-in link capture and redemption', () => {
  it('strips #signin before rendering and redeems it into a live workspace without exposing the code', async () => {
    capture(FAKE_SIGN_IN_CODE);
    expect(window.location.hash).toBe('');
    expect(window.location.href).not.toContain(FAKE_SIGN_IN_CODE);

    const harness = renderWithWorkspace(<ToastStack />);
    await harness.ready('live');
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1);
    expect(daemon.callsTo('POST', '/api/auth/sign-in')[0].body).toEqual({ code: FAKE_SIGN_IN_CODE });
    await waitFor(() => expect(screen.getByText("You're signed in.")).toBeTruthy());
    expect(document.body.textContent ?? '').not.toContain(FAKE_SIGN_IN_CODE);
  });

  it('keeps a malformed fragment out of redemption and treats it as expired', () => {
    capture('not valid!');
    expect(hasPendingSignInCode()).toBe(false);
    expect(getSignInLinkProblem()).toBe('link_expired');
    expect(window.location.href).not.toContain('not%20valid');
  });

  it('shows the expired-link alert on the lock screen after a definitive invalid redemption', async () => {
    capture(INVALID_CODE);
    renderWithWorkspace(<UnlockCard />);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1));
    expect((await screen.findByRole('alert')).textContent).toContain('That sign-in link has expired or was already used.');
    expect(screen.getAllByText('opensui link').length).toBeGreaterThan(0);
    expect(document.body.textContent ?? '').not.toContain(INVALID_CODE);
  });

  it('shows no expired-link alert when another valid sign-in path succeeds', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    capture(INVALID_CODE);
    const harness = renderWithWorkspace(<UnlockCard />);
    await harness.ready('live');
    expect(screen.queryByText(/sign-in link has expired/)).toBeNull();
    expect(getSignInLinkProblem()).toBeNull();
  });

  it('retries the untouched code after a network failure', async () => {
    let offline = true;
    daemon.on('POST /api/auth/sign-in', async (call) => {
      if (offline) throw new TypeError('network down');
      return daemon.builtIn(call);
    });
    capture(FAKE_SIGN_IN_CODE);
    const harness = renderWithWorkspace();
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1));
    expect(hasPendingSignInCode()).toBe(true);

    offline = false;
    await act(async () => { await harness.value().refreshWorkspace(); });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('live'));
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(2);
  });

  it('keeps the code after an auth-world 409 so the replacement world can consume it', async () => {
    let conflict = true;
    daemon.on('POST /api/auth/sign-in', (call) => conflict
      ? json({ error: 'auth_world_mismatch', message: 'daemon restarted' }, 409)
      : daemon.builtIn(call));
    capture(FAKE_SIGN_IN_CODE);
    const harness = renderWithWorkspace();
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1));
    expect(hasPendingSignInCode()).toBe(true);

    conflict = false;
    await act(async () => { await api.bootstrapAuthSession(true); });
    expect(hasPendingSignInCode()).toBe(false);
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(2);
  });


  it('does not clear an existing session when a public sign-in code is rejected', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    await api.createAuthSession('daemon-token');
    const before = api.captureRevocationCredentials();
    await expect(api.signInWithLinkCode(INVALID_CODE)).rejects.toMatchObject({ status: 401, code: 'sign_in_link_invalid' });
    expect(api.captureRevocationCredentials()).toEqual(before);
  });

  it('uses the exact wire methods for sign-in, link minting, remote access, and revoke-all', async () => {
    await api.signInWithLinkCode(FAKE_SIGN_IN_CODE);
    await api.createSignInLinks();
    await api.getRemoteAccess();
    await api.revokeAllSessions();
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1);
    expect(daemon.callsTo('POST', '/api/auth/sign-in-links')).toHaveLength(1);
    expect(daemon.callsTo('GET', '/api/remote-access')).toHaveLength(1);
    expect(daemon.callsTo('POST', '/api/auth/sessions/revoke-all')).toHaveLength(1);
    expect(daemon.callsTo('POST', '/api/auth/sign-in-links')[0].body).toEqual({});
    expect(daemon.callsTo('POST', '/api/auth/sessions/revoke-all')[0].body).toEqual({});
  });
});
