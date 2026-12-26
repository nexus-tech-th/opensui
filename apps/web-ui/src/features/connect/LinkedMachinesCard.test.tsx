import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { LinkedMachinesCard } from './LinkedMachinesCard';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
  daemon.establishSession();
});

describe('LinkedMachinesCard', () => {
  it('renders self info, links a machine clearing password token immediately, probes, and revokes after confirmation', async () => {
    let environments: Array<Record<string, unknown>> = [];
    const selfInfo = {
      environment_id: 'env-local-aaaa1111',
      host_label: 'workstation',
      os: 'linux',
      arch: 'x86_64',
      version: '0.3.0',
      sandbox_tier: 'tier1',
      ready_provider_count: 2,
      provider_ids: ['claude-code', 'codex'],
      signing_public_key: 'sigpub',
      noise_public_key: 'noisepub',
      key_fingerprint: 'env:1234',
    };

    daemon.on('GET /api/environments/self', () => json(selfInfo));
    daemon.on('GET /api/environments', () => json(environments));
    daemon.on('POST /api/environments/link', (call) => {
      const payload = call.body as Record<string, unknown>;
      const linked = {
        id: 'link_mac_1',
        direction: 'outgoing',
        local_environment_id: 'env-local-aaaa1111',
        remote_environment_id: 'env-remote-bbbb2222',
        remote_label: payload.label,
        access_level: payload.access_level,
        status: 'active',
        base_url: payload.base_url,
        routes: [payload.base_url],
        capabilities: { os: 'macos', arch: 'aarch64', ready_provider_count: 1 },
        last_reached_at: new Date().toISOString(),
        last_probed_at: new Date().toISOString(),
        last_error: null,
        expires_at: new Date(Date.now() + 86_400_000 * 30).toISOString(),
        revoked_at: null,
        has_auth_token: true,
        remote_key_fingerprint: 'env:5678',
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString(),
      };
      environments = [linked];
      return json(linked, 201);
    });
    daemon.on('POST /api/environments/link_mac_1/probe', () => json({ ...environments[0], last_reached_at: new Date().toISOString() }));
    daemon.on('DELETE /api/environments/link_mac_1', () => {
      environments = [{ ...environments[0], status: 'revoked', has_auth_token: false }];
      return json({ revoked: true, environment_id: 'link_mac_1' });
    });

    const harness = renderWithWorkspace(<LinkedMachinesCard />);
    await harness.ready('live');

    expect(await screen.findByText('workstation')).toBeTruthy();
    expect(screen.getByText('No linked dev machines yet')).toBeTruthy();

    fireEvent.change(screen.getByLabelText('Machine label'), { target: { value: 'Mac Studio' } });
    fireEvent.change(screen.getByLabelText('Remote daemon URL'), { target: { value: 'https://mac-studio.tail1234.ts.net' } });
    fireEvent.change(screen.getByLabelText('Access level'), { target: { value: 'task-delegate' } });
    const tokenInput = screen.getByLabelText('Remote daemon token') as HTMLInputElement;
    fireEvent.change(tokenInput, { target: { value: 'super-secret-bearer-token-999' } });

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /Test & Link/ }));
    });

    expect(tokenInput.value).toBe('');
    expect(await screen.findByText('Mac Studio')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/environments/link')).toHaveLength(1);
    expect(daemon.callsTo('POST', '/api/environments/link')[0].body).toMatchObject({
      label: 'Mac Studio',
      base_url: 'https://mac-studio.tail1234.ts.net',
      access_level: 'task-delegate',
      expires_in_days: 30,
    });

    const card = screen.getByTestId('linked-machines-card');
    await act(async () => {
      fireEvent.click(within(card).getByRole('button', { name: 'Probe' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/environments/link_mac_1/probe')).toHaveLength(1));

    fireEvent.click(within(card).getByRole('button', { name: 'Revoke' }));
    await act(async () => {
      fireEvent.click(within(card).getByRole('button', { name: 'Confirm revoke' }));
    });
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/environments/link_mac_1')).toHaveLength(1));
    expect(await screen.findByText('revoked')).toBeTruthy();
  });

  it('renders incoming links with a revoke control for target host owners', async () => {
    let environments = [
      {
        id: 'link_in_caller_1',
        direction: 'incoming',
        local_environment_id: 'env-local-aaaa1111',
        remote_environment_id: 'env-caller-cccc3333',
        remote_label: 'Laptop Caller',
        access_level: 'read-only',
        status: 'active',
        base_url: null,
        routes: [],
        capabilities: {},
        last_reached_at: null,
        last_probed_at: null,
        last_error: null,
        expires_at: null,
        revoked_at: null,
        has_auth_token: true,
        remote_key_fingerprint: 'env:caller99',
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString(),
      },
    ];
    daemon.on('GET /api/environments', () => json(environments));
    daemon.on('DELETE /api/environments/link_in_caller_1', () => {
      environments = [{ ...environments[0], status: 'revoked', has_auth_token: false }];
      return json({ revoked: true, environment_id: 'link_in_caller_1' });
    });
    const harness = renderWithWorkspace(<LinkedMachinesCard />);
    await harness.ready('live');

    const incoming = await screen.findByTestId('incoming-links-section');
    expect(within(incoming).getByText('Laptop Caller')).toBeTruthy();
    fireEvent.click(within(incoming).getByRole('button', { name: 'Revoke' }));
    await act(async () => {
      fireEvent.click(within(incoming).getByRole('button', { name: 'Confirm revoke' }));
    });
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/environments/link_in_caller_1')).toHaveLength(1));
    expect(await within(incoming).findByText('revoked')).toBeTruthy();
  });
});
