import { fireEvent, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { CommandPalette } from '../../components/CommandPalette';
import { LeftRail } from '../../components/layout/LeftRail';
import { MobileNav } from '../../components/layout/MobileNav';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { OpenOnAnotherDevicePanel } from './OpenOnAnotherDevice';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

function truthfulExecCommand() {
  (document as unknown as { execCommand: (command: string) => boolean }).execCommand = vi.fn(() => true);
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
    expect(document.body.textContent ?? '').not.toContain('minted_tailscale_code_1_0123456789');
    expect(document.body.textContent ?? '').not.toContain('minted_local_code_1_0123456789');
    expect(document.body.textContent ?? '').toContain('…');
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
    expect(copiedText).toContain('http://127.0.0.1:4310/#signin=minted_local_code_1_0123456789');
    expect(copiedText).not.toContain('minted_tailscale_code');
  });

  it('shows the not-installed state with the exact recovery link', async () => {
    daemon.data.remoteAccess.tailscale = { state: 'not_installed', url: null, ipv4: null, ipv6: null, dns_name: null, detail: null };
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    expect(await screen.findByText('Tailscale isn’t installed on this computer')).toBeTruthy();
    expect(screen.getByText("Install Tailscale on this computer and on your other device (it's free). OpenSUI finds it on its own, with nothing to set up.")).toBeTruthy();
    expect(screen.getByRole('link', { name: /Get Tailscale/ }).getAttribute('href')).toBe('https://tailscale.com/download');
  });

  it('explains older daemons without pretending that links are available', async () => {
    daemon.on('GET /api/remote-access', () => json({ error: 'not_found' }, 404));
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    expect(await screen.findByText(/Opening on other devices needs a newer OpenSUI/)).toBeTruthy();
  });

  it('requires confirmation before revoke-all and leaves this browser locked', async () => {
    const harness = renderWithWorkspace(<OpenOnAnotherDevicePanel />);
    await harness.ready('live');
    fireEvent.click(await screen.findByRole('button', { name: 'Sign out of all browsers' }));
    expect(daemon.callsTo('POST', '/api/auth/sessions/revoke-all')).toHaveLength(0);
    daemon.on('GET /api/agents', () => daemon.callsTo('POST', '/api/auth/sessions/revoke-all').length ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    fireEvent.click(screen.getByRole('button', { name: 'Yes, sign out everywhere' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/auth/sessions/revoke-all')).toHaveLength(1));
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
  });

  it('opens as a modal from the command palette', async () => {
    const harness = renderWithWorkspace(<CommandPalette />);
    await harness.ready('live');
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    fireEvent.change(await screen.findByLabelText('Search commands'), { target: { value: 'another device' } });
    fireEvent.keyDown(window, { key: 'Enter' });
    expect(await screen.findByRole('dialog', { name: 'Open on another device' })).toBeTruthy();
    fireEvent.keyDown(document, { key: 'Escape' });
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Open on another device' })).toBeNull());
  });

  it('has always-visible desktop rail and mobile tab entry points', async () => {
    const harness = renderWithWorkspace(<><LeftRail /><MobileNav /></>);
    await harness.ready('live');
    expect(screen.getAllByRole('button', { name: 'Open on another device' }).length).toBeGreaterThanOrEqual(2);
  });
});
