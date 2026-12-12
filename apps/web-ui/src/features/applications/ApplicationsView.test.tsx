import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { agent, installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { ApplicationsView } from './ApplicationsView';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
  daemon.establishSession();
});

async function renderApplications() {
  const harness = renderWithWorkspace(<ApplicationsView />);
  await harness.ready('live');
  await screen.findByRole('heading', { name: 'Applications' });
  await screen.findByText('GitHub');
  return harness;
}

function installedCard(id: string): HTMLElement {
  const card = document.querySelector(`[data-application-id="${id}"]`);
  expect(card).not.toBeNull();
  return card as HTMLElement;
}

function catalogCard(slug: string): HTMLElement {
  const card = document.querySelector(`[data-catalog-slug="${slug}"]`);
  expect(card).not.toBeNull();
  return card as HTMLElement;
}

function openDiscoveredTools(card: HTMLElement) {
  fireEvent.click(within(card).getByText(/Discovered tools/));
}

function openDirectory() {
  fireEvent.click(screen.getByRole('tab', { name: /App directory/ }));
}

describe('Applications Hub', () => {
  it('shows exactly 25 canonical directory apps and filters lowercase live category slugs without mobile overflow', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    const open = vi.spyOn(window, 'open').mockImplementation(() => null);
    await renderApplications();
    openDirectory();

    expect(document.querySelectorAll('[data-catalog-slug]')).toHaveLength(25);
    expect(screen.getByText('GitHub')).toBeTruthy();
    expect(screen.getByText('Obsidian')).toBeTruthy();
    expect(screen.queryByText('Dropbox')).toBeNull();
    const categoryBar = screen.getByLabelText('Application categories');
    expect(categoryBar.className).toContain('overflow-x-auto');
    expect(categoryBar.className).toContain('max-w-full');

    fireEvent.click(within(categoryBar).getByRole('button', { name: 'Data and analytics' }));
    expect(Array.from(document.querySelectorAll('[data-catalog-slug]'), (card) => card.getAttribute('data-catalog-slug')).sort()).toEqual(['bigquery', 'postgresql', 'posthog']);
    fireEvent.click(within(categoryBar).getByRole('button', { name: 'Automation' }));
    expect(Array.from(document.querySelectorAll('[data-catalog-slug]'), (card) => card.getAttribute('data-catalog-slug')).sort()).toEqual(['apify', 'playwright', 'stripe']);

    fireEvent.click(within(categoryBar).getByRole('button', { name: 'All' }));
    fireEvent.change(screen.getByLabelText(/Search the directory/), { target: { value: 'brave' } });
    expect(Array.from(document.querySelectorAll('[data-catalog-slug]'), (card) => card.getAttribute('data-catalog-slug'))).toEqual(['brave-search']);

    const brave = catalogCard('brave-search');
    expect(within(brave).getByText('Linux daemon host')).toBeTruthy();
    expect(within(brave).getByText(/never downloads with npx at probe time/)).toBeTruthy();
    fireEvent.click(within(brave).getByRole('button', { name: /starter prompts/ }));
    fireEvent.click(within(brave).getByRole('button', { name: /Copy starter prompt: Research current best practices/ }));
    expect(writeText).toHaveBeenCalledWith('Research current best practices for MCP streamable HTTP authentication.');
    fireEvent.click(within(brave).getByRole('button', { name: /Open Brave Search documentation/ }));
    await waitFor(() => expect(open).toHaveBeenCalledWith('https://github.com/brave/brave-search-mcp-server/', '_blank', 'noopener,noreferrer'));
    open.mockRestore();
  });

  it('defaults to the directory when no apps are installed', async () => {
    daemon.data.applications = [];
    await renderApplications();
    expect(screen.getByRole('tab', { name: /App directory/, selected: true })).toBeTruthy();
  });

  it('keeps the directory open when the initial list of installed apps arrives', async () => {
    let releaseList!: () => void;
    const pendingList = new Promise<void>((resolve) => { releaseList = resolve; });
    daemon.on('GET /api/applications', async (call) => {
      await pendingList;
      return daemon.builtIn(call);
    });
    renderWithWorkspace(<ApplicationsView />);
    await screen.findByText('Loading applications…');
    openDirectory();
    expect(screen.getByText('Loading the app directory…')).toBeTruthy();

    await act(async () => { releaseList(); });
    expect(within(catalogCard('linear')).getByRole('button', { name: 'Install' })).toBeTruthy();
  });

  it('moves application tabs to the edges with Home and End', async () => {
    await renderApplications();
    const tablist = screen.getByRole('tablist', { name: 'Application sections' });

    fireEvent.keyDown(tablist, { key: 'End' });
    const directory = screen.getByRole('tab', { name: /App directory/ });
    expect(directory.getAttribute('aria-selected')).toBe('true');
    await waitFor(() => expect(document.activeElement).toBe(directory));

    fireEvent.keyDown(tablist, { key: 'Home' });
    const installed = screen.getByRole('tab', { name: /Installed apps/ });
    expect(installed.getAttribute('aria-selected')).toBe('true');
    await waitFor(() => expect(document.activeElement).toBe(installed));
  });

  it('installs a catalog app with write-only Vault credentials, clears the DOM secret, then saves and probes it', async () => {
    await renderApplications();
    openDirectory();
    fireEvent.click(within(catalogCard('linear')).getByRole('button', { name: /Install/ }));
    const oauthDialog = within(await screen.findByRole('dialog', { name: 'Install Linear' }));
    expect(oauthDialog.getByText(/Provider setup is external/)).toBeTruthy();
    expect(oauthDialog.getByText(/does not start an OAuth sign-in automatically/)).toBeTruthy();
    expect(oauthDialog.getByLabelText(/^Access token/)).toHaveProperty('type', 'password');
    fireEvent.click(oauthDialog.getByRole('button', { name: 'Close application editor' }));
    fireEvent.click(within(catalogCard('brave-search')).getByRole('button', { name: /Install/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Install Brave Search' }));
    expect(dialog.getByText(/OpenSUI daemon host/)).toBeTruthy();
    expect(dialog.getByText(/never runs/)).toBeTruthy();
    expect(dialog.getByText('sudo sh scripts/provision-mcp-stdio.sh --app brave-search')).toBeTruthy();
    expect(dialog.getByText(/Linux user namespaces, Bubblewrap, and/)).toBeTruthy();
    const secretInput = dialog.getByLabelText(/Brave Search API key/) as HTMLInputElement;
    fireEvent.change(secretInput, { target: { value: 'brave-live-secret' } });
    fireEvent.click(dialog.getByRole('button', { name: /Save and test/ }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(1));
    expect(secretInput.value).toBe('');
    const body = daemon.callsTo('POST', '/api/applications')[0].body as Record<string, unknown>;
    expect(body).toMatchObject({
      slug: 'brave-search',
      transport: 'stdio',
      command: '/usr/local/lib/opensui/mcp/brave-search/2.2.0/node_modules/@brave/brave-search-mcp-server/dist/index.js',
      args: ['--transport', 'stdio'],
      auth_kind: 'api_key',
      credentials: { BRAVE_API_KEY: 'brave-live-secret' },
      agent_access_mode: 'all_agents',
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications/app_6/probe')).toHaveLength(1));
    expect(await dialog.findByText(/3 tools discovered/)).toBeTruthy();
    expect(dialog.getByText(/brave_search_search/)).toBeTruthy();
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_6')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(1);
  });

  it('creates custom HTTP and stdio apps, including per-droplet selected access', async () => {
    daemon.data.agents = [
      agent({ id: 'agent_kori', name: 'Kori', role_title: 'Backend Lead' }),
      agent({ id: 'agent_mizu', name: 'Mizu', role_title: 'QA Engineer' }),
    ];
    await renderApplications();

    fireEvent.click(screen.getByRole('button', { name: /Custom app/ }));
    let dialog = within(await screen.findByRole('dialog', { name: 'Add custom app' }));
    fireEvent.change(dialog.getByLabelText(/^Name/), { target: { value: 'Research HTTP' } });
    fireEvent.change(dialog.getByLabelText(/MCP server URL/), { target: { value: 'https://mcp.example.com/mcp' } });
    fireEvent.change(dialog.getByLabelText(/^Authentication/), { target: { value: 'api_key' } });
    const httpSecret = dialog.getByLabelText(/Secret value/) as HTMLInputElement;
    fireEvent.change(httpSecret, { target: { value: 'custom-http-secret' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Add app' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(1));
    expect(httpSecret.value).toBe('');
    expect(daemon.callsTo('POST', '/api/applications')[0].body).toMatchObject({
      name: 'Research HTTP',
      transport: 'http',
      url: 'https://mcp.example.com/mcp',
      auth_kind: 'api_key',
      credentials: { Authorization: 'custom-http-secret' },
      header_prefixes: { Authorization: 'Bearer ' },
    });

    fireEvent.click(screen.getByRole('button', { name: /Custom app/ }));
    dialog = within(await screen.findByRole('dialog', { name: 'Add custom app' }));
    fireEvent.change(dialog.getByLabelText(/^Name/), { target: { value: 'Local Tools' } });
    fireEvent.change(dialog.getByLabelText(/^Transport/), { target: { value: 'stdio' } });
    fireEvent.change(dialog.getByLabelText(/^Command/), { target: { value: 'npx' } });
    const network = dialog.getByRole('checkbox', { name: /daemon host's network/ }) as HTMLInputElement;
    expect(network.checked).toBe(false);
    fireEvent.click(network);
    fireEvent.change(dialog.getByLabelText(/Arguments/), { target: { value: '-y\nlocal-tools-mcp' } });
    expect(network.checked).toBe(false);
    fireEvent.click(network);
    fireEvent.click(dialog.getByRole('radio', { name: 'Selected droplets' }));
    fireEvent.click(dialog.getByRole('checkbox', { name: /Kori/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Add app' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(2));
    expect(daemon.callsTo('POST', '/api/applications')[1].body).toMatchObject({
      name: 'Local Tools',
      transport: 'stdio',
      allow_stdio_network: true,
      command: 'npx',
      args: ['-y', 'local-tools-mcp'],
      agent_access_mode: 'selected_agents',
      allowed_agent_ids: ['agent_kori'],
    });
  });

  it('sends a raw header for an API key and leaves its value out of later updates', async () => {
    await renderApplications();
    openDirectory();
    fireEvent.click(within(catalogCard('exa')).getByRole('button', { name: /Install/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Install Exa' }));
    fireEvent.change(dialog.getByLabelText(/^Exa API key/), { target: { value: 'exa-fixture' } });
    fireEvent.click(dialog.getByRole('button', { name: /Save and test/ }));
    await dialog.findByText(/3 tools discovered/);
    expect(daemon.callsTo('POST', '/api/applications')[0].body).toMatchObject({
      credentials: { 'x-api-key': 'exa-fixture' },
      header_prefixes: { 'x-api-key': '' },
    });
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_6')).toHaveLength(1));
    expect(daemon.callsTo('PATCH', '/api/applications/app_6')[0].body).not.toHaveProperty('credentials');
  });

  it('probes the newly saved application in demo mode and keeps it after a second save', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<ApplicationsView />);
    await harness.ready('demo');
    openDirectory();
    const linear = await waitFor(() => catalogCard('linear'));
    fireEvent.click(within(linear).getByRole('button', { name: 'Install' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Install Linear' }));
    fireEvent.change(dialog.getByLabelText(/^Access token/), { target: { value: 'demo-token' } });
    fireEvent.click(dialog.getByRole('button', { name: /Save and test/ }));
    expect(await dialog.findByText(/Linear connected/)).toBeTruthy();
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    fireEvent.click(screen.getByRole('tab', { name: /Installed/ }));
    const installed = within(await screen.findByRole('tabpanel', { name: /Installed apps/ }));
    expect(installed.getAllByText('Linear')).toHaveLength(1);
    expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(0);
  });

  it('tests a connection and lists each discovered MCP tool in the installed card disclosure', async () => {
    await renderApplications();
    const card = installedCard('app_context7');
    fireEvent.click(within(card).getByRole('button', { name: 'Test and discover' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications/app_context7/probe')).toHaveLength(1));
    expect(await within(card).findByText('Connected')).toBeTruthy();
    expect(within(card).getByText('Discovered tools (3)')).toBeTruthy();
    openDiscoveredTools(card);
    expect(await within(card).findByText('context7_search')).toBeTruthy();
    expect(within(card).getByText('context7_get')).toBeTruthy();
    expect(within(card).getByText('context7_update')).toBeTruthy();
  });

  it('uses status-driven primary CTAs, one overflow menu, and two-step delete', async () => {
    await renderApplications();
    expect(within(installedCard('app_github')).getByRole('button', { name: 'Configure' })).toBeTruthy();
    expect(within(installedCard('app_posthog')).getByRole('button', { name: 'Add credentials' })).toBeTruthy();
    expect(within(installedCard('app_figma')).getByRole('button', { name: 'Test and discover' })).toBeTruthy();
    expect(within(installedCard('app_context7')).getByRole('button', { name: 'Test and discover' })).toBeTruthy();
    expect(within(installedCard('app_obsidian')).getByRole('button', { name: 'Enable' })).toBeTruthy();

    const card = installedCard('app_obsidian');
    fireEvent.click(within(card).getByRole('button', { name: 'More actions for Obsidian' }));
    const menu = within(card).getByRole('menu', { name: 'Actions for Obsidian' });
    expect(menu.className).toContain('max-md:fixed');
    expect(menu.className).toContain('max-h-[calc(100dvh-6rem)]');
    expect(within(menu).getByRole('menuitem', { name: /Test and discover/ })).toBeTruthy();
    expect(within(menu).getByRole('menuitem', { name: /Configure/ })).toBeTruthy();
    expect(within(menu).getByRole('menuitem', { name: /Droplet access/ })).toBeTruthy();
    fireEvent.click(within(menu).getByRole('menuitem', { name: /Remove…/ }));
    expect(daemon.callsTo('DELETE', '/api/applications/app_obsidian')).toHaveLength(0);
    fireEvent.click(within(menu).getByRole('menuitem', { name: /Confirm remove/ }));
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/applications/app_obsidian')).toHaveLength(1));
    await waitFor(() => expect(document.querySelector('[data-application-id="app_obsidian"]')).toBeNull());
  });

  it('scopes an installed app to selected droplets through the access editor', async () => {
    daemon.data.agents = [
      agent({ id: 'agent_kori', name: 'Kori', role_title: 'Backend Lead' }),
      agent({ id: 'agent_mizu', name: 'Mizu', role_title: 'QA Engineer' }),
    ];
    await renderApplications();
    const card = installedCard('app_posthog');
    fireEvent.click(within(card).getByRole('button', { name: 'More actions for PostHog' }));
    fireEvent.click(within(card).getByRole('menuitem', { name: /Droplet access/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure PostHog' }));
    expect((dialog.getByRole('radio', { name: 'Selected droplets' }) as HTMLElement).getAttribute('aria-checked')).toBe('true');
    expect(dialog.getByRole('radio', { name: 'Selected droplets' }).className).toContain('bg-surface');
    fireEvent.click(dialog.getByRole('checkbox', { name: /Mizu/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_posthog')).toHaveLength(1));
    expect(daemon.callsTo('PATCH', '/api/applications/app_posthog')[0].body).toMatchObject({
      agent_access_mode: 'selected_agents',
      allowed_agent_ids: ['agent_kori'],
    });
  });

  it('shows stored Vault metadata and clears stored keys without ever echoing a secret', async () => {
    await renderApplications();
    fireEvent.click(within(installedCard('app_github')).getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure GitHub' }));
    expect(dialog.getByText(/Stored in Vault/)).toBeTruthy();
    const rotateInput = dialog.getByLabelText(/GitHub personal access token/) as HTMLInputElement;
    expect(rotateInput.value).toBe('');
    fireEvent.click(dialog.getByLabelText(/Clear stored keys/));
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(1));
    const body = daemon.callsTo('PATCH', '/api/applications/app_github')[0].body as Record<string, unknown>;
    expect(body.clear_credentials).toBe(true);
    expect(body.credentials).toBeUndefined();
    expect(JSON.stringify(body)).not.toContain('secret');
  });

  it('reuses one client request id when a create receipt is lost', async () => {
    const initialCount = daemon.data.applications.length;
    let createCalls = 0;
    daemon.on('POST /api/applications', async (call) => {
      createCalls += 1;
      const response = await daemon.builtIn(call);
      if (createCalls === 1) throw new TypeError('fetch failed');
      return response;
    });
    await renderApplications();
    openDirectory();
    fireEvent.click(within(catalogCard('brave-search')).getByRole('button', { name: /Install/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Install Brave Search' }));
    fireEvent.change(dialog.getByLabelText(/Brave Search API key/), { target: { value: 'lost-receipt-secret' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Install app' }));

    expect(await dialog.findByText(/Cannot reach the OpenSUI daemon/)).toBeTruthy();
    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(1));
    expect(daemon.data.applications).toHaveLength(initialCount + 1);
    const firstBody = daemon.callsTo('POST', '/api/applications')[0].body as Record<string, unknown>;
    expect(firstBody.client_request_id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);

    fireEvent.click(dialog.getByRole('button', { name: 'Install app' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(2));
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Install Brave Search' })).toBeNull());
    const secondBody = daemon.callsTo('POST', '/api/applications')[1].body as Record<string, unknown>;
    expect(secondBody.client_request_id).toBe(firstBody.client_request_id);
    expect(daemon.data.applications).toHaveLength(initialCount + 1);
    expect(daemon.data.applications.filter((application) => application.slug === 'brave-search')).toHaveLength(1);
  });

  it('repairs an absent legacy Authorization prefix to the catalog Bearer scheme', async () => {
    const github = daemon.data.applications.find((application) => application.id === 'app_github');
    expect(github).toBeTruthy();
    delete github!.header_prefixes.Authorization;
    await renderApplications();

    fireEvent.click(within(installedCard('app_github')).getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure GitHub' }));
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await dialog.findByRole('alert');
    expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(0);
    fireEvent.change(dialog.getByLabelText(/GitHub personal access token/), { target: { value: 'replacement-test-only' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(1));
    expect(daemon.callsTo('PATCH', '/api/applications/app_github')[0].body).toMatchObject({
      header_prefixes: { Authorization: 'Bearer ' },
      credentials: { Authorization: 'replacement-test-only' },
    });
  });

  it('requires an explicit key decision before changing only the authentication method', async () => {
    await renderApplications();
    fireEvent.click(within(installedCard('app_github')).getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure GitHub' }));
    fireEvent.change(dialog.getByLabelText('Authentication'), { target: { value: 'oauth_link' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    expect((await dialog.findByRole('alert')).textContent).toMatch(/Clear the stored keys/);
    expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(0);
    fireEvent.click(dialog.getByLabelText('Clear stored keys'));
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(1));
    expect(daemon.callsTo('PATCH', '/api/applications/app_github')[0].body).toMatchObject({ auth_kind: 'oauth_link', clear_credentials: true });
  });

  it('reloads a conflicting edit without restoring access removed on another device', async () => {
    await renderApplications();
    fireEvent.click(within(installedCard('app_github')).getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure GitHub' }));
    const app = daemon.data.applications.find((item) => item.id === 'app_github')!;
    const previous = app.updated_at;
    Object.assign(app, { enabled: false, agent_access_mode: 'selected_agents', allowed_agent_ids: [], updated_at: '2070-01-01T12:00:00Z' });
    fireEvent.change(dialog.getByLabelText(/^Name/), { target: { value: 'Stale edit' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    expect(await dialog.findByText(/Another change was saved first/)).toBeTruthy();
    expect(daemon.callsTo('PATCH', '/api/applications/app_github')[0].body).toMatchObject({ base_revision: previous });
    expect(app.enabled).toBe(false);
    expect(app.allowed_agent_ids).toEqual([]);
    expect((dialog.getByRole('button', { name: 'Save changes' }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(dialog.getByRole('button', { name: 'Reload directory' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(1);
  });

  it('shows the access rules returned with a newer probe receipt before saving again', async () => {
    await renderApplications();
    daemon.on('POST /api/applications/app_github/probe', () => {
      const app = daemon.data.applications.find((item) => item.id === 'app_github')!;
      Object.assign(app, { enabled: false, agent_access_mode: 'selected_agents', allowed_agent_ids: [], updated_at: '2070-01-01T12:00:00Z' });
      return json({ application: app, tools: [], summary: 'The application changed during discovery.' });
    });
    fireEvent.click(within(installedCard('app_github')).getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure GitHub' }));
    fireEvent.click(dialog.getByRole('button', { name: /Save and test/ }));
    await dialog.findByText(/application changed during discovery/);
    expect(dialog.getByRole('radio', { name: 'Selected droplets' }).getAttribute('aria-checked')).toBe('true');
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(2));
    expect(daemon.callsTo('PATCH', '/api/applications/app_github')[1].body).toMatchObject({
      base_revision: '2070-01-01T12:00:00Z', enabled: false, agent_access_mode: 'selected_agents', allowed_agent_ids: [],
    });
  });

  it('preserves explicitly empty raw header markers on older HTTP records', async () => {
    const github = daemon.data.applications.find((application) => application.id === 'app_github');
    expect(github).toBeTruthy();
    daemon.data.applications.unshift({
      ...github!,
      id: 'app_legacy_raw',
      slug: null,
      name: 'Legacy Raw',
      credential_keys: ['Authorization', 'x-api-key'],
      header_prefixes: { Authorization: '', 'x-api-key': '' },
    });
    await renderApplications();

    fireEvent.click(within(installedCard('app_legacy_raw')).getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure Legacy Raw' }));
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_legacy_raw')).toHaveLength(1));
    expect(daemon.callsTo('PATCH', '/api/applications/app_legacy_raw')[0].body).toMatchObject({
      header_prefixes: { Authorization: '', 'x-api-key': '' },
    });
  });

  it('repairs an older empty-key OAuth app when a replacement token is saved', async () => {
    const github = daemon.data.applications.find((application) => application.id === 'app_github');
    const linear = daemon.data.applicationCatalog.find((entry) => entry.slug === 'linear');
    expect(github).toBeTruthy();
    expect(linear).toBeTruthy();
    daemon.data.applications.unshift({
      ...github!,
      id: 'app_legacy_linear',
      slug: 'linear',
      name: 'Linear',
      tagline: linear!.tagline,
      category: linear!.category,
      transport: 'http',
      url: linear!.default_url,
      command: null,
      args: [],
      auth_kind: 'oauth_link',
      credential_keys: [],
      header_prefixes: {},
      has_credentials: false,
      status: 'needs_credentials',
      discovered_tools: [],
      last_probed_at: null,
    });
    await renderApplications();

    fireEvent.click(within(installedCard('app_legacy_linear')).getByRole('button', { name: 'Add credentials' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure Linear' }));
    fireEvent.change(dialog.getByLabelText(/^Access token/), { target: { value: 'linear-repair-token' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_legacy_linear')).toHaveLength(1));
    expect(daemon.callsTo('PATCH', '/api/applications/app_legacy_linear')[0].body).toMatchObject({
      auth_kind: 'oauth_link',
      credentials: { Authorization: 'linear-repair-token' },
      header_prefixes: { Authorization: 'Bearer ' },
    });
    expect(daemon.data.applications.find((application) => application.id === 'app_legacy_linear')?.credential_keys).toEqual(['Authorization']);
  });

  it('derives stdio credential wiring and requires explicit replacement after a destination change', async () => {
    await renderApplications();
    fireEvent.click(within(installedCard('app_github')).getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure GitHub' }));

    fireEvent.change(dialog.getByLabelText(/^Transport/), { target: { value: 'stdio' } });
    expect(dialog.getByText(/stdio environment/)).toBeTruthy();
    fireEvent.change(dialog.getByLabelText(/^Command/), { target: { value: 'npx' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    expect((await dialog.findByRole('alert')).textContent).toMatch(/Clear the stored keys or enter replacement values/);
    expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(0);

    fireEvent.change(dialog.getByLabelText(/GitHub personal access token/), { target: { value: 'stdio-replacement-secret' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(1));
    const body = daemon.callsTo('PATCH', '/api/applications/app_github')[0].body as Record<string, unknown>;
    expect(body).toMatchObject({
      transport: 'stdio',
      url: null,
      command: 'npx',
      args: [],
      header_prefixes: {},
      credentials: { Authorization: 'stdio-replacement-secret' },
    });
    expect(body.clear_credentials).toBeUndefined();
  });

  it('permits an empty selected droplet scope as explicit deny-all', async () => {
    daemon.data.agents = [
      agent({ id: 'agent_kori', name: 'Kori', role_title: 'Backend Lead' }),
      agent({ id: 'agent_mizu', name: 'Mizu', role_title: 'QA Engineer' }),
    ];
    await renderApplications();
    const card = installedCard('app_posthog');
    fireEvent.click(within(card).getByRole('button', { name: 'More actions for PostHog' }));
    fireEvent.click(within(card).getByRole('menuitem', { name: /Droplet access/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure PostHog' }));

    fireEvent.click(dialog.getByRole('radio', { name: 'All droplets' }));
    fireEvent.click(dialog.getByRole('radio', { name: 'Selected droplets' }));
    expect((dialog.getByRole('checkbox', { name: /Kori/ }) as HTMLInputElement).checked).toBe(false);
    expect((dialog.getByRole('checkbox', { name: /Mizu/ }) as HTMLInputElement).checked).toBe(false);
    expect(dialog.getByText(/0 droplets — all droplets denied/)).toBeTruthy();
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_posthog')).toHaveLength(1));
    expect(daemon.callsTo('PATCH', '/api/applications/app_posthog')[0].body).toMatchObject({
      agent_access_mode: 'selected_agents',
      allowed_agent_ids: [],
    });
  });

  it('scrolls the access editor into view once rather than on each rerender', async () => {
    const original = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollIntoView');
    const scrollIntoView = vi.fn();
    Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', { value: scrollIntoView, configurable: true, writable: true });
    try {
      await renderApplications();
      const card = installedCard('app_posthog');
      fireEvent.click(within(card).getByRole('button', { name: 'More actions for PostHog' }));
      fireEvent.click(within(card).getByRole('menuitem', { name: /Droplet access/ }));
      const dialog = within(await screen.findByRole('dialog', { name: 'Configure PostHog' }));
      await waitFor(() => expect(scrollIntoView).toHaveBeenCalledTimes(1));
      fireEvent.change(dialog.getByLabelText(/^Name/), { target: { value: 'PostHog Analytics' } });
      await waitFor(() => expect(scrollIntoView).toHaveBeenCalledTimes(1));
    } finally {
      if (original) Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', original);
      else Reflect.deleteProperty(HTMLElement.prototype, 'scrollIntoView');
    }
  });

  it('ignores a pending list refresh after a successful mutation', async () => {
    const staleApplications = JSON.parse(JSON.stringify(daemon.data.applications)) as typeof daemon.data.applications;
    let listCalls = 0;
    let releasePendingList: () => void = () => undefined;
    daemon.on('GET /api/applications', (call) => {
      listCalls += 1;
      if (listCalls === 1) return daemon.builtIn(call);
      if (listCalls === 2) {
        return new Promise<Response>((resolve) => {
          releasePendingList = () => resolve(json({ applications: staleApplications, catalog: daemon.data.applicationCatalog }));
        });
      }
      return daemon.builtIn(call);
    });
    await renderApplications();

    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    await waitFor(() => expect(listCalls).toBe(2));
    fireEvent.click(within(installedCard('app_obsidian')).getByRole('button', { name: 'Enable' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_obsidian')).toHaveLength(1));
    await act(async () => {
      releasePendingList();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(within(installedCard('app_obsidian')).queryByRole('button', { name: 'Enable' })).toBeNull();
    expect(within(installedCard('app_obsidian')).getByRole('button', { name: 'Test and discover' })).toBeTruthy();
  });

  it('clears stale applications when locked and never falls back to demo mutations', async () => {
    daemon.on('GET /api/agents', () => daemon.callsTo('POST', '/api/auth/logout').length ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    const harness = await renderApplications();
    await act(async () => {
      expect(await harness.value().signOut()).toBe(true);
    });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));
    await waitFor(() => expect(screen.queryByText('GitHub')).toBeNull());

    fireEvent.click(screen.getByRole('button', { name: /Custom app/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Add custom app' }));
    fireEvent.change(dialog.getByLabelText(/^Name/), { target: { value: 'Locked App' } });
    fireEvent.change(dialog.getByLabelText(/MCP server URL/), { target: { value: 'https://locked.example.com/mcp' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Add app' }));
    expect(await dialog.findByText(/only while the daemon is live or demo mode is active/)).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(0);
  });

  it('closes the editor on sign-out and discards a late save before it can start a probe', async () => {
    let releaseReceipt!: () => void;
    let releaseHydration!: () => void;
    let loadingAfterLogout = false;
    const pendingReceipt = new Promise<void>((resolve) => { releaseReceipt = resolve; });
    const pendingHydration = new Promise<void>((resolve) => { releaseHydration = resolve; });
    daemon.on('POST /api/applications', async (call) => {
      const committed = await daemon.builtIn(call);
      await pendingReceipt;
      return committed;
    });
    daemon.on('GET /api/agents', async () => {
      if (!daemon.callsTo('POST', '/api/auth/logout').length) return json(daemon.data.agents);
      loadingAfterLogout = true;
      await pendingHydration;
      return json({ error: 'unauthorized' }, 401);
    });
    const harness = await renderApplications();
    fireEvent.click(screen.getByRole('button', { name: /Custom app/ }));
    const dialog = within(await screen.findByRole('dialog'));
    fireEvent.change(dialog.getByLabelText(/^Name/), { target: { value: 'Private workspace app' } });
    fireEvent.change(dialog.getByLabelText(/MCP server URL/), { target: { value: 'https://example.test/mcp' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Save and test' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(1));
    const saved = daemon.data.applications.find((app) => app.name === 'Private workspace app')!;
    let signedOut!: Promise<boolean>;
    await act(async () => { signedOut = harness.value().signOut(); });
    await waitFor(() => expect(loadingAfterLogout).toBe(true));
    expect(harness.value().state.connectionMode).toBe('live');
    expect(screen.queryByRole('dialog')).toBeTruthy();
    await act(async () => { releaseReceipt(); });
    expect(daemon.callsTo('POST', `/api/applications/${saved.id}/probe`)).toHaveLength(0);
    expect(screen.queryByText('Private workspace app')).toBeNull();
    await act(async () => { releaseHydration(); expect(await signedOut).toBe(true); });
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('locked'));

    expect(screen.queryByRole('dialog')).toBeNull();
    expect(screen.queryByText('Private workspace app')).toBeNull();
    expect(daemon.callsTo('POST', `/api/applications/${saved.id}/probe`)).toHaveLength(0);
    expect(harness.value().state.notices.some((notice) => notice.message.includes(saved.name))).toBe(false);
  });

  it('can revoke a stored grant even after discovery returns no tools', async () => {
    const github = daemon.data.applications.find((app) => app.id === 'app_github')!;
    github.discovered_tools = [];
    daemon.data.applicationToolGrants[github.id] = ['retired_tool'];
    await renderApplications();
    const card = within(installedCard(github.id));
    fireEvent.click(card.getByText('Discovered tools (0)'));
    const stale = await card.findByRole('checkbox', { name: 'Allow retired_tool' }) as HTMLInputElement;
    expect(stale.checked).toBe(true);
    expect(card.getByText('0 of 0 discovered tools allowed.')).toBeTruthy();
    fireEvent.click(stale);
    fireEvent.click(card.getByRole('button', { name: 'Save tool permissions' }));
    await waitFor(() => expect(daemon.data.applicationToolGrants[github.id]).toEqual([]));
    expect(card.queryByText('retired_tool')).toBeNull();
  });

  it('loads deny-all tool permissions and saves sorted exact names for allow and revoke', async () => {
    await renderApplications();
    const card = installedCard('app_github');
    expect(daemon.callsTo('GET', '/api/applications/app_github/agent-tools')).toHaveLength(0);
    openDiscoveredTools(card);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/applications/app_github/agent-tools')).toHaveLength(1));
    expect(await within(card).findByText(/No tools currently allowed/)).toBeTruthy();
    expect(within(card).getByText(/0 of 3 discovered tools allowed/)).toBeTruthy();
    expect(within(card).getAllByText('Read-like action')).toHaveLength(2);
    expect(within(card).getByText('May affect external services')).toBeTruthy();

    const search = within(card).getByRole('checkbox', { name: 'Allow github_search' }) as HTMLInputElement;
    const update = within(card).getByRole('checkbox', { name: 'Allow github_update' }) as HTMLInputElement;
    expect(search.checked).toBe(false);
    expect(update.checked).toBe(false);
    fireEvent.click(update);
    fireEvent.click(search);
    fireEvent.click(within(card).getByRole('button', { name: 'Save tool permissions' }));
    await waitFor(() => expect(daemon.callsTo('PUT', '/api/applications/app_github/agent-tools')).toHaveLength(1));
    expect(daemon.callsTo('PUT', '/api/applications/app_github/agent-tools')[0].body).toEqual({
      tools: ['github_search', 'github_update'],
      if_current: { application_revision: expect.any(String), tools: [] },
    });
    expect(await within(card).findByText(/2 of 3 discovered tools allowed/)).toBeTruthy();

    fireEvent.click(update);
    fireEvent.click(within(card).getByRole('button', { name: 'Save tool permissions' }));
    await waitFor(() => expect(daemon.callsTo('PUT', '/api/applications/app_github/agent-tools')).toHaveLength(2));
    expect(daemon.callsTo('PUT', '/api/applications/app_github/agent-tools')[1].body).toEqual({
      tools: ['github_search'],
      if_current: { application_revision: expect.any(String), tools: ['github_search', 'github_update'] },
    });
    expect(await within(card).findByText(/1 of 3 discovered tools allowed/)).toBeTruthy();
  });

  it('reports tool permission load errors and retries them', async () => {
    daemon.on('GET /api/applications/app_github/agent-tools', () => json({ error: 'permission load exploded' }, 500));
    await renderApplications();
    const card = installedCard('app_github');
    openDiscoveredTools(card);
    expect(await within(card).findByText(/permission load exploded/)).toBeTruthy();

    daemon.restore('GET /api/applications/app_github/agent-tools');
    fireEvent.click(within(card).getByRole('button', { name: 'Retry load' }));
    await waitFor(() => expect(daemon.callsTo('GET', '/api/applications/app_github/agent-tools')).toHaveLength(2));
    expect(await within(card).findByText(/No tools currently allowed/)).toBeTruthy();
  });

  it('keeps tool selections after a save error and retries the same explicit grant', async () => {
    let failSave = true;
    daemon.on('PUT /api/applications/app_github/agent-tools', (call) => failSave ? json({ error: 'grant write exploded' }, 500) : daemon.builtIn(call));
    await renderApplications();
    const card = installedCard('app_github');
    openDiscoveredTools(card);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/applications/app_github/agent-tools')).toHaveLength(1));
    const search = within(card).getByRole('checkbox', { name: 'Allow github_search' }) as HTMLInputElement;
    fireEvent.click(search);
    fireEvent.click(within(card).getByRole('button', { name: 'Save tool permissions' }));
    await waitFor(() => expect(daemon.callsTo('PUT', '/api/applications/app_github/agent-tools')).toHaveLength(1));
    expect(await within(card).findByText(/grant write exploded/)).toBeTruthy();
    expect(search.checked).toBe(true);

    failSave = false;
    fireEvent.click(within(card).getByRole('button', { name: 'Retry save' }));
    await waitFor(() => expect(daemon.callsTo('PUT', '/api/applications/app_github/agent-tools')).toHaveLength(2));
    expect(daemon.callsTo('PUT', '/api/applications/app_github/agent-tools')[1].body)
      .toEqual(daemon.callsTo('PUT', '/api/applications/app_github/agent-tools')[0].body);
    expect(await within(card).findByText(/1 of 3 discovered tools allowed/)).toBeTruthy();
  });

  it('requires a fresh selection when another operator revokes a tool', async () => {
    daemon.data.applicationToolGrants.app_github = ['github_update'];
    await renderApplications();
    const card = within(installedCard('app_github'));
    openDiscoveredTools(installedCard('app_github'));
    await card.findByText(/1 of 3 discovered tools allowed/);
    fireEvent.click(card.getByRole('checkbox', { name: 'Allow github_search' }));
    daemon.data.applicationToolGrants.app_github = [];
    fireEvent.click(card.getByRole('button', { name: 'Save tool permissions' }));
    const reload = await card.findByRole('button', { name: 'Reload permissions' });
    expect(daemon.data.applicationToolGrants.app_github).toEqual([]);
    expect(card.queryByRole('button', { name: 'Retry save' })).toBeNull();
    fireEvent.click(reload);
    await card.findByText(/0 of 3 discovered tools allowed/);
    expect((card.getByRole('checkbox', { name: 'Allow github_update' }) as HTMLInputElement).checked).toBe(false);
    fireEvent.click(card.getByRole('checkbox', { name: 'Allow github_search' }));
    fireEvent.click(card.getByRole('button', { name: 'Save tool permissions' }));
    await card.findByText(/1 of 3 discovered tools allowed/);
    expect(daemon.data.applicationToolGrants.app_github).toEqual(['github_search']);
  });

  it('keeps demo tool permissions local without real agent-tool calls', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<ApplicationsView />);
    await harness.ready('demo');
    await screen.findByText('GitHub');
    const card = installedCard('app_github');
    openDiscoveredTools(card);
    expect(await within(card).findByText(/No tools currently allowed/)).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/applications/app_github/agent-tools')).toHaveLength(0);

    fireEvent.click(within(card).getByRole('checkbox', { name: 'Allow github_search' }));
    fireEvent.click(within(card).getByRole('button', { name: 'Save tool permissions' }));
    expect(await within(card).findByText(/1 of 3 discovered tools allowed/)).toBeTruthy();
    expect(daemon.callsTo('PUT', '/api/applications/app_github/agent-tools')).toHaveLength(0);

    fireEvent.click(screen.getByRole('tab', { name: /App directory/ }));
    fireEvent.click(screen.getByRole('tab', { name: /Installed apps/ }));
    openDiscoveredTools(installedCard('app_github'));
    expect(await within(installedCard('app_github')).findByText(/1 of 3 discovered tools allowed/)).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/applications/app_github/agent-tools')).toHaveLength(0);
  });

  it('drops discovered tools and explicit grants when the application destination changes', async () => {
    await renderApplications();
    const card = installedCard('app_github');
    openDiscoveredTools(card);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/applications/app_github/agent-tools')).toHaveLength(1));
    fireEvent.click(within(card).getByRole('checkbox', { name: 'Allow github_search' }));
    fireEvent.click(within(card).getByRole('button', { name: 'Save tool permissions' }));
    await waitFor(() => expect(daemon.callsTo('PUT', '/api/applications/app_github/agent-tools')).toHaveLength(1));

    fireEvent.click(within(card).getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure GitHub' }));
    fireEvent.change(dialog.getByLabelText(/MCP server URL/), { target: { value: 'https://mcp.example.com/new' } });
    fireEvent.change(dialog.getByLabelText(/GitHub personal access token/), { target: { value: 'new-endpoint-secret' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(1));

    const updated = daemon.data.applications.find((application) => application.id === 'app_github');
    expect(updated?.discovered_tools).toEqual([]);
    expect(daemon.data.applicationToolGrants.app_github).toBeUndefined();
    await waitFor(() => expect(within(card).queryByRole('checkbox', { name: 'Allow github_search' })).toBeNull());
    expect(within(card).getByText('Not tested')).toBeTruthy();
  });

  it.each(['demo', 'live'] as const)('requires new tool grants after rotating credentials in %s', async (mode) => {
    daemon.setOffline(mode === 'demo');
    const harness = renderWithWorkspace(<ApplicationsView />);
    await harness.ready(mode);
    await screen.findByText('GitHub');
    const card = within(installedCard('app_github'));
    openDiscoveredTools(installedCard('app_github'));
    fireEvent.click(await card.findByRole('checkbox', { name: 'Allow github_search' }));
    fireEvent.click(card.getByRole('button', { name: 'Save tool permissions' }));
    await card.findByText('1 of 3 discovered tools allowed.');

    fireEvent.click(card.getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog'));
    fireEvent.change(dialog.getByLabelText(/GitHub personal access token/), { target: { value: 'replacement-test-only' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Save changes' }));
    await card.findByText('Not tested');
    fireEvent.click(card.getByRole('button', { name: 'Test and discover' }));
    await card.findByText('0 of 3 discovered tools allowed.');
    expect((card.getByRole('checkbox', { name: 'Allow github_search' }) as HTMLInputElement).checked).toBe(false);
  });
});
