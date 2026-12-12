import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { CommandPalette } from '../../components/CommandPalette';
import { LeftRail } from '../../components/layout/LeftRail';
import { MobileNav } from '../../components/layout/MobileNav';
import { agent, FAKE_SIGN_IN_CODE, FakeSocket, installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { captureSignInLink, hasPendingSignInCode } from '../../lib/sign-in-link';
import { openOnAnotherDevice, OpenOnAnotherDeviceModalHost, OpenOnAnotherDevicePanel } from './OpenOnAnotherDevice';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

function truthfulExecCommand() {
  (document as unknown as { execCommand: (command: string) => boolean }).execCommand = vi.fn(() => true);
}


function documentTextAndAttributes(): string {
  const parts = [document.body.textContent ?? ''];
  document.querySelectorAll('*').forEach((element) => {
    for (const attribute of Array.from(element.attributes)) parts.push(`${attribute.name}=${attribute.value}`);
  });
  return parts.join('\n');
}

function expectNoCodeFragment(code: string): void {
  const rendered = documentTextAndAttributes();
  for (let index = 0; index <= code.length - 4; index += 1) {
    expect(rendered).not.toContain(code.slice(index, index + 4));
  }
}

describe('Open on another device', () => {
  it('loads Tailscale status without minting a sign-in code on mount', async () => {
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    expect(await screen.findByText('Tailscale is ready')).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/remote-access')).toHaveLength(1);
    expect(daemon.callsTo('POST', '/api/auth/sign-in-links')).toHaveLength(0);
  });

  it('mints on demand, shows a QR image and truncated link, and never prints the full code into the DOM', async () => {
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    fireEvent.click(await screen.findByRole('button', { name: 'Show sign-in code' }));
    expect(await screen.findByAltText('QR code for opening OpenSUI on another device')).toBeTruthy();
    expect(screen.getByText(/Works once · expires in/)).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/auth/sign-in-links')).toHaveLength(1);
    expectNoCodeFragment('tq1Zx7Qv2Lp9Rw4Ty8Km6Bn3H');
    expectNoCodeFragment('lq1Ue8Sa5Rc1Wb9Gd4Xh6Jk2');
    expect(document.body.textContent ?? '').toContain('#signin=•••');
    expect(document.body.textContent ?? '').not.toContain('tq1Zx7');
  });


  it('counts down from client receipt time when the server clock is ahead', async () => {
    daemon.on('POST /api/auth/sign-in-links', () => {
      // The daemon's clock is two seconds ahead of this browser. ttl_seconds is the only
      // trustworthy fresh lifetime; the absolute server timestamp remains an upper clamp.
      const serverExpiresAt = new Date(Date.now() + 902_000).toISOString();
      return json({
        expires_at: serverExpiresAt,
        ttl_seconds: 900,
        links: [{ kind: 'tailscale', url: 'http://100.80.42.103:4310/#signin=skewed_clock_code_0123456789' }],
        remote_access: daemon.data.remoteAccess,
      });
    });
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    fireEvent.click(await screen.findByRole('button', { name: 'Show sign-in code' }));
    expect((await screen.findByText(/Works once · expires in/)).textContent).toContain('expires in 15:00');
    expect(document.body.textContent).not.toContain('expires in 15:01');
  });

  it('replaces an expired code with the New code action', async () => {
    daemon.on('POST /api/auth/sign-in-links', () => json({
      expires_at: new Date(Date.now() - 1000).toISOString(),
      ttl_seconds: 900,
      links: [{ kind: 'tailscale', url: 'http://100.80.42.103:4310/#signin=expired_signin_code_0123456789' }],
      remote_access: daemon.data.remoteAccess,
    }));
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    fireEvent.click(await screen.findByRole('button', { name: 'Show sign-in code' }));
    expect(await screen.findByText('This code expired')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'New code' })).toBeTruthy();
    expect(screen.queryByAltText('QR code for opening OpenSUI on another device')).toBeNull();
  });


  it.each([
    {
      state: 'off' as const,
      detail: null,
      title: 'Tailscale is off',
      copy: 'Access over Tailscale is turned off for this OpenSUI (--tailscale off).',
    },
    {
      state: 'not_connected' as const,
      detail: 'Backend state: NeedsLogin',
      title: 'Tailscale isn’t connected',
      copy: 'Tailscale is installed but not connected. On the computer running OpenSUI, run sudo tailscale up. Backend state: NeedsLogin',
    },
    {
      state: 'error' as const,
      detail: 'tailscaled socket timed out',
      title: 'Tailscale status couldn’t be checked',
      copy: 'tailscaled socket timed out',
    },
  ])('shows the $state state honestly', async ({ state, detail, title, copy }) => {
    daemon.data.remoteAccess.tailscale = { state, url: null, ipv4: null, ipv6: null, dns_name: null, detail };
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    expect(await screen.findByText(title)).toBeTruthy();
    expect(document.body.textContent).toContain(copy);
  });

  it('uses a canned ready QR and fake countdown in demo mode without any daemon mint', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('demo');
    expect(await screen.findByAltText('QR code for opening OpenSUI on another device')).toBeTruthy();
    expect(screen.getByText(/Works once · expires in/)).toBeTruthy();
    expect(screen.getByText('Demo preview')).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/remote-access')).toHaveLength(0);
    expect(daemon.callsTo('POST', '/api/auth/sign-in-links')).toHaveLength(0);
  });

  it('copies a one-time local sign-in link through the clipboard fallback', async () => {
    let copiedText = '';
    (document as unknown as { execCommand: (command: string) => boolean }).execCommand = vi.fn(() => {
      copiedText = document.activeElement instanceof HTMLTextAreaElement ? document.activeElement.value : '';
      return true;
    });
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    fireEvent.click(await screen.findByRole('button', { name: 'Copy sign-in link' }));
    expect(await screen.findByText('Sign-in link copied. It works once within 15 minutes.')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/auth/sign-in-links')).toHaveLength(1);
    expect(copiedText).toContain('http://127.0.0.1:4310/#signin=lq1Ue8Sa5Rc1Wb9Gd4Xh6Jk2');
    expect(copiedText).not.toContain('tq1Zx7');
  });

  it('shows the not-installed state with the exact recovery link', async () => {
    daemon.data.remoteAccess.tailscale = { state: 'not_installed', url: null, ipv4: null, ipv6: null, dns_name: null, detail: null };
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    expect(await screen.findByText('Tailscale isn’t installed on this computer')).toBeTruthy();
    expect(screen.getByText("Install Tailscale on this computer and on your other device (it's free). OpenSUI finds it on its own, with nothing to set up.")).toBeTruthy();
    expect(screen.getByRole('link', { name: /Get Tailscale/ }).getAttribute('href')).toBe('https://tailscale.com/download');
  });

  it.each([404, 405])('explains older daemons without pretending that links are available (%i)', async (status) => {
    if (status === 404) daemon.useOlderDaemon();
    else daemon.on('GET /api/remote-access', () => json({ error: 'method_not_allowed' }, 405));
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    expect(await screen.findByText(/Opening on other devices needs a newer OpenSUI/)).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Show sign-in code' })).toBeNull();
  });

  it('older-daemon mode removes every easy-access endpoint together', async () => {
    daemon.useOlderDaemon();
    for (const [method, path] of [
      ['POST', '/api/auth/sign-in'],
      ['POST', '/api/auth/sign-in-links'],
      ['GET', '/api/remote-access'],
      ['POST', '/api/auth/sessions/revoke-all'],
    ] as const) {
      const response = await daemon.fetch(`http://daemon.test${path}`, {
        method,
        headers: { 'content-type': 'application/json', authorization: 'Bearer daemon-test-token' },
        body: method === 'POST' ? '{}' : undefined,
      });
      expect(response.status, `${method} ${path}`).toBe(404);
    }
  });

  it('requires confirmation before revoke-all, closes the websocket, and never depends on logout', async () => {
    daemon.on('POST /api/auth/logout', () => { throw new TypeError('network down after revoke'); });
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
    act(() => FakeSocket.latest().open());

    fireEvent.click(await screen.findByRole('button', { name: 'Sign out of all browsers' }));
    expect(daemon.callsTo('POST', '/api/auth/sessions/revoke-all')).toHaveLength(0);
    fireEvent.click(screen.getByRole('button', { name: 'Yes, sign out everywhere' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/sessions/revoke-all')).toHaveLength(1));
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(0);
    expect(FakeSocket.latest().closed).toBe(true);
    expect(harness.value().state.notices.some((notice) => notice.message.includes('Server-side sign-out could not be confirmed'))).toBe(false);
  });




  it('preserves reconnect catch-up hydration when revoke-all fails during websocket backoff', async () => {
    daemon.on('POST /api/auth/sessions/revoke-all', () => json({ error: 'temporary', message: 'temporary failure' }, 500));
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    await waitFor(() => expect(FakeSocket.instances.length).toBe(1));

    const first = FakeSocket.latest();
    act(() => first.open());
    act(() => first.drop());
    expect(FakeSocket.instances.length).toBe(1);

    let revoked: boolean | undefined;
    await act(async () => { revoked = await harness.value().signOutEverywhere(); });
    expect(revoked).toBe(false);
    await waitFor(() => expect(FakeSocket.instances.length).toBe(2));

    const agentsBefore = daemon.callsTo('GET', '/api/agents').length;
    act(() => FakeSocket.latest().open());
    await waitFor(() => expect(daemon.callsTo('GET', '/api/agents').length).toBeGreaterThan(agentsBefore));
  });

  it('keeps websocket events flowing when revoke-all fails while the workspace stays live', async () => {
    daemon.on('POST /api/auth/sessions/revoke-all', () => json({ error: 'temporary', message: 'temporary failure' }, 500));
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    await waitFor(() => expect(FakeSocket.instances).toHaveLength(1));
    const first = FakeSocket.latest();
    const liveStatus = () => harness.value().state.agents.find((item) => item.id === 'live_agent')?.status;
    const statusChange = { type: 'agent_status_changed', agent_id: 'live_agent', active_children: 0 };
    act(() => first.open());
    act(() => first.emit({ ...statusChange, status: 'CODING' }));
    expect(liveStatus()).toBe('CODING');

    fireEvent.click(await screen.findByRole('button', { name: 'Sign out of all browsers' }));
    fireEvent.click(screen.getByRole('button', { name: 'Yes, sign out everywhere' }));
    // The auth epoch changed synchronously, even though the old socket is still open.
    expect(first.closed).toBe(false);
    act(() => first.emit({ ...statusChange, status: 'PAUSED' }));
    expect(liveStatus()).toBe('CODING');
    expect(await screen.findByText('Couldn’t sign out everywhere. Try again.')).toBeTruthy();
    expect(harness.value().state.connectionMode).toBe('live');

    // The notice can render before the socket effect runs. Open the replacement and
    // observe its catch-up snapshot before sending the next live event.
    await waitFor(() => expect(FakeSocket.instances).toHaveLength(2));
    const socketAfterFailure = FakeSocket.latest();
    expect(first.closed).toBe(true);
    expect(socketAfterFailure.closed).toBe(false);
    daemon.data.agents = [agent({ status: 'VERIFYING' })];
    act(() => socketAfterFailure.open());
    await waitFor(() => expect(liveStatus()).toBe('VERIFYING'));
    expect(harness.value().state).toMatchObject({ connectionMode: 'live', liveSocket: 'open' });
    act(() => socketAfterFailure.emit({ ...statusChange, status: 'PAUSED' }));
    expect(liveStatus()).toBe('PAUSED');
  });


  it('never restores a deferred retryable redemption that raced revoke-all', async () => {
    let resolveFirstRedemption!: (response: Response) => void;
    const firstRedemption = new Promise<Response>((resolve) => { resolveFirstRedemption = resolve; });
    let signInAttempts = 0;
    daemon.on('POST /api/auth/sign-in', (call) => {
      signInAttempts += 1;
      return signInAttempts === 1 ? firstRedemption : daemon.builtIn(call);
    });
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');

    window.location.hash = `#signin=${FAKE_SIGN_IN_CODE}`;
    captureSignInLink();
    const refresh = harness.value().refreshWorkspace();
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1));

    const revoke = harness.value().signOutEverywhere();
    await act(async () => { await Promise.resolve(); });
    expect(daemon.callsTo('POST', '/api/auth/sessions/revoke-all')).toHaveLength(0);

    resolveFirstRedemption(json({ error: 'bad_gateway', message: 'temporary upstream failure' }, 502));
    await act(async () => {
      await refresh.catch(() => undefined);
      expect(await revoke).toBe(true);
    });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    expect(hasPendingSignInCode()).toBe(false);

    daemon.restore('POST /api/auth/sign-in');
    await act(async () => { await harness.value().refreshWorkspace().catch(() => undefined); });
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1);
    expect(harness.value().state.connectionMode).toBe('locked');
  });

  it('cannot sign back in with a retry-preserved code after another browser revokes all sessions', async () => {
    let firstAttempt = true;
    daemon.on('POST /api/auth/sign-in', (call) => {
      if (firstAttempt) {
        firstAttempt = false;
        return json({ error: 'bad_gateway', message: 'temporary upstream failure' }, 502);
      }
      return daemon.builtIn(call);
    });
    const harness = renderWithWorkspace();
    await harness.ready('live');

    window.location.hash = `#signin=${FAKE_SIGN_IN_CODE}`;
    captureSignInLink();
    await act(async () => { await harness.value().refreshWorkspace().catch(() => undefined); });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1));
    expect(hasPendingSignInCode()).toBe(true);

    // Another browser (or `opensui signout --all`) revokes every session. This browser's local
    // teardown generation never advances; the daemon must invalidate the unused link itself.
    const revoke = await daemon.fetch('http://daemon.test/api/auth/sessions/revoke-all', {
      method: 'POST',
      headers: { 'content-type': 'application/json', authorization: 'Bearer daemon-test-token' },
      body: '{}',
    });
    expect(revoke.status).toBe(200);

    await act(async () => { await harness.value().refreshWorkspace().catch(() => undefined); });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(2);
    expect(hasPendingSignInCode()).toBe(false);
  });

  it('clears a retry-preserved sign-in code when revoke-all succeeds', async () => {
    daemon.on('POST /api/auth/sign-in', () => json({ error: 'bad_gateway', message: 'temporary upstream failure' }, 502));
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');

    window.location.hash = `#signin=${FAKE_SIGN_IN_CODE}`;
    captureSignInLink();
    await act(async () => { await harness.value().refreshWorkspace(); });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1));
    expect(hasPendingSignInCode()).toBe(true);

    fireEvent.click(await screen.findByRole('button', { name: 'Sign out of all browsers' }));
    fireEvent.click(screen.getByRole('button', { name: 'Yes, sign out everywhere' }));
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    expect(hasPendingSignInCode()).toBe(false);

    await act(async () => { await harness.value().refreshWorkspace(); });
    expect(daemon.callsTo('POST', '/api/auth/sign-in')).toHaveLength(1);
    expect(harness.value().state.connectionMode).toBe('locked');
  });

  it('leaves the live session untouched when revoke-all itself fails', async () => {
    daemon.on('POST /api/auth/sessions/revoke-all', () => json({ error: 'temporary', message: 'temporary failure' }, 500));
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    fireEvent.click(await screen.findByRole('button', { name: 'Sign out of all browsers' }));
    fireEvent.click(screen.getByRole('button', { name: 'Yes, sign out everywhere' }));
    expect(await screen.findByText('Couldn’t sign out everywhere. Try again.')).toBeTruthy();
    expect(harness.value().state.connectionMode).toBe('live');
    expect(daemon.callsTo('POST', '/api/auth/logout')).toHaveLength(0);
  });

  it('closes the modal automatically when sign-out-everywhere locks the workspace', async () => {
    const harness = renderWithWorkspace(<OpenOnAnotherDeviceModalHost />);
    await harness.ready('live');
    act(() => openOnAnotherDevice());
    expect(await screen.findByRole('dialog', { name: 'Open on another device' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Sign out of all browsers' }));
    fireEvent.click(screen.getByRole('button', { name: 'Yes, sign out everywhere' }));
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Open on another device' })).toBeNull());
  });

  it('opens as a modal from the command palette', async () => {
    const harness = renderWithWorkspace(<><CommandPalette /><OpenOnAnotherDeviceModalHost /></>);
    await harness.ready('live');
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    fireEvent.change(await screen.findByLabelText('Search commands'), { target: { value: 'another device' } });
    fireEvent.keyDown(window, { key: 'Enter' });
    expect(await screen.findByRole('dialog', { name: 'Open on another device' })).toBeTruthy();
    fireEvent.keyDown(document, { key: 'Escape' });
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Open on another device' })).toBeNull());
  });

  it('has an always-visible desktop rail action and a mobile More-sheet action', async () => {
    const harness = renderWithWorkspace(<><LeftRail /><MobileNav /></>);
    await harness.ready('live');
    expect(screen.getByRole('button', { name: 'Open on another device' })).toBeTruthy();
    const bar = screen.getByRole('navigation', { name: 'Mobile navigation' });
    expect(bar.textContent).not.toContain('Open');
    fireEvent.click(screen.getByRole('button', { name: 'More' }));
    expect(await screen.findByRole('menuitem', { name: 'Open on another device' })).toBeTruthy();
  });
});
