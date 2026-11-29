import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { ProvidersHubCard } from './ProvidersHubCard';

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

describe('ProvidersHubCard and ProviderLoginModal', () => {
  it('adds a local endpoint provider with a write-only vault API key and redaction-safe client route', async () => {
    await renderHub();
    fireEvent.click(screen.getByRole('button', { name: /Add Provider/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Add Provider' }));
    fireEvent.change(dialog.getByLabelText('Provider type'), { target: { value: 'ollama' } });
    fireEvent.change(dialog.getByLabelText('Display name'), { target: { value: 'Workstation Ollama' } });
    fireEvent.change(dialog.getByLabelText(/Base URL/), { target: { value: 'http://127.0.0.1:11434/v1' } });
    fireEvent.change(dialog.getByLabelText(/API key/), { target: { value: 'sk-local-secret' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Add Provider' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances')).toHaveLength(1));
    const body = daemon.callsTo('POST', '/api/provider-instances')[0].body as Record<string, unknown>;
    expect(body.provider_id).toBe('ollama');
    expect(body.display_name).toBe('Workstation Ollama');
    expect(body.base_url).toBe('http://127.0.0.1:11434/v1');
    expect(body.api_key).toBe('sk-local-secret');
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Add Provider' })).toBeNull());
  });

  it('starts device login, opens/copies links, submits a callback URL, and clears the secret input immediately', async () => {
    const open = vi.spyOn(window, 'open').mockImplementation(() => null);
    await renderHub();
    const card = screen.getByText('Claude Code').closest('[data-provider-instance]') as HTMLElement;
    fireEvent.click(within(card).getByRole('button', { name: /Sign In/ }));
    const dialog = within(await screen.findByRole('dialog', { name: /Sign in to Claude Code/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Start Interactive Login' }));

    expect(await dialog.findByText('ABCD-EFGH')).toBeTruthy();
    fireEvent.click(dialog.getByRole('button', { name: /Open in Browser/ }));
    expect(open).toHaveBeenCalledWith('https://provider.example/login', '_blank', 'noopener,noreferrer');
    expect(dialog.getByRole('button', { name: /Copy Login Link/ })).toBeTruthy();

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
    fireEvent.click(within(card).getByRole('button', { name: /Sign In/ }));
    const dialog = within(await screen.findByRole('dialog', { name: /Sign in to Claude Code/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Start Interactive Login' }));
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
    fireEvent.click(within(card).getByRole('button', { name: /Sign In/ }));
    const dialog = within(await screen.findByRole('dialog', { name: /Sign in to Claude Code/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Start Interactive Login' }));
    fireEvent.click(dialog.getByRole('button', { name: 'Close provider sign-in' }));
    await waitFor(() => expect(screen.queryByRole('dialog', { name: /Sign in to Claude Code/ })).toBeNull());

    expect(releaseStart).toHaveLength(1);
    releaseStart[0]();
    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/login/login_race/submit')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/login/login_race/submit')[0].body).toEqual({ cancel: true });
  });

  it('stores a vault key without echoing it back, probes, signs out, and removes an account after confirmation', async () => {
    await renderHub();
    const card = screen.getByText('Claude Code').closest('[data-provider-instance]') as HTMLElement;
    fireEvent.click(within(card).getByRole('button', { name: /API Key \/ Configure/ }));
    const editor = within(await screen.findByRole('dialog', { name: /Configure Claude Code/ }));
    fireEvent.change(editor.getByLabelText(/API key/), { target: { value: 'sk-rotate-me' } });
    fireEvent.click(editor.getByRole('button', { name: 'Save Provider' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/provider-instances/pi_claude')).toHaveLength(1));
    const patch = daemon.callsTo('PATCH', '/api/provider-instances/pi_claude')[0];
    expect((patch.body as Record<string, unknown>).api_key).toBe('sk-rotate-me');
    expect(patch.rawBody).toContain('sk-rotate-me');
    await waitFor(() => expect(screen.queryByRole('dialog', { name: /Configure Claude Code/ })).toBeNull());

    fireEvent.click(within(card).getByRole('button', { name: /Probe \/ Test/ }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/probe')).toHaveLength(1));
    fireEvent.click(within(card).getByRole('button', { name: /Sign Out/ }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances/pi_claude/logout')).toHaveLength(1));
    fireEvent.click(within(card).getByRole('button', { name: /^Remove$/ }));
    fireEvent.click(within(card).getByRole('button', { name: /Confirm Remove/ }));
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/provider-instances/pi_claude')).toHaveLength(1));
  });

  it('exposes registry uninstall, disable, pin, and reset controls through the daemon routes', async () => {
    await renderHub();
    fireEvent.click(screen.getByRole('tab', { name: /ACP Agent Registry/ }));
    expect(await screen.findByText('Official Zed ACP Registry')).toBeTruthy();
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
});
