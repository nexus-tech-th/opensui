import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { agent, installFakeDaemon, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { ApplicationsView } from './ApplicationsView';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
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

function openDirectory() {
  fireEvent.click(screen.getByRole('tab', { name: /App Directory/ }));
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

    fireEvent.click(within(categoryBar).getByRole('button', { name: 'Data & Analytics' }));
    expect(Array.from(document.querySelectorAll('[data-catalog-slug]'), (card) => card.getAttribute('data-catalog-slug')).sort()).toEqual(['bigquery', 'postgresql', 'posthog']);
    fireEvent.click(within(categoryBar).getByRole('button', { name: 'Automation' }));
    expect(Array.from(document.querySelectorAll('[data-catalog-slug]'), (card) => card.getAttribute('data-catalog-slug')).sort()).toEqual(['apify', 'playwright', 'stripe']);

    fireEvent.click(within(categoryBar).getByRole('button', { name: 'All' }));
    fireEvent.change(screen.getByLabelText(/Search the directory/), { target: { value: 'brave' } });
    expect(Array.from(document.querySelectorAll('[data-catalog-slug]'), (card) => card.getAttribute('data-catalog-slug'))).toEqual(['brave-search']);

    const brave = catalogCard('brave-search');
    fireEvent.click(within(brave).getByRole('button', { name: /starter prompts/ }));
    fireEvent.click(within(brave).getByRole('button', { name: /Copy starter prompt: Research current best practices/ }));
    expect(writeText).toHaveBeenCalledWith('Research current best practices for MCP streamable HTTP authentication.');
    fireEvent.click(within(brave).getByRole('button', { name: /Open Brave Search documentation/ }));
    await waitFor(() => expect(open).toHaveBeenCalledWith('https://github.com/brave/brave-search-mcp-server/', '_blank', 'noopener,noreferrer'));
    open.mockRestore();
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
    const secretInput = dialog.getByLabelText(/Brave Search API key/) as HTMLInputElement;
    fireEvent.change(secretInput, { target: { value: 'brave-live-secret' } });
    fireEvent.click(dialog.getByRole('button', { name: /Save & Test Connection/ }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(1));
    expect(secretInput.value).toBe('');
    const body = daemon.callsTo('POST', '/api/applications')[0].body as Record<string, unknown>;
    expect(body).toMatchObject({
      slug: 'brave-search',
      transport: 'stdio',
      command: 'npx',
      args: ['-y', '@brave/brave-search-mcp-server', '--transport', 'stdio'],
      auth_kind: 'api_key',
      credentials: { BRAVE_API_KEY: 'brave-live-secret' },
      agent_access_mode: 'all_agents',
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications/app_6/probe')).toHaveLength(1));
    expect(await dialog.findByText(/3 tools discovered/)).toBeTruthy();
    expect(dialog.getByText(/brave_search_search/)).toBeTruthy();
    fireEvent.click(dialog.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_6')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(1);
  });

  it('creates custom HTTP and stdio apps, including per-droplet selected access', async () => {
    daemon.data.agents = [
      agent({ id: 'agent_kori', name: 'Kori', role_title: 'Backend Lead' }),
      agent({ id: 'agent_mizu', name: 'Mizu', role_title: 'QA Engineer' }),
    ];
    await renderApplications();

    fireEvent.click(screen.getByRole('button', { name: /Custom App/ }));
    let dialog = within(await screen.findByRole('dialog', { name: 'Add Custom App' }));
    fireEvent.change(dialog.getByLabelText(/^Name/), { target: { value: 'Research HTTP' } });
    fireEvent.change(dialog.getByLabelText(/MCP server URL/), { target: { value: 'https://mcp.example.com/mcp' } });
    fireEvent.change(dialog.getByLabelText(/^Authentication/), { target: { value: 'api_key' } });
    const httpSecret = dialog.getByLabelText(/Secret value/) as HTMLInputElement;
    fireEvent.change(httpSecret, { target: { value: 'custom-http-secret' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Add App' }));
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

    fireEvent.click(screen.getByRole('button', { name: /Custom App/ }));
    dialog = within(await screen.findByRole('dialog', { name: 'Add Custom App' }));
    fireEvent.change(dialog.getByLabelText(/^Name/), { target: { value: 'Local Tools' } });
    fireEvent.change(dialog.getByLabelText(/^Transport/), { target: { value: 'stdio' } });
    fireEvent.change(dialog.getByLabelText(/^Command/), { target: { value: 'npx' } });
    fireEvent.change(dialog.getByLabelText(/Arguments/), { target: { value: '-y\nlocal-tools-mcp' } });
    fireEvent.click(dialog.getByRole('radio', { name: 'Selected droplets' }));
    fireEvent.click(dialog.getByRole('checkbox', { name: /Kori/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Add App' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(2));
    expect(daemon.callsTo('POST', '/api/applications')[1].body).toMatchObject({
      name: 'Local Tools',
      transport: 'stdio',
      command: 'npx',
      args: ['-y', 'local-tools-mcp'],
      agent_access_mode: 'selected_agents',
      allowed_agent_ids: ['agent_mizu'],
    });
  });

  it('sends a raw header for an API key and leaves its value out of later updates', async () => {
    await renderApplications();
    openDirectory();
    fireEvent.click(within(catalogCard('exa')).getByRole('button', { name: /Install/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Install Exa' }));
    fireEvent.change(dialog.getByLabelText(/^Exa API key/), { target: { value: 'exa-fixture' } });
    fireEvent.click(dialog.getByRole('button', { name: /Save & Test Connection/ }));
    await dialog.findByText(/3 tools discovered/);
    expect(daemon.callsTo('POST', '/api/applications')[0].body).toMatchObject({
      credentials: { 'x-api-key': 'exa-fixture' },
      header_prefixes: { 'x-api-key': '' },
    });
    fireEvent.click(dialog.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_6')).toHaveLength(1));
    expect(daemon.callsTo('PATCH', '/api/applications/app_6')[0].body).not.toHaveProperty('credentials');
  });

  it('probes the newly saved application in demo mode and keeps it after a second save', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<ApplicationsView />);
    await harness.ready('demo');
    await screen.findByText('GitHub');
    openDirectory();
    fireEvent.click(within(catalogCard('linear')).getByRole('button', { name: /Install/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Install Linear' }));
    fireEvent.change(dialog.getByLabelText(/^Access token/), { target: { value: 'demo-token' } });
    fireEvent.click(dialog.getByRole('button', { name: /Save & Test Connection/ }));
    expect(await dialog.findByText(/Linear connected/)).toBeTruthy();
    fireEvent.click(dialog.getByRole('button', { name: 'Save Changes' }));
    fireEvent.click(screen.getByRole('tab', { name: /Installed/ }));
    const installed = within(await screen.findByRole('tabpanel', { name: /Installed Apps/ }));
    expect(installed.getAllByText('Linear')).toHaveLength(1);
    expect(daemon.callsTo('POST', '/api/applications')).toHaveLength(0);
  });

  it('tests a connection and lists each discovered MCP tool in the installed card disclosure', async () => {
    await renderApplications();
    const card = installedCard('app_context7');
    fireEvent.click(within(card).getByRole('button', { name: 'Test & Discover' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/applications/app_context7/probe')).toHaveLength(1));
    expect(await within(card).findByText('Connected')).toBeTruthy();
    expect(within(card).getByText('Discovered tools (3)')).toBeTruthy();
    expect(within(card).getByText('context7_search')).toBeTruthy();
    expect(within(card).getByText('context7_get')).toBeTruthy();
    expect(within(card).getByText('context7_update')).toBeTruthy();
  });

  it('uses status-driven primary CTAs, one overflow menu, and two-step delete', async () => {
    await renderApplications();
    expect(within(installedCard('app_github')).getByRole('button', { name: 'Configure' })).toBeTruthy();
    expect(within(installedCard('app_posthog')).getByRole('button', { name: 'Add Credentials' })).toBeTruthy();
    expect(within(installedCard('app_figma')).getByRole('button', { name: 'Test & Discover' })).toBeTruthy();
    expect(within(installedCard('app_context7')).getByRole('button', { name: 'Test & Discover' })).toBeTruthy();
    expect(within(installedCard('app_obsidian')).getByRole('button', { name: 'Enable' })).toBeTruthy();

    const card = installedCard('app_obsidian');
    fireEvent.click(within(card).getByRole('button', { name: 'More actions for Obsidian' }));
    const menu = within(card).getByRole('menu', { name: 'Actions for Obsidian' });
    expect(within(menu).getByRole('menuitem', { name: /Test & Discover Tools/ })).toBeTruthy();
    expect(within(menu).getByRole('menuitem', { name: /Configure & Vault Keys/ })).toBeTruthy();
    expect(within(menu).getByRole('menuitem', { name: /Droplet Access/ })).toBeTruthy();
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
    fireEvent.click(within(card).getByRole('menuitem', { name: /Droplet Access/ }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Configure PostHog' }));
    expect((dialog.getByRole('radio', { name: 'Selected droplets' }) as HTMLElement).getAttribute('aria-checked')).toBe('true');
    fireEvent.click(dialog.getByRole('checkbox', { name: /Mizu/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Save Changes' }));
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
    fireEvent.click(dialog.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/applications/app_github')).toHaveLength(1));
    const body = daemon.callsTo('PATCH', '/api/applications/app_github')[0].body as Record<string, unknown>;
    expect(body.clear_credentials).toBe(true);
    expect(body.credentials).toBeUndefined();
    expect(JSON.stringify(body)).not.toContain('secret');
  });
});
