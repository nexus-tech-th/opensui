import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { DropletStudio } from './DropletStudio';

vi.mock('@react-three/fiber', () => ({ useFrame: () => undefined, useThree: () => undefined, Canvas: () => null }));

let daemon: FakeDaemon;
let registryDocument: ReturnType<typeof makeRegistryDocument>;

function makeRegistryDocument() {
  return {
    version: '2026.11.28',
    last_synced_at: '2026-11-28T09:30:00.000Z',
    auto_update_enabled: true,
    auto_update_mode: 'enabled',
    agents: [
      {
        id: 'claude-code',
        provider_id: 'acp:claude-code',
        name: 'Claude Code',
        version: '2.0.0',
        description: 'Anthropic coding agent over the Agent Client Protocol.',
        icon: null,
        distribution_kind: 'npx',
        installed: true,
        installed_version: '1.9.0',
        previous_version: '1.8.0',
        checksum_verified: false,
        update_available: true,
        disabled: false,
        pinned_version: null,
      },
      {
        id: 'codex',
        provider_id: 'acp:codex',
        name: 'Codex CLI',
        version: '3.0.0',
        description: 'OpenAI coding agent with a verified native binary.',
        icon: null,
        distribution_kind: 'binary',
        installed: false,
        installed_version: null,
        previous_version: null,
        checksum_verified: false,
        update_available: false,
        disabled: false,
        pinned_version: null,
      },
      {
        id: 'devin-bin',
        provider_id: 'acp:devin-bin',
        name: 'Devin Native',
        version: '2.1.0',
        description: 'Verified native binary distribution with upstream SHA-256.',
        icon: null,
        distribution_kind: 'binary',
        installed: true,
        installed_version: '2.1.0',
        previous_version: null,
        checksum_verified: true,
        update_available: false,
        disabled: false,
        pinned_version: null,
      },
      {
        id: 'gemini',
        provider_id: 'acp:gemini',
        name: 'Gemini CLI',
        version: '1.4.0',
        description: 'Google Gemini agent using the uvx launcher.',
        icon: null,
        distribution_kind: 'uvx',
        installed: true,
        installed_version: '1.4.0',
        previous_version: null,
        checksum_verified: false,
        update_available: false,
        disabled: false,
        pinned_version: null,
      },
    ],
  };
}

beforeEach(() => {
  daemon = installFakeDaemon();
  registryDocument = makeRegistryDocument();
  daemon.on('GET /api/acp/registry', () => json(registryDocument));
});

async function openRegistry() {
  const harness = renderWithWorkspace(<DropletStudio />);
  await harness.ready('live');
  await act(async () => harness.value().openStudio(null));
  fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));
  fireEvent.click(screen.getByRole('button', { name: /Browse the official Zed ACP registry/ }));
  await waitFor(() => expect(document.querySelector('[data-acp-agent="claude-code"]')).not.toBeNull());
  return harness;
}

function row(agentId: string) {
  const element = document.querySelector(`[data-acp-agent="${agentId}"]`);
  if (!(element instanceof HTMLElement)) throw new Error(`missing registry row for ${agentId}`);
  return within(element);
}

describe('AcpRegistryPicker catalog browsing', () => {
  it('loads, searches, filters, and shows honest SHA-256 verification badges', async () => {
    await openRegistry();
    expect(daemon.callsTo('GET', '/api/acp/registry')).toHaveLength(1);
    expect(document.querySelectorAll('[data-acp-agent]')).toHaveLength(4);
    expect(row('claude-code').getByText('Launcher unverified')).toBeTruthy();
    expect(row('gemini').getByText('Launcher unverified')).toBeTruthy();
    expect(row('devin-bin').getByText('SHA-256 verified')).toBeTruthy();
    expect(row('claude-code').getByText('update available')).toBeTruthy();

    const search = screen.getByLabelText('Search ACP agents');
    fireEvent.change(search, { target: { value: 'uvx launcher' } });
    fireEvent.keyDown(search, { key: 'Enter' });
    expect(daemon.callsTo('POST', '/api/agents')).toHaveLength(0);
    expect(document.querySelectorAll('[data-acp-agent]')).toHaveLength(1);
    expect(document.querySelector('[data-acp-agent="gemini"]')).not.toBeNull();

    fireEvent.change(search, { target: { value: '' } });
    fireEvent.click(screen.getByRole('button', { name: 'Binary' }));
    expect(document.querySelectorAll('[data-acp-agent]')).toHaveLength(2);
    expect(document.querySelector('[data-acp-agent="codex"]')).not.toBeNull();
    expect(document.querySelector('[data-acp-agent="devin-bin"]')).not.toBeNull();
  });

  it('syncs the upstream registry through the typed control-plane route', async () => {
    await openRegistry();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Sync upstream registry' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/sync')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/acp/registry/sync')[0].body).toEqual({});
  });

  it('auto-updates installed agents and renders the returned report', async () => {
    await openRegistry();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Auto-update installed' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/auto-update')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/acp/registry/auto-update')[0].body).toEqual({});
    expect((await screen.findByText(/Auto-update report:/)).parentElement?.textContent).toContain('checked 2 · updated 1 · skipped 1 · failed 0');
  });
});

