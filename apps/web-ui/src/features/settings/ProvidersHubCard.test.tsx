import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { installFakeDaemon, json, providerInstance, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { useState } from 'react';
import { ProvidersHubCard } from './ProvidersHubCard';
import { ProviderLoginModal } from './ProviderLoginModal';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

async function renderHub() {
  const harness = renderWithWorkspace(<ProvidersHubCard />);
  await harness.ready('live');
  await waitFor(() => expect(document.querySelector('[data-provider-instance="pi_claude"]')).toBeTruthy());
  return harness;
}

function cardForProvider(name: string): HTMLElement {
  const card = screen.getByText(name).closest('[data-provider-instance]');
  expect(card).not.toBeNull();
  return card as HTMLElement;
}

function openActions(card: HTMLElement, name = 'Claude Code') {
  fireEvent.click(within(card).getByRole('button', { name: `More actions for ${name}` }));
  return within(card).getByRole('menu', { name: `Actions for ${name}` });
}

describe('ProvidersHubCard and ProviderLoginModal', () => {
  it('adds a local endpoint provider with a write-only vault API key and redaction-safe client route', async () => {
    await renderHub();
    fireEvent.click(screen.getByRole('button', { name: /Add provider/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Add provider' }));
    fireEvent.change(dialog.getByLabelText('Provider type'), { target: { value: 'ollama' } });
    fireEvent.change(dialog.getByLabelText('Display name'), { target: { value: 'Workstation Ollama' } });
    fireEvent.change(dialog.getByLabelText(/Base URL/), { target: { value: 'http://127.0.0.1:11434/v1' } });
    fireEvent.change(dialog.getByLabelText(/API key/), { target: { value: 'sk-local-secret' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Add provider' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances')).toHaveLength(1));
    const body = daemon.callsTo('POST', '/api/provider-instances')[0].body as Record<string, unknown>;
    expect(body.provider_id).toBe('ollama');
    expect(body.display_name).toBe('Workstation Ollama');
    expect(body.base_url).toBe('http://127.0.0.1:11434/v1');
    expect(body.api_key).toBe('sk-local-secret');
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Add provider' })).toBeNull());
  });

  it('starts device login, opens/copies links, submits a callback URL, and clears the secret input immediately', async () => {
    const open = vi.spyOn(window, 'open').mockImplementation(() => null);
    await renderHub();
    const card = screen.getByText('Claude Code').closest('[data-provider-instance]') as HTMLElement;
    fireEvent.click(within(card).getByRole('button', { name: /Sign in/ }));
    const dialog = within(await screen.findByRole('dialog', { name: /Sign in to Claude Code/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Start interactive login' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/login/start')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/login/start')[0].body).not.toHaveProperty('use_oauth_tunnel');
    expect(await dialog.findByText('ABCD-EFGH')).toBeTruthy();
    fireEvent.click(dialog.getByRole('button', { name: /Open in browser/ }));
    expect(open).toHaveBeenCalledWith('https://provider.example/login', '_blank', 'noopener,noreferrer');
    expect(dialog.getByRole('button', { name: /Copy login link/ })).toBeTruthy();

    const input = dialog.getByLabelText(/Paste callback URL or manual code/) as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'https://127.0.0.1:4310/callback?code=secret-code' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Submit sign-in proof' }));
    expect(input.value).toBe('');
    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/login/login_live/submit')).toHaveLength(1));
    expect((daemon.callsTo('POST', '/api/provider-instances/pi_claude/login/login_live/submit')[0].body as Record<string, unknown>).callback_url).toContain('secret-code');
    expect(await dialog.findByText(/Signed in as owner@example.com/)).toBeTruthy();
    open.mockRestore();
  });


  it('cancels an active hosted login when the modal is closed', async () => {
    await renderHub();
    const card = screen.getByText('Claude Code').closest('[data-provider-instance]') as HTMLElement;
    fireEvent.click(within(card).getByRole('button', { name: /Sign in/ }));
    const dialog = within(await screen.findByRole('dialog', { name: /Sign in to Claude Code/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Start interactive login' }));
    expect(await dialog.findByText('ABCD-EFGH')).toBeTruthy();

    fireEvent.click(dialog.getByRole('button', { name: 'Close provider sign-in' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/login/login_live/submit')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/login/login_live/submit')[0].body).toEqual({ cancel: true });
    await waitFor(() => expect(screen.queryByRole('dialog', { name: /Sign in to Claude Code/ })).toBeNull());
  });


  it('cancels a login session that finishes starting after the modal was closed', async () => {
    const releaseStart: Array<() => void> = [];
    daemon.on('POST /api/provider-instances/pi_claude/login/start', () => new Promise<Response>((resolve) => {
      releaseStart.push(() => resolve(json({
        session: {
          session_id: 'login_race',
          instance_id: 'pi_claude',
          provider_id: 'claude-code',
          method: 'device_code',
          status: 'awaiting_user',
          authorization_url: 'https://provider.example/login',
          device_code: 'RACE-CODE',
          callback_port: null,
          oauth_tunnel_session_id: null,
          instructions: 'Open the link and enter the device code.',
          output_tail: [],
          account_label: null,
          expires_at: '2099-01-01T00:00:00.000Z',
          error: null,
        },
      })));
    }));
    await renderHub();
    const card = screen.getByText('Claude Code').closest('[data-provider-instance]') as HTMLElement;
    fireEvent.click(within(card).getByRole('button', { name: /Sign in/ }));
    const dialog = within(await screen.findByRole('dialog', { name: /Sign in to Claude Code/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Start interactive login' }));
    fireEvent.click(dialog.getByRole('button', { name: 'Close provider sign-in' }));
    await waitFor(() => expect(screen.queryByRole('dialog', { name: /Sign in to Claude Code/ })).toBeNull());

    expect(releaseStart).toHaveLength(1);
    releaseStart[0]();
    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/login/login_race/submit')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/login/login_race/submit')[0].body).toEqual({ cancel: true });
  });

  it('stores a vault key without echoing it back, probes, signs out, and removes an account after explicit menu confirmation', async () => {
    await renderHub();
    const card = cardForProvider('Claude Code');

    let menu = openActions(card);
    fireEvent.click(within(menu).getByRole('menuitem', { name: /Configure \/ API key/ }));
    const editor = within(await screen.findByRole('dialog', { name: /Configure Claude Code/ }));
    fireEvent.change(editor.getByLabelText(/API key/), { target: { value: 'sk-rotate-me' } });
    fireEvent.click(editor.getByRole('button', { name: 'Save provider' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/provider-instances/pi_claude')).toHaveLength(1));
    const patch = daemon.callsTo('PATCH', '/api/provider-instances/pi_claude')[0];
    expect((patch.body as Record<string, unknown>).api_key).toBe('sk-rotate-me');
    expect(patch.rawBody).toContain('sk-rotate-me');
    await waitFor(() => expect(screen.queryByRole('dialog', { name: /Configure Claude Code/ })).toBeNull());

    menu = openActions(card);
    fireEvent.click(within(menu).getByRole('menuitem', { name: /Test connection/ }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/probe')).toHaveLength(1));

    menu = openActions(card);
    fireEvent.click(within(menu).getByRole('menuitem', { name: /Sign out/ }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/logout')).toHaveLength(1));

    menu = openActions(card);
    fireEvent.click(within(menu).getByRole('menuitem', { name: /Remove…/ }));
    expect(daemon.callsTo('DELETE', '/api/provider-instances/pi_claude')).toHaveLength(0);
    fireEvent.click(within(card).getByRole('menuitem', { name: /Confirm remove/ }));
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/provider-instances/pi_claude')).toHaveLength(1));
  });

  it('uses exactly one state-driven primary action per provider row', async () => {
    daemon.data.providerInstances = [
      providerInstance(),
      providerInstance({ id: 'pi_expired', display_name: 'Expired Provider', auth_state: 'expired', is_default: false }),
      providerInstance({ id: 'pi_error', display_name: 'Error Provider', auth_state: 'error', is_default: false, last_error: 'probe failed' }),
      providerInstance({ id: 'pi_pending', display_name: 'Pending Provider', auth_state: 'pending', is_default: false }),
      providerInstance({ id: 'pi_signed_in', display_name: 'Healthy Provider', auth_state: 'signed_in', account_label: 'owner@example.com', is_default: false }),
    ];
    await renderHub();

    expect(within(cardForProvider('Claude Code')).getByRole('button', { name: 'Sign in' })).toBeTruthy();
    expect(within(cardForProvider('Expired Provider')).getByRole('button', { name: 'Re-auth' })).toBeTruthy();
    expect(within(cardForProvider('Error Provider')).getByRole('button', { name: 'Retest' })).toBeTruthy();
    expect(within(cardForProvider('Pending Provider')).getByRole('button', { name: 'Continue sign-in' })).toBeTruthy();
    const healthyConfigure = within(cardForProvider('Healthy Provider')).getByRole('button', { name: 'Configure' }) as HTMLButtonElement;
    expect(healthyConfigure.className).toContain('outline-button');
    expect(healthyConfigure.className).not.toContain('cute-button');
    expect(within(cardForProvider('Healthy Provider')).getByText('Signed in · owner@example.com')).toBeTruthy();
  });

  it('closes the overflow menu with Escape and outside press without deleting the account', async () => {
    await renderHub();
    const card = cardForProvider('Claude Code');
    const trigger = within(card).getByRole('button', { name: 'More actions for Claude Code' });

    fireEvent.click(trigger);
    expect(within(card).getByRole('menu', { name: 'Actions for Claude Code' })).toBeTruthy();
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(within(card).queryByRole('menu')).toBeNull();
    expect(document.activeElement).toBe(trigger);

    fireEvent.click(trigger);
    fireEvent.pointerDown(document.body);
    expect(within(card).queryByRole('menu')).toBeNull();
    expect(daemon.callsTo('DELETE', '/api/provider-instances/pi_claude')).toHaveLength(0);
  });

  it('keeps provider section tabs keyboard navigable with roving focus', async () => {
    await renderHub();
    const tablist = screen.getByRole('tablist', { name: 'Provider settings tabs' });
    expect(screen.getByRole('tab', { name: 'Connected accounts & providers' })).toHaveProperty('tabIndex', 0);

    fireEvent.keyDown(tablist, { key: 'ArrowRight' });
    const registryTab = screen.getByRole('tab', { name: 'ACP agent registry' });
    expect(registryTab.getAttribute('aria-selected')).toBe('true');
    expect(registryTab).toHaveProperty('tabIndex', 0);
    expect(document.activeElement).toBe(registryTab);
    expect(screen.getByRole('tabpanel', { name: 'ACP agent registry' })).toBeTruthy();

    fireEvent.keyDown(tablist, { key: 'ArrowLeft' });
    expect(screen.getByRole('tab', { name: 'Connected accounts & providers' }).getAttribute('aria-selected')).toBe('true');
  });

  it('exposes registry uninstall, disable, pin, and reset controls through the daemon routes', async () => {
    await renderHub();
    fireEvent.click(screen.getByRole('tab', { name: /ACP agent registry/ }));
    expect(await screen.findByText('Official Zed ACP registry')).toBeTruthy();
    const claudeCard = document.querySelector('[data-acp-agent="claude-code"]') as HTMLElement;
    fireEvent.click(within(claudeCard).getByRole('button', { name: /^Uninstall$/ }));
    fireEvent.click(within(claudeCard).getByRole('button', { name: /Confirm uninstall/ }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/claude-code/uninstall')).toHaveLength(1));

    fireEvent.click(within(claudeCard).getByRole('button', { name: /^Disable$/ }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/acp/registry/claude-code/config').length).toBeGreaterThan(0));
    expect(daemon.callsTo('PATCH', '/api/acp/registry/claude-code/config').at(-1)?.body).toMatchObject({ disabled: true });
    fireEvent.click(within(claudeCard).getByRole('button', { name: /Pin v1.0.0/ }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/acp/registry/claude-code/config').at(-1)?.body).toMatchObject({ pinned_version: '1.0.0' }));
  });

  it('auto-starts interactive login once and invokes onSignedIn when completed', async () => {
    daemon.establishSession();
    const onSignedIn = vi.fn();
    const onClose = vi.fn();
    const onInstance = vi.fn();
    const instance = providerInstance({
      id: 'pi_ag',
      provider_id: 'acp:antigravity-acp',
      display_name: 'Google Antigravity',
      auth_method: 'cli_hosted',
    });
    daemon.data.providerInstances = [instance];

    let setOpenModal!: (open: boolean) => void;
    function Gate() {
      const [open, setOpen] = useState(false);
      setOpenModal = setOpen;
      return (
        <ProviderLoginModal
          instance={open ? instance : null}
          autoStart
          onClose={onClose}
          onInstance={onInstance}
          onSignedIn={onSignedIn}
        />
      );
    }

    const harness = renderWithWorkspace(<Gate />);
    await harness.ready('live');
    act(() => setOpenModal(true));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_ag/login/start')).toHaveLength(1));
    const dialog = within(await screen.findByRole('dialog', { name: /Sign in to Google Antigravity/ }));
    const input = await dialog.findByLabelText(/Paste callback URL or manual code/) as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'raw-auth-code-xyz' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Submit sign-in proof' }));

    await waitFor(() => expect(onSignedIn).toHaveBeenCalledTimes(1));
    expect(onSignedIn).toHaveBeenCalledWith(expect.objectContaining({ id: 'pi_ag', auth_state: 'signed_in' }));
  });

  it('cancels an active login session on forced unmount', async () => {
    daemon.establishSession();
    const instance = providerInstance({
      id: 'pi_force_unmount',
      provider_id: 'acp:antigravity-acp',
      display_name: 'Google Antigravity',
      auth_method: 'cli_hosted',
    });
    daemon.data.providerInstances = [instance];

    let setOpenModal!: (open: boolean) => void;
    function Gate() {
      const [open, setOpen] = useState(false);
      setOpenModal = setOpen;
      return (
        <ProviderLoginModal
          instance={open ? instance : null}
          autoStart
          onClose={vi.fn()}
          onInstance={vi.fn()}
        />
      );
    }

    const harness = renderWithWorkspace(<Gate />);
    await harness.ready('live');
    act(() => setOpenModal(true));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_force_unmount/login/start')).toHaveLength(1));
    await screen.findByLabelText(/Paste callback URL or manual code/);

    harness.view.unmount();
    await waitFor(() => {
      const submits = daemon.callsTo('POST', '/api/provider-instances/pi_force_unmount/login/login_live/submit');
      expect(submits).toHaveLength(1);
      expect(submits[0].body).toEqual({ cancel: true });
    });
  });

  it('guards against pasting the sign-in URL, normalizes scheme-less callbacks, and supports Try again after failure', async () => {
    daemon.establishSession();
    const instance = providerInstance({
      id: 'pi_retry',
      provider_id: 'acp:antigravity-acp',
      display_name: 'Google Antigravity',
      auth_method: 'cli_hosted',
    });
    daemon.data.providerInstances = [instance];

    let startCount = 0;
    const authUrl = 'https://accounts.google.com/o/oauth2/auth?client_id=test&state=abc123';
    daemon.on('POST /api/provider-instances/pi_retry/login/start', () => {
      startCount += 1;
      return json({
        session: {
          session_id: `sess_${startCount}`,
          instance_id: 'pi_retry',
          provider_id: 'acp:antigravity-acp',
          method: 'cli_hosted',
          status: 'awaiting_user',
          authorization_url: authUrl,
          device_code: null,
          callback_port: null,
          oauth_tunnel_session_id: null,
          instructions: 'Open the Google sign-in link, then paste the code.',
          output_tail: ['Open this URL in a browser to sign in with Google:', `  ${authUrl}`, 'Paste the authorization code:'],
          account_label: null,
          expires_at: new Date(Date.now() + 60_000).toISOString(),
          error: null,
        },
      });
    });
    daemon.on('POST /api/provider-instances/pi_retry/login/sess_1/submit', () => json({
      session: {
        session_id: 'sess_1',
        instance_id: 'pi_retry',
        provider_id: 'acp:antigravity-acp',
        method: 'cli_hosted',
        status: 'failed',
        authorization_url: authUrl,
        device_code: null,
        callback_port: null,
        oauth_tunnel_session_id: null,
        instructions: 'Open the Google sign-in link, then paste the code.',
        output_tail: ['Open this URL in a browser to sign in with Google:', `  ${authUrl}`, 'Error: token exchange failed: invalid_grant'],
        account_label: null,
        expires_at: new Date(Date.now() + 60_000).toISOString(),
        error: 'Error: token exchange failed: invalid_grant (exit code 1)',
      },
      instance,
    }));

    const harness = renderWithWorkspace(
      <ProviderLoginModal instance={instance} autoStart onClose={vi.fn()} onInstance={vi.fn()} />,
    );
    await harness.ready('live');

    const dialog = within(await screen.findByRole('dialog', { name: /Sign in to Google Antigravity/ }));
    const input = await dialog.findByLabelText(/Paste callback URL or manual code/) as HTMLInputElement;

    // Pasting the authorization start link itself (with or without scheme, including v2/auth) warns locally without killing the session.
    fireEvent.change(input, { target: { value: 'accounts.google.com/o/oauth2/v2/auth?client_id=test&state=abc123' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Submit sign-in proof' }));
    expect(await dialog.findByText(/That is the sign-in link itself/)).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/provider-instances/pi_retry/login/sess_1/submit')).toHaveLength(0);

    // Pasting a scheme-less callback URL normalizes to https:// and triggers failure UI with Try again.
    fireEvent.change(input, { target: { value: 'antigravity.google/oauth-callback?code=abc123&state=xyz' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Submit sign-in proof' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_retry/login/sess_1/submit')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/provider-instances/pi_retry/login/sess_1/submit')[0].body).toEqual({
      callback_url: 'https://antigravity.google/oauth-callback?code=abc123&state=xyz',
    });

    // Dead Open in browser button disappears on failure; redacted error and Try again appear.
    expect(await dialog.findByText(/token exchange failed: invalid_grant \(exit code 1\)/)).toBeTruthy();
    expect(dialog.queryByRole('button', { name: /Open in browser/ })).toBeNull();
    expect(dialog.getByText(/\[sign-in link redacted\]/)).toBeTruthy();

    fireEvent.click(dialog.getByRole('button', { name: 'Try again' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_retry/login/start')).toHaveLength(2));
    expect(await dialog.findByRole('button', { name: /Open in browser/ })).toBeTruthy();
  });
});
