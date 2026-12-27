import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { HashRouteSync } from '../../App';
import { agent, installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { DropletStudio } from './DropletStudio';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
  daemon.establishSession();
});

async function openStudio(subject: string | null = 'live_agent') {
  const harness = renderWithWorkspace(<DropletStudio />);
  await harness.ready('live');
  await act(async () => harness.value().openStudio(subject));
  await screen.findByRole('dialog', { name: /3D Droplet Studio/ });
  return harness;
}

describe('Droplet Studio execution upgrades', () => {

  it('stages core, look, advanced, and policy inputs behind keyboard-accessible tabs', async () => {
    await openStudio(null);
    const tablist = screen.getByRole('tablist', { name: 'Droplet studio sections' });
    expect(screen.getByRole('tab', { name: /^Core setup/ }).getAttribute('aria-selected')).toBe('true');
    expect(document.getElementById('studio-panel-look')?.hasAttribute('inert')).toBe(true);
    expect(document.querySelector('.studio-stage')?.className).toContain('h-24');

    fireEvent.click(screen.getByRole('tab', { name: 'Look' }));
    expect(screen.getByRole('tab', { name: 'Look' }).getAttribute('aria-selected')).toBe('true');
    expect(document.getElementById('studio-panel-core')?.hasAttribute('inert')).toBe(true);
    expect(screen.getByRole('button', { name: 'Reset look' })).toBeTruthy();

    fireEvent.keyDown(tablist, { key: 'ArrowRight' });
    expect(screen.getByRole('tab', { name: 'Advanced' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(tablist, { key: 'End' });
    expect(screen.getByRole('tab', { name: /^Policy & instructions/ }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(tablist, { key: 'Home' });
    expect(screen.getByRole('tab', { name: /^Core setup/ }).getAttribute('aria-selected')).toBe('true');
  });
  it('edits reasoning effort, failover chain, workspace, standing instructions, and provider instance in the agent patch', async () => {
    const harness = await openStudio('live_agent');
    fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));
    fireEvent.change(screen.getByLabelText('Primary provider instance'), { target: { value: 'pi_claude' } });
    fireEvent.change(screen.getByLabelText('Reasoning effort'), { target: { value: 'xhigh' } });
    fireEvent.click(screen.getByRole('tab', { name: /^Core setup/ }));
    fireEvent.change(screen.getByLabelText(/Workspace path/), { target: { value: '/home/dev/code/service-api-next' } });
    fireEvent.click(screen.getByRole('tab', { name: /^Policy & instructions/ }));
    fireEvent.change(screen.getByLabelText('Standing instructions'), { target: { value: 'Verify twice before asking.' } });

    fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));
    fireEvent.click(screen.getByRole('button', { name: 'Add backup' }));
    const backupSection = screen.getByText('Backup failover models').closest('section') as HTMLElement;
    const rows = backupSection.querySelectorAll('.grid.gap-2.rounded-lg');
    const row = rows[0] as HTMLElement;
    fireEvent.change(row.querySelectorAll('input')[0], { target: { value: 'codex' } });
    fireEvent.change(row.querySelectorAll('input')[1], { target: { value: 'gpt-5-codex' } });
    fireEvent.change(row.querySelector('select') as HTMLSelectElement, { target: { value: 'medium' } });

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));
    });
    const patches = daemon.callsTo('PATCH', '/api/agents/live_agent');
    expect(patches).toHaveLength(1);
    expect(patches[0].body).toMatchObject({
      workspace_path: '/home/dev/code/service-api-next',
      standing_instructions: 'Verify twice before asking.',
      primary_provider_instance_id: 'pi_claude',
      reasoning_effort: 'xhigh',
      backup_models: [{ provider: 'codex', model: 'gpt-5-codex', reasoning_effort: 'medium' }],
    });
    expect(harness.value().state.studioOpen).toBe(false);
  });

  it('validates a workspace path and reports git branch evidence', async () => {
    await openStudio('live_agent');
    fireEvent.click(screen.getByRole('button', { name: 'Validate path' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/fs/validate-dir')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/fs/validate-dir')[0].body).toEqual({ path: '/home/dev/code/service-api' });
    expect(await screen.findByText(/Git repo \(main\)/)).toBeTruthy();
  });

  it('browses daemon folders, fills the workspace path, and validates the pick', async () => {
    await openStudio(null);
    fireEvent.click(screen.getByRole('button', { name: 'Browse…' }));
    const picker = await screen.findByRole('dialog', { name: 'Choose a workspace folder' });
    const typed = within(picker).getByLabelText('Type or paste a folder path');
    fireEvent.change(typed, { target: { value: '/home/dev/code/service-api' } });
    fireEvent.keyDown(typed, { key: 'Enter' });
    fireEvent.click(await within(picker).findByRole('button', { name: 'Use “service-api”' }));

    await waitFor(() => expect((screen.getByLabelText(/Workspace path/) as HTMLInputElement).value).toBe('/home/dev/code/service-api'));
    expect(await screen.findByText(/Git repo \(main\)/)).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/fs/browse').length).toBeGreaterThan(0);
    expect(daemon.callsTo('POST', '/api/fs/validate-dir').at(-1)?.body).toEqual({ path: '/home/dev/code/service-api' });
  });

  it('archives only after confirmation and restores archived droplets', async () => {
    await openStudio('live_agent');
    fireEvent.click(screen.getByRole('button', { name: 'Archive droplet' }));
    expect(daemon.callsTo('DELETE', '/api/agents/live_agent')).toHaveLength(0);
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Confirm archive' }));
    });
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/agents/live_agent')).toHaveLength(1));

    daemon.data.agents = [agent({ hidden_at: '2026-11-28T11:00:00.000Z' })];
    await openStudio('live_agent');
    fireEvent.click(screen.getByRole('button', { name: /Archived droplets/ }));
    const restore = await screen.findByRole('button', { name: /^Restore$/ });
    fireEvent.click(restore);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/agents/live_agent/restore')).toHaveLength(1));
  });

  it('explains missing requirements without truncation and jumps to the first incomplete tab', async () => {
    await openStudio(null);
    const summon = screen.getByRole('button', { name: 'Summon droplet' }) as HTMLButtonElement;
    expect(summon.disabled).toBe(true);
    expect(screen.getByText(/Missing: name, role title, workspace path, standing instructions\./)).toBeTruthy();

    fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'Nami' } });
    fireEvent.change(screen.getByLabelText('Role title'), { target: { value: 'Mobile QA' } });
    fireEvent.change(screen.getByLabelText(/Workspace path/), { target: { value: '/home/dev/code/parity' } });
    const jump = screen.getByRole('button', { name: /^Go to Policy & instructions/ });
    fireEvent.click(jump);
    expect(screen.getByRole('tab', { name: /^Policy & instructions/ }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByText(/Missing: standing instructions\./)).toBeTruthy();
  });

  it('uses sentence-case pose choices and live mini previews in the four look steps', async () => {
    await openStudio(null);
    const pose = screen.getByLabelText('Preview pose') as HTMLSelectElement;
    const options = Array.from(pose.options, (option) => option.textContent);
    expect(options).toContain('Routine checking');
    expect(options).toContain('Waiting for children');
    expect(options).not.toContain('Waiting For Children');

    fireEvent.click(screen.getByRole('tab', { name: 'Look' }));
    for (const heading of ['1 Shape', '2 3D material', '3 Body and core colors', '4 Friendly face and props']) {
      expect(screen.getByRole('heading', { name: heading })).toBeTruthy();
    }
    expect(screen.getByRole('button', { name: /Classic tear/ })).toBeTruthy();
    expect(screen.getByRole('button', { name: /Aqua glass/ })).toBeTruthy();
    expect(document.querySelectorAll('#studio-panel-look .css-droplet').length).toBeGreaterThan(10);
  });

  it('guards dirty closes through cancel, backdrop, Escape, and the close button', async () => {
    const harness = await openStudio(null);
    fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'Nami' } });

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(harness.value().state.studioOpen).toBe(true);
    expect(screen.getByRole('alert').textContent).toContain('Discard unsaved changes?');
    fireEvent.click(screen.getByRole('button', { name: 'Keep editing' }));
    expect(screen.queryByText('Discard unsaved changes?')).toBeNull();

    fireEvent.mouseDown(screen.getByTestId('studio-backdrop'));
    fireEvent.click(screen.getByTestId('studio-backdrop'));
    expect(screen.getByRole('alert').textContent).toContain('Discard unsaved changes?');
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(harness.value().state.studioOpen).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: 'Close droplet studio' }));
    expect(screen.getByRole('alert').textContent).toContain('Discard unsaved changes?');
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Discard changes' }));
    });
    expect(harness.value().state.studioOpen).toBe(false);
  });

  it('waits for delayed agent hydration before filling a deep-linked edit form', async () => {
    let releaseAgents!: (response: Response) => void;
    const agentsReply = new Promise<Response>((resolve) => {
      releaseAgents = resolve;
    });
    daemon.on('GET /api/agents', () => agentsReply);
    window.location.hash = '#/studio/live_agent';
    const harness = renderWithWorkspace(<><HashRouteSync /><DropletStudio /></>);

    await screen.findByText('Preparing the studio…');
    expect(screen.queryByLabelText('Name')).toBeNull();

    releaseAgents(json([agent()]));
    await harness.ready('live');
    expect((await screen.findByLabelText('Name') as HTMLInputElement).value).toBe('Rin');
    expect((screen.getByLabelText('Role title') as HTMLInputElement).value).toBe('Backend Lead');
    expect((screen.getByLabelText(/Workspace path/) as HTMLInputElement).value).toBe('/home/dev/code/service-api');
    expect((screen.getByLabelText('Provider') as HTMLSelectElement).value).toBe('claude-code');
    expect((screen.getByLabelText('Model') as HTMLSelectElement).value).toBe('claude-opus-5-5');
  });

  it('treats late provider defaults as the clean create baseline without overwriting input', async () => {
    daemon.on('GET /api/providers', () => json({ error: 'providers unavailable' }, 500));
    const harness = await openStudio(null);
    expect((screen.getByLabelText('Provider') as HTMLSelectElement).value).toBe('');
    fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'Nami' } });
    await waitFor(() => expect(harness.value().state.studioDirty).toBe(true));

    daemon.restore('GET /api/providers');
    await act(async () => {
      expect(await harness.value().retryPanel('providers')).toBe(true);
    });
    await waitFor(() => expect((screen.getByLabelText('Provider') as HTMLSelectElement).value).toBe('gemini'));
    expect((screen.getByLabelText('Model') as HTMLSelectElement).value).toBe('gemini-2.5-pro');
    expect((screen.getByLabelText('Name') as HTMLInputElement).value).toBe('Nami');

    fireEvent.change(screen.getByLabelText('Name'), { target: { value: '' } });
    await waitFor(() => expect(harness.value().state.studioDirty).toBe(false));
  });

  it('keeps a dirty Studio open through hash navigation until changes are discarded', async () => {
    const harness = renderWithWorkspace(<><HashRouteSync /><DropletStudio /></>);
    await harness.ready('live');
    await act(async () => harness.value().openStudio(null));
    fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'Nami' } });
    await waitFor(() => expect(harness.value().state.studioDirty).toBe(true));

    await act(async () => {
      window.location.hash = '#/projects';
      window.dispatchEvent(new Event('hashchange'));
    });
    await waitFor(() => expect(window.location.hash).toBe('#/studio'));
    expect(harness.value().state.studioOpen).toBe(true);
    expect(harness.value().state.activeView).toBe('home');
    expect(screen.getByRole('alert').textContent).toContain('Discard unsaved changes?');

    fireEvent.click(screen.getByRole('button', { name: 'Discard changes' }));
    await waitFor(() => expect(harness.value().state.studioOpen).toBe(false));
    await waitFor(() => expect(window.location.hash).toBe('#/projects'));
    await act(async () => window.dispatchEvent(new Event('hashchange')));
    await waitFor(() => expect(harness.value().state.activeView).toBe('projects'));
  });

  it('uses a separate confirmation before discarding edits to summon another droplet', async () => {
    const harness = await openStudio('live_agent');
    fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'Rin updated' } });
    fireEvent.click(screen.getByRole('button', { name: /Summon another/ }));
    expect(screen.getByRole('alert').textContent).toContain('Discard these edits and summon another?');
    expect(harness.value().state.studioOpen).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: 'Discard and summon another' }));
    await waitFor(() => expect(harness.value().state.studioAgentId).toBeNull());
    expect(harness.value().state.studioOpen).toBe(true);
    expect((screen.getByLabelText('Name') as HTMLInputElement).value).toBe('');
  });

  it('defaults delegation strategy to Delegate First and saves strategy and summary limit changes', async () => {
    // Older daemons omit strategy and max_child_summary_chars; Studio should fall back cleanly.
    daemon.data.agents = [
      agent({
        delegation_policy: {
          max_concurrent_children: 4,
          allowed_providers: ['claude-code'],
          permission_ceiling: 'ASK_FIRST',
          enforce_cross_provider_review: true,
        },
      }),
    ];
    const harness = await openStudio('live_agent');
    fireEvent.click(screen.getByRole('tab', { name: /^Policy & instructions/ }));

    const strategySelect = screen.getByLabelText('Delegation strategy') as HTMLSelectElement;
    const summaryLimitInput = screen.getByLabelText('Max child summary chars') as HTMLInputElement;
    expect(strategySelect.value).toBe('DELEGATE_FIRST');
    expect(summaryLimitInput.value).toBe('1200');

    fireEvent.change(strategySelect, { target: { value: 'BALANCED' } });
    fireEvent.change(summaryLimitInput, { target: { value: '800' } });

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));
    });
    const patches = daemon.callsTo('PATCH', '/api/agents/live_agent');
    expect(patches).toHaveLength(1);
    expect(patches[0].body).toEqual({
      delegation_policy: {
        max_concurrent_children: 4,
        allowed_providers: ['claude-code'],
        permission_ceiling: 'ASK_FIRST',
        enforce_cross_provider_review: true,
        strategy: 'BALANCED',
        max_child_summary_chars: 800,
      },
    });
    expect(harness.value().state.studioOpen).toBe(false);
  });

  it('rejects out-of-range max child summary chars and keeps submit disabled', async () => {
    await openStudio('live_agent');
    fireEvent.click(screen.getByRole('tab', { name: /^Policy & instructions/ }));
    const summaryLimitInput = screen.getByLabelText('Max child summary chars') as HTMLInputElement;
    fireEvent.change(summaryLimitInput, { target: { value: '100' } });
    expect(screen.getByText(/Enter a whole number between 256 and 16384\./)).toBeTruthy();
    expect((screen.getByRole('button', { name: 'Save changes' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('fills Project quick-fill with discovered Git repos when saved projects are empty and validates on select', async () => {
    daemon.data.projects = [];
    daemon.on('POST /api/fs/discover-projects', () => json({
      host_label: 'workstation',
      roots_scanned: ['~'],
      truncated: false,
      candidates: [
        {
          name: 'opensui',
          path: '/home/dev/code/service-api',
          display_path: '~/code/service-api',
          git_branch: 'main',
          last_activity_at: '2026-12-26T00:00:00.000Z',
          existing_project_id: null,
        },
      ],
    }));

    await openStudio(null);
    expect(await screen.findByText(/1 Git repo detected on workstation\./)).toBeTruthy();

    const quickFill = screen.getByLabelText('Project quick-fill') as HTMLSelectElement;
    expect(within(quickFill).getByRole('option', { name: /opensui · ~\/code\/service-api \(main\)/ })).toBeTruthy();
    fireEvent.change(quickFill, { target: { value: 'discovered:/home/dev/code/service-api' } });

    expect((screen.getByLabelText(/Workspace path/) as HTMLInputElement).value).toBe('/home/dev/code/service-api');
    await waitFor(() => expect(daemon.callsTo('POST', '/api/fs/validate-dir')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/fs/validate-dir')[0].body).toEqual({ path: '/home/dev/code/service-api' });
    expect(await screen.findByText(/Git repo \(main\)/)).toBeTruthy();
  });

  it('groups providers, defaults to a locally installed provider, and installs uninstalled ACP directly without auto_install_on_use', async () => {
    daemon.data.providers = [
      {
        provider_id: 'acp:antigravity-acp',
        display_name: 'Google Antigravity',
        binary_available: true,
        installed: false,
        models: ['default'],
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: false,
      },
      {
        provider_id: 'claude-code',
        display_name: 'Claude Code',
        binary_available: true,
        installed: true,
        models: ['claude-opus-5-5'],
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: true,
      },
      {
        provider_id: 'codex',
        display_name: 'Codex',
        binary_available: false,
        installed: false,
        models: ['gpt-6.2-sol'],
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: true,
      },
    ];
    let installedOnServer = false;
    daemon.on('POST /api/acp/registry/antigravity-acp/install', () => {
      installedOnServer = true;
      daemon.data.providers = daemon.data.providers.map((item) => (
        item.provider_id === 'acp:antigravity-acp'
          ? { ...item, installed: true, binary_available: true }
          : item
      ));
      return json({
        id: 'antigravity-acp',
        provider_id: 'acp:antigravity-acp',
        installed: true,
        version: '1.0.0',
        distribution_kind: 'binary',
        checksum_verified: true,
      });
    });
    daemon.on('POST /api/providers/acp%3Aantigravity-acp/probe-models', () => {
      if (!installedOnServer) {
        return json({
          provider_id: 'acp:antigravity-acp',
          models: ['default'],
          model_details: [],
          source: 'static',
          cached_at: null,
          binary_available: true,
          installed: false,
          auth_required: false,
          warning: 'ACP agent is not installed yet and auto_install_on_use is disabled.',
        });
      }
      return json({
        provider_id: 'acp:antigravity-acp',
        models: ['gemini-3-pro', 'gemini-3-flash'],
        model_details: [
          { id: 'gemini-3-pro', name: 'Gemini 3 Pro' },
          { id: 'gemini-3-flash', name: 'Gemini 3 Flash' },
        ],
        source: 'acp_live',
        cached_at: '2026-12-26T00:00:00.000Z',
        binary_available: true,
        installed: true,
        auth_required: false,
        warning: null,
      });
    });

    await openStudio(null);
    const providerSelect = screen.getByLabelText('Provider') as HTMLSelectElement;
    expect(providerSelect.value).toBe('claude-code');
    expect(providerSelect.querySelector('optgroup[label="Ready on this machine"]')).toBeTruthy();
    expect(providerSelect.querySelector('optgroup[label="ACP Registry (install on use)"]')).toBeTruthy();
    expect(providerSelect.querySelector('optgroup[label="CLI not installed"]')).toBeTruthy();

    fireEvent.change(providerSelect, { target: { value: 'acp:antigravity-acp' } });
    // Even when auto_install_on_use is disabled, the explicit 1-tap Install button stays visible.
    const installBtn = await screen.findByRole('button', { name: 'Install Google Antigravity' });
    fireEvent.click(installBtn);

    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/antigravity-acp/install')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/acp/registry/antigravity-acp/install')[0].body).toEqual({});
    // Never sends install_if_missing: true to probe-models.
    for (const call of daemon.callsTo('POST', '/api/providers/acp%3Aantigravity-acp/probe-models')) {
      expect((call.body as { install_if_missing?: boolean })?.install_if_missing).not.toBe(true);
    }
    const modelSelect = screen.getByLabelText('Model') as HTMLSelectElement;
    await waitFor(() => expect(modelSelect.value).toBe('gemini-3-pro'));
    expect(within(modelSelect).getByRole('option', { name: 'Gemini 3 Pro (gemini-3-pro)' })).toBeTruthy();
    expect(within(modelSelect).getByRole('option', { name: 'Gemini 3 Flash (gemini-3-flash)' })).toBeTruthy();
  });

  it('asks for confirmation before retrying a hashless ACP install from Droplet Studio', async () => {
    daemon.data.providers = [
      {
        provider_id: 'claude-code',
        display_name: 'Claude Code',
        binary_available: true,
        installed: true,
        models: ['claude-opus-5-5'],
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: true,
      },
      {
        provider_id: 'acp:codex-acp',
        display_name: 'Codex ACP',
        binary_available: true,
        installed: false,
        models: ['default'],
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: false,
      },
    ];
    let attempt = 0;
    daemon.on('POST /api/acp/registry/codex-acp/install', () => {
      attempt += 1;
      if (attempt === 1) {
        return json({ error: 'binary artifact does not declare sha256; allow_unverified_hashless required' }, 400);
      }
      daemon.data.providers = daemon.data.providers.map((item) => (
        item.provider_id === 'acp:codex-acp'
          ? { ...item, installed: true, binary_available: true }
          : item
      ));
      return json({
        id: 'codex-acp',
        provider_id: 'acp:codex-acp',
        installed: true,
        version: '1.0.0',
        distribution_kind: 'npx',
        checksum_verified: false,
      });
    });
    daemon.on('POST /api/providers/acp%3Acodex-acp/probe-models', () => json({
      provider_id: 'acp:codex-acp',
      models: attempt >= 2 ? ['gpt-6.2-sol'] : ['default'],
      model_details: attempt >= 2 ? [{ id: 'gpt-6.2-sol', name: 'GPT 6.2 Sol' }] : [],
      source: attempt >= 2 ? 'acp_live' : 'static',
      cached_at: attempt >= 2 ? '2026-12-26T00:00:00.000Z' : null,
      binary_available: true,
      installed: attempt >= 2,
      auth_required: false,
      warning: attempt >= 2 ? null : 'ACP agent is not installed yet.',
    }));

    await openStudio(null);
    fireEvent.change(screen.getByLabelText('Provider'), { target: { value: 'acp:codex-acp' } });
    fireEvent.click(await screen.findByRole('button', { name: 'Install Codex ACP' }));
    const confirmBtn = await screen.findByRole('button', { name: 'Confirm unverified install' });
    fireEvent.click(confirmBtn);

    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/codex-acp/install')).toHaveLength(2));
    expect(daemon.callsTo('POST', '/api/acp/registry/codex-acp/install')[1].body).toEqual({
      allow_unverified_hashless: true,
    });
    await waitFor(() => expect((screen.getByLabelText('Model') as HTMLSelectElement).value).toBe('gpt-6.2-sol'));
  });

  it('signs in to an auth-required ACP provider with autoStart remote paste modal and re-probes live models', async () => {
    daemon.data.providers = [
      {
        provider_id: 'claude-code',
        display_name: 'Claude Code',
        binary_available: true,
        installed: true,
        models: ['claude-opus-5-5'],
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: true,
      },
      {
        provider_id: 'acp:antigravity-acp',
        display_name: 'Google Antigravity',
        binary_available: true,
        installed: true,
        models: ['default'],
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: false,
      },
    ];
    daemon.data.providerInstances = [];
    daemon.on('POST /api/providers/acp%3Aantigravity-acp/probe-models', () => {
      const last = daemon.calls.at(-1);
      const body = (last?.body ?? {}) as { provider_instance_id?: string };
      if (body.provider_instance_id) {
        return json({
          provider_id: 'acp:antigravity-acp',
          models: ['gemini-3-pro', 'gemini-3-flash'],
          model_details: [
            { id: 'gemini-3-pro', name: 'Gemini 3 Pro' },
            { id: 'gemini-3-flash', name: 'Gemini 3 Flash' },
          ],
          source: 'acp_live',
          cached_at: '2026-12-26T00:00:00.000Z',
          binary_available: true,
          installed: true,
          auth_required: false,
          warning: null,
        });
      }
      return json({
        provider_id: 'acp:antigravity-acp',
        models: ['default'],
        model_details: [],
        source: 'static',
        cached_at: null,
        binary_available: true,
        installed: true,
        auth_required: true,
        warning: 'Sign in to Google Antigravity to discover live models.',
      });
    });

    await openStudio(null);
    fireEvent.change(screen.getByLabelText('Provider'), { target: { value: 'acp:antigravity-acp' } });
    const signInBtn = await screen.findByRole('button', { name: 'Sign in to Google Antigravity' });
    fireEvent.click(signInBtn);

    // Creates a cli_hosted provider instance and auto-starts login immediately.
    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/provider-instances')[0].body).toMatchObject({
      provider_id: 'acp:antigravity-acp',
      display_name: 'Google Antigravity',
      auth_method: 'cli_hosted',
      is_default: true,
    });
    const createdId = daemon.data.providerInstances[0].id;
    const loginDialog = within(await screen.findByRole('dialog', { name: /Sign in to Google Antigravity/ }));
    await waitFor(() => expect(daemon.callsTo('POST', `/api/provider-instances/${createdId}/login/start`)).toHaveLength(1));
    expect(await loginDialog.findByRole('button', { name: /Open in browser/ })).toBeTruthy();
    expect(loginDialog.getByText(/Open the link on your phone or another computer/)).toBeTruthy();

    // Paste remote callback URL and submit -> closes modal and re-probes with provider_instance_id.
    const input = loginDialog.getByLabelText(/Paste callback URL or manual code/) as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'https://antigravity.google/oauth-callback?code=ag-remote-123' } });
    fireEvent.click(loginDialog.getByRole('button', { name: 'Submit sign-in proof' }));

    await waitFor(() => expect(screen.queryByRole('dialog', { name: /Sign in to Google Antigravity/ })).toBeNull());
    await waitFor(() => expect((screen.getByLabelText('Model') as HTMLSelectElement).value).toBe('gemini-3-pro'));
    const probes = daemon.callsTo('POST', '/api/providers/acp%3Aantigravity-acp/probe-models');
    expect((probes.at(-1)?.body as { provider_instance_id?: string })?.provider_instance_id).toBe(createdId);
  });

  it('allows clearing Project quick-fill, keeps Install button visible when auto-install disabled, and drops stale probes', async () => {
    daemon.data.projects = [];
    daemon.on('POST /api/fs/discover-projects', () => json({
      host_label: 'workstation',
      roots_scanned: ['~'],
      truncated: false,
      candidates: [
        {
          name: 'opensui',
          path: '/home/dev/code/service-api',
          display_path: '~/code/service-api',
          git_branch: 'main',
          last_activity_at: '2026-12-26T00:00:00.000Z',
          existing_project_id: null,
        },
      ],
    }));
    daemon.data.providers = [
      {
        provider_id: 'claude-code',
        display_name: 'Claude Code',
        binary_available: true,
        installed: true,
        models: ['claude-opus-5-5'],
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: true,
      },
      {
        provider_id: 'acp:disabled-install',
        display_name: 'Disabled ACP',
        binary_available: true,
        installed: false,
        models: ['default'],
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: false,
      },
    ];
    let resolveSlowProbe!: (response: Response) => void;
    const slowProbe = new Promise<Response>((resolve) => {
      resolveSlowProbe = resolve;
    });
    daemon.on('POST /api/providers/acp%3Adisabled-install/probe-models', () => slowProbe);

    await openStudio(null);
    const quickFill = screen.getByLabelText('Project quick-fill') as HTMLSelectElement;
    await waitFor(() => expect(within(quickFill).getByRole('option', { name: /opensui/ })).toBeTruthy());
    fireEvent.change(quickFill, { target: { value: 'discovered:/home/dev/code/service-api' } });
    expect(quickFill.value).toBe('discovered:/home/dev/code/service-api');
    fireEvent.change(quickFill, { target: { value: '' } });
    expect(quickFill.value).toBe('');

    const providerSelect = screen.getByLabelText('Provider') as HTMLSelectElement;
    fireEvent.change(providerSelect, { target: { value: 'acp:disabled-install' } });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/providers/acp%3Adisabled-install/probe-models')).toHaveLength(1));
    // Verify cwd is omitted when probing.
    expect(daemon.callsTo('POST', '/api/providers/acp%3Adisabled-install/probe-models')[0].body).not.toHaveProperty('cwd');

    // Switch back before slow probe resolves: stale response must be ignored.
    fireEvent.change(providerSelect, { target: { value: 'claude-code' } });
    resolveSlowProbe(json({
      provider_id: 'acp:disabled-install',
      models: ['default'],
      model_details: [],
      source: 'static',
      cached_at: null,
      binary_available: true,
      installed: false,
      warning: 'auto_install_on_use is disabled',
    }));
    await waitFor(() => expect((screen.getByLabelText('Model') as HTMLSelectElement).value).toBe('claude-opus-5-5'));
    expect(screen.queryByRole('button', { name: 'Install & probe models' })).toBeNull();

    // Returning to disabled ACP shows warning WITH the explicit Install button (never a dead-end).
    daemon.on('POST /api/providers/acp%3Adisabled-install/probe-models', () => json({
      provider_id: 'acp:disabled-install',
      models: ['default'],
      model_details: [],
      source: 'static',
      cached_at: null,
      binary_available: true,
      installed: false,
      auth_required: false,
      warning: 'ACP agent is not installed yet and auto_install_on_use is disabled.',
    }));
    fireEvent.change(providerSelect, { target: { value: 'acp:disabled-install' } });
    fireEvent.click(screen.getByRole('button', { name: 'Refresh models' }));
    expect(await screen.findByText(/auto_install_on_use is disabled/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Install Disabled ACP' })).toBeTruthy();
  });

  it('switches target machine to load remote repos, providers, live model probe, and remote FolderPicker', async () => {
    daemon.on('GET /api/environments', () => json([
      {
        id: 'link_mac_studio',
        direction: 'outgoing',
        local_environment_id: 'env-local',
        remote_environment_id: 'env-mac',
        remote_label: 'Mac Studio',
        access_level: 'task-delegate',
        status: 'active',
        base_url: 'https://mac-studio.tail1234.ts.net',
        routes: ['https://mac-studio.tail1234.ts.net'],
        capabilities: { os: 'macos', arch: 'aarch64', ready_provider_count: 1 },
        last_reached_at: new Date().toISOString(),
        last_probed_at: new Date().toISOString(),
        last_error: null,
        expires_at: null,
        revoked_at: null,
        has_auth_token: true,
        remote_key_fingerprint: 'env:mac',
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString(),
      },
    ]));
    daemon.on('POST /api/environments/link_mac_studio/fs/discover-projects', () => json({
      host_label: 'Mac Studio',
      roots_scanned: ['/Users/dev/code'],
      truncated: false,
      candidates: [
        {
          path: '/Users/dev/code/ios-app',
          display_path: '~/code/ios-app',
          name: 'ios-app',
          git_branch: 'main',
          last_modified: new Date().toISOString(),
        },
      ],
    }));
    daemon.on('POST /api/environments/link_mac_studio/fs/browse', () => json({
      path: '/Users/dev/code/ios-app',
      display_path: '~/code/ios-app',
      parent: '/Users/dev/code',
      home: '/Users/dev',
      host_label: 'Mac Studio',
      is_git_repo: true,
      git_branch: 'main',
      truncated: false,
      entries: [],
    }));
    daemon.on('GET /api/environments/link_mac_studio/providers', () => json([
      {
        provider_id: 'acp:mac-codex',
        display_name: 'Mac Codex ACP',
        models: ['default'],
        supports_resume: true,
        supports_native_compact: false,
        supports_mcp: true,
        binary_available: true,
        installed: true,
      },
    ]));
    daemon.on('POST /api/environments/link_mac_studio/providers/acp%3Amac-codex/probe-models', () => json({
      provider_id: 'acp:mac-codex',
      models: ['mac-gpt-5-codex'],
      model_details: [{ id: 'mac-gpt-5-codex', name: 'Mac GPT-5 Codex' }],
      source: 'live',
      cached_at: new Date().toISOString(),
      binary_available: true,
      installed: true,
      warning: null,
    }));

    await openStudio(null);
    const machineSelect = await screen.findByLabelText('Target machine');
    fireEvent.change(machineSelect, { target: { value: 'link_mac_studio' } });

    await waitFor(() => expect(daemon.callsTo('POST', '/api/environments/link_mac_studio/fs/discover-projects')).toHaveLength(1));
    await waitFor(() => expect(daemon.callsTo('GET', '/api/environments/link_mac_studio/providers')).toHaveLength(1));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/environments/link_mac_studio/providers/acp%3Amac-codex/probe-models')).toHaveLength(1));
    await waitFor(() => expect((screen.getByLabelText('Model') as HTMLSelectElement).value).toBe('mac-gpt-5-codex'));

    // Quick-fill includes discovered remote repo
    const quickFill = screen.getByLabelText('Project quick-fill');
    expect(quickFill.textContent).toContain('ios-app');

    // Browse opens FolderPicker pointed at Mac Studio
    fireEvent.click(screen.getByRole('button', { name: 'Browse…' }));
    const picker = await screen.findByRole('dialog', { name: 'Choose a workspace folder' });
    expect(await within(picker).findByText('Browsing Mac Studio')).toBeTruthy();
    expect((within(picker).getByRole('button', { name: 'New folder' }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(await within(picker).findByRole('button', { name: 'Use “ios-app”' }));

    await waitFor(() => expect((screen.getByLabelText(/Workspace path/) as HTMLInputElement).value).toBe('/Users/dev/code/ios-app'));

    // Summon persists target_environment_id
    fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'Mac Runner' } });
    fireEvent.change(screen.getByLabelText('Role title'), { target: { value: 'iOS Builder' } });
    fireEvent.click(screen.getByRole('tab', { name: /^Policy & instructions/ }));
    fireEvent.change(screen.getByLabelText('Standing instructions'), { target: { value: 'Build and test on Mac Studio.' } });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Summon droplet' }));
    });
    const created = daemon.callsTo('POST', '/api/agents');
    expect(created).toHaveLength(1);
    expect(created[0].body).toMatchObject({
      target_environment_id: 'link_mac_studio',
      workspace_path: '/Users/dev/code/ios-app',
      primary_provider: 'acp:mac-codex',
      primary_model: 'mac-gpt-5-codex',
    });
  });

  it('shows Host ready only for non-static live models, keeps Sign in for static catalogs, and cleans up abandoned studio instances', async () => {
    daemon.data.providers = [
      {
        provider_id: 'claude-code',
        display_name: 'Claude Code',
        binary_available: true,
        installed: true,
        models: ['claude-opus-5-5', 'claude-sonnet-5-5'],
        models_source: 'static',
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: true,
      },
      {
        provider_id: 'acp:antigravity-acp',
        display_name: 'Google Antigravity',
        binary_available: true,
        installed: true,
        models: ['gemini-4-neon-high', 'gemini-helium-high'],
        models_source: 'acp_live',
        supports_mcp: true,
        supports_resume: true,
        supports_native_compact: false,
      },
    ];
    daemon.data.providerInstances = [];

    await openStudio(null);
    // Static fallback catalog on signed-out claude-code must show "Sign in", never "Host ready".
    expect(await screen.findByRole('button', { name: /^Sign in$/ })).toBeTruthy();
    expect(screen.queryByRole('button', { name: /Host ready/ })).toBeNull();

    fireEvent.change(screen.getByLabelText('Provider'), { target: { value: 'acp:antigravity-acp' } });
    const hostReadyBtn = await screen.findByRole('button', { name: /Host ready/ });
    fireEvent.click(hostReadyBtn);

    await waitFor(() => expect(daemon.callsTo('POST', '/api/provider-instances')).toHaveLength(1));
    const createdId = daemon.data.providerInstances[0].id;
    const dialog = within(await screen.findByRole('dialog', { name: /Sign in to Google Antigravity/ }));
    await dialog.findByLabelText(/Paste callback URL or manual code/);

    // Closing before sign-in completes must delete the temporary empty instance so host auth stays intact.
    fireEvent.click(dialog.getByRole('button', { name: 'Cancel sign-in' }));
    await waitFor(() => {
      const deletes = daemon.callsTo('DELETE', `/api/provider-instances/${createdId}`);
      expect(deletes.length).toBeGreaterThanOrEqual(1);
    });
  });

});