describe('AcpRegistryPicker install, rollback, and provider selection', () => {
  it('installs an agent, refreshes providers and the registry, then permits provider use', async () => {
    daemon.on('POST /api/acp/registry/codex/install', () => json({
      id: 'codex',
      provider_id: 'acp:codex',
      installed: true,
      version: '3.0.0',
      distribution_kind: 'binary',
      checksum_verified: true,
    }));
    await openRegistry();

    await act(async () => {
      fireEvent.click(row('codex').getByRole('button', { name: 'Install Codex CLI' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/codex/install')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/acp/registry/codex/install')[0].body).toEqual({});
    await waitFor(() => expect(daemon.callsTo('GET', '/api/acp/registry').length).toBeGreaterThanOrEqual(2));
    expect(daemon.callsTo('GET', '/api/providers').length).toBeGreaterThanOrEqual(2);
  });

  it('rolls back an installed agent only through its explicit rollback control', async () => {
    daemon.on('POST /api/acp/registry/claude-code/rollback', () => json({
      id: 'claude-code',
      provider_id: 'acp:claude-code',
      rolled_back: true,
      active_version: '1.8.0',
      previous_version: '1.9.0',
      distribution_kind: 'npx',
      checksum_verified: false,
    }));
    await openRegistry();

    await act(async () => {
      fireEvent.click(row('claude-code').getByRole('button', { name: 'Rollback Claude Code' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/claude-code/rollback')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/acp/registry/claude-code/rollback')[0].body).toEqual({});
  });

  it('selects acp:<id> and the default registry model into the droplet form', async () => {
    await openRegistry();
    await act(async () => {
      fireEvent.click(row('claude-code').getByRole('button', { name: 'Use this agent' }));
    });

    expect((screen.getByLabelText('Provider') as HTMLSelectElement).value).toBe('acp:claude-code');
    expect((screen.getByLabelText('Model') as HTMLInputElement).value).toBe('default');
    expect(row('claude-code').getByText('Selected')).toBeTruthy();
  });

  it('never silently bypasses hashless binary verification and sends the explicit opt-in only after confirmation', async () => {
    let attempts = 0;
    daemon.on('POST /api/acp/registry/codex/install', () => {
      attempts += 1;
      if (attempts === 1) {
        return json({ error: "binary artifact 'codex-linux' does not declare sha256; set allow_unverified_hashless_binaries explicitly to trust it" }, 400);
      }
      return json({ id: 'codex', provider_id: 'acp:codex', installed: true, version: '3.0.0', checksum_verified: false, observed_sha256: 'abc123' });
    });
    await openRegistry();

    await act(async () => {
      fireEvent.click(row('codex').getByRole('button', { name: 'Install Codex CLI' }));
    });
    await screen.findByText(/Explicit hashless install choice/);
    expect(daemon.callsTo('POST', '/api/acp/registry/codex/install')).toHaveLength(1);
    expect(daemon.callsTo('POST', '/api/acp/registry/codex/install')[0].body).toEqual({});
    expect(screen.getByText(/OpenSUI failed closed and nothing was installed/)).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Install once without upstream SHA-256' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/codex/install')).toHaveLength(2));
    expect(daemon.callsTo('POST', '/api/acp/registry/codex/install')[1].body).toEqual({ allow_unverified_hashless: true });
  });
});

describe('AcpRegistryPicker demo mode', () => {
  it('explains that registry actions need the live daemon without attempting a catalog load', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<DropletStudio />);
    await harness.ready('demo');
    await act(async () => harness.value().openStudio(null));
    fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));
    fireEvent.click(screen.getByRole('button', { name: /Browse the official Zed ACP registry/ }));

    expect(screen.getByText(/Demo mode does not download the official registry/)).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/acp/registry')).toHaveLength(0);
  });
});
