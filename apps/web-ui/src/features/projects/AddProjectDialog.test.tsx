import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { createDemoProjects } from '../../lib/demo-data';
import { agent, installFakeDaemon, json, renderWithWorkspace, thread, type FakeDaemon } from '../../test/fake-daemon';
import { DropletStudio } from '../droplet-studio/DropletStudio';
import { AddProjectDialog } from './AddProjectDialog';

function seedWorkspace(daemon: FakeDaemon) {
  daemon.data.agents = [agent({ id: 'agent_kori', name: 'Kori', role_title: 'Backend Lead' })];
  daemon.data.projects = structuredClone(createDemoProjects());
  daemon.data.threads = [];
  daemon.data.projectAgents = {
    proj_parity: [{ project_id: 'proj_parity', agent_id: 'agent_kori', role_in_project: 'Lead', is_primary: true }],
  };
}

async function renderAddFlow(daemon: FakeDaemon, { studio = false }: { studio?: boolean } = {}) {
  const harness = renderWithWorkspace(<><AddProjectDialog />{studio && <DropletStudio />}</>);
  await harness.ready('live');
  await act(async () => harness.value().openAddProject());
  await screen.findByRole('dialog', { name: 'Add a project' });
  return harness;
}

async function pastePath(path: string) {
  const dialog = await screen.findByRole('dialog', { name: 'Add a project' });
  const input = within(dialog).getByLabelText('Search found projects or paste a path');
  fireEvent.change(input, { target: { value: path } });
  await within(dialog).findByText(/press Enter to use it/);
  fireEvent.keyDown(input, { key: 'Enter' });
  return within(await screen.findByRole('dialog', { name: 'Project details' }));
}

function folderButton(name: string) {
  const list = screen.getByRole('listbox', { name: 'Folders' });
  const button = within(list).getByText(name, { exact: true }).closest('button');
  if (!button) throw new Error(`folder row not found: ${name}`);
  return button;
}

async function openProjectsInPicker() {
  fireEvent.click(await screen.findByRole('button', { name: 'Browse folders…' }));
  const list = await screen.findByRole('listbox', { name: 'Folders' });
  fireEvent.doubleClick(await within(list).findByText('projects'));
  expect(await within(list).findByText('tea-shop')).toBeTruthy();
  return list;
}

async function settleBrowser() {
  await act(async () => {
    await new Promise((resolve) => window.setTimeout(resolve, 30));
  });
}

describe('Add project flow', () => {
  it('renders, filters, keyboard-selects found projects, and opens an already-added project', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    const harness = await renderAddFlow(daemon);

    expect(await screen.findByText('tea-shop')).toBeTruthy();
    expect(screen.getByText('~/projects/tea-shop')).toBeTruthy();
    expect(screen.getAllByText(/main/).length).toBeGreaterThan(0);
    expect(screen.getByText(/Found on fake-daemon/)).toBeTruthy();

    const input = screen.getByLabelText('Search found projects or paste a path');
    fireEvent.change(input, { target: { value: 'cafe' } });
    expect(screen.queryByText('tea-shop')).toBeNull();
    expect(screen.getByText('open-cafe')).toBeTruthy();
    fireEvent.keyDown(input, { key: 'ArrowDown' });
    await waitFor(() => expect(screen.getByRole('option', { name: /open-cafe/ }).getAttribute('aria-selected')).toBe('true'));
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(await screen.findByRole('dialog', { name: 'Project details' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Back' }));

    fireEvent.change(screen.getByLabelText('Search found projects or paste a path'), { target: { value: 'mobile' } });
    const added = await screen.findByRole('option', { name: /opensui-mobile/ });
    expect(within(added).getByText('Added')).toBeTruthy();
    fireEvent.click(added);
    await waitFor(() => expect(harness.value().state.projectDetailRequest?.projectId).toBe('proj_parity'));
    expect(harness.value().state.activeView).toBe('projects');
    expect(screen.queryByRole('dialog', { name: 'Add a project' })).toBeNull();
  });

  it('browses by mouse and keyboard, toggles hidden folders, creates a folder, and selects it', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    await renderAddFlow(daemon);

    fireEvent.click(await screen.findByRole('button', { name: 'Browse folders…' }));
    const list = await screen.findByRole('listbox', { name: 'Folders' });
    // Inside the daemon user's home the path bar starts at ~ rather than the filesystem root.
    expect(screen.getByRole('button', { name: 'Home folder' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Filesystem root' })).toBeNull();
    expect(screen.queryByText(/^Browsing /)).toBeNull();
    expect(await within(list).findByText('projects')).toBeTruthy();

    fireEvent.doubleClick(folderButton('projects'));
    expect(await within(list).findByText('tea-shop')).toBeTruthy();
    fireEvent.click(folderButton('tea-shop'));
    fireEvent.keyDown(folderButton('tea-shop'), { key: 'ArrowRight' });
    expect(await within(list).findByText('web')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'projects' }));
    expect(await within(list).findByText('tea-shop')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: /Go up one folder/ }));
    expect(await within(list).findByText('Documents')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: /Go up one folder/ }));
    expect(await screen.findByRole('button', { name: 'Filesystem root' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Home folder' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /Go to home folder/ }));
    expect(await within(list).findByText('projects')).toBeTruthy();

    const browseCallsBefore = daemon.callsTo('POST', '/api/fs/browse').length;
    fireEvent.click(screen.getByLabelText('Show hidden folders'));
    await within(list).findByText('.config');
    await waitFor(() => expect(daemon.callsTo('POST', '/api/fs/browse').length).toBeGreaterThan(browseCallsBefore));
    expect(daemon.callsTo('POST', '/api/fs/browse').at(-1)?.body).toMatchObject({ path: '/home/demo', show_hidden: true });

    fireEvent.doubleClick(folderButton('projects'));
    fireEvent.click(await screen.findByRole('button', { name: /New folder/ }));
    fireEvent.change(screen.getByLabelText('New folder name'), { target: { value: 'brand-new' } });
    fireEvent.click(screen.getByRole('button', { name: 'Create folder' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/fs/mkdir')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/fs/mkdir')[0].body).toEqual({ parent: '/home/demo/projects', name: 'brand-new' });
    expect(await screen.findByText('Selected brand-new')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Use “brand-new”' }));
    expect(await screen.findByRole('dialog', { name: 'Project details' })).toBeTruthy();
  });

  it('ignores a slow discovery scan started before close and reopen', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    const pending: Array<{ call: Parameters<FakeDaemon['builtIn']>[0]; resolve: (response: Response) => void }> = [];
    daemon.on('POST /api/fs/discover-projects', (call) => new Promise<Response>((resolve) => {
      pending.push({ call, resolve });
    }));
    const harness = await renderAddFlow(daemon);
    await waitFor(() => expect(pending).toHaveLength(1));

    await act(async () => harness.value().closeAddProject());
    await act(async () => harness.value().openAddProject());
    await screen.findByRole('dialog', { name: 'Add a project' });
    await waitFor(() => expect(pending).toHaveLength(2));

    await act(async () => {
      pending[0].resolve(daemon.builtIn(pending[0].call));
    });
    expect(screen.queryByText('tea-shop')).toBeNull();
    expect(screen.getByLabelText('Looking for git projects')).toBeTruthy();

    await act(async () => {
      pending[1].resolve(daemon.builtIn(pending[1].call));
    });
    expect(await screen.findByText('tea-shop')).toBeTruthy();
    expect(screen.queryByLabelText('Looking for git projects')).toBeNull();
  });

  it('keeps a path the person is typing when the first folder listing arrives late', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    await renderAddFlow(daemon);
    const pending: Array<{ call: Parameters<FakeDaemon['builtIn']>[0]; resolve: (response: Response) => void }> = [];
    daemon.on('POST /api/fs/browse', (call) => {
      if (pending.length === 0) return new Promise<Response>((resolve) => { pending.push({ call, resolve }); });
      return daemon.builtIn(call);
    });
    fireEvent.click(await screen.findByRole('button', { name: 'Browse folders…' }));
    await waitFor(() => expect(pending).toHaveLength(1));

    const typed = screen.getByLabelText('Type or paste a folder path') as HTMLInputElement;
    fireEvent.change(typed, { target: { value: '~/projects' } });
    await act(async () => {
      pending[0].resolve(daemon.builtIn(pending[0].call));
    });
    expect(typed.value).toBe('~/projects');

    fireEvent.keyDown(typed, { key: 'Enter' });
    const list = screen.getByRole('listbox', { name: 'Folders' });
    expect(await within(list).findByText('tea-shop')).toBeTruthy();
    expect(typed.value).toBe('~/projects');
  });

  it('drops a folder pick when the person navigates elsewhere before it resolves', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    await renderAddFlow(daemon);
    fireEvent.click(await screen.findByRole('button', { name: 'Browse folders…' }));
    const list = await screen.findByRole('listbox', { name: 'Folders' });
    expect(await within(list).findByText('Documents')).toBeTruthy();
    fireEvent.click(folderButton('projects'));

    const pending: Array<{ call: Parameters<FakeDaemon['builtIn']>[0]; resolve: (response: Response) => void }> = [];
    daemon.on('POST /api/fs/browse', (call) => new Promise<Response>((resolve) => {
      pending.push({ call, resolve });
    }));
    fireEvent.click(screen.getByRole('button', { name: 'Use “projects”' }));
    await waitFor(() => expect(pending).toHaveLength(1));
    fireEvent.doubleClick(folderButton('Downloads'));
    await waitFor(() => expect(pending).toHaveLength(2));

    // The pick answers first, but the person has already moved on to Downloads.
    await act(async () => {
      pending[0].resolve(daemon.builtIn(pending[0].call));
    });
    expect(screen.queryByRole('dialog', { name: 'Project details' })).toBeNull();
    daemon.restore('POST /api/fs/browse');
    await act(async () => {
      pending[1].resolve(daemon.builtIn(pending[1].call));
    });
    await waitFor(() => expect((screen.getByLabelText('Type or paste a folder path') as HTMLInputElement).value).toBe('~/Downloads'));
    expect(screen.queryByRole('dialog', { name: 'Project details' })).toBeNull();
    expect((screen.getByRole('button', { name: /^Use “Downloads”/ }) as HTMLButtonElement).disabled).toBe(false);
  });

  it('drops a folder pick that resolves after the person pressed Back', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    await renderAddFlow(daemon);
    await openProjectsInPicker();
    fireEvent.click(folderButton('tea-shop'));

    const pending: Array<{ call: Parameters<FakeDaemon['builtIn']>[0]; resolve: (response: Response) => void }> = [];
    daemon.on('POST /api/fs/browse', (call) => new Promise<Response>((resolve) => {
      pending.push({ call, resolve });
    }));
    fireEvent.click(screen.getByRole('button', { name: 'Use “tea-shop”' }));
    await waitFor(() => expect(pending).toHaveLength(1));

    fireEvent.click(screen.getByRole('button', { name: 'Back' }));
    await screen.findByRole('button', { name: 'Browse folders…' });
    await act(async () => {
      pending[0].resolve(daemon.builtIn(pending[0].call));
    });
    expect(screen.queryByRole('dialog', { name: 'Project details' })).toBeNull();
    expect(screen.getByRole('dialog', { name: 'Add a project' })).toBeTruthy();
  });

  it('does not open the selected row when Enter starts on the Use button', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    await renderAddFlow(daemon);
    await openProjectsInPicker();

    fireEvent.click(folderButton('tea-shop'));
    const useButton = screen.getByRole('button', { name: 'Use “tea-shop”' });
    useButton.focus();
    fireEvent.keyDown(useButton, { key: 'Enter' });
    await settleBrowser();

    expect(screen.queryByText('web')).toBeNull();
    expect(screen.getByRole('listbox', { name: 'Folders' })).toBeTruthy();
    fireEvent.click(useButton);
    expect(await screen.findByRole('dialog', { name: 'Project details' })).toBeTruthy();
  });

  it('lets Enter in the typed-path input browse the typed path instead of opening the selected row', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    await renderAddFlow(daemon);
    const list = await openProjectsInPicker();

    fireEvent.click(folderButton('tea-shop'));
    const typed = screen.getByLabelText('Type or paste a folder path');
    fireEvent.change(typed, { target: { value: '~' } });
    fireEvent.keyDown(typed, { key: 'Enter' });

    expect(await within(list).findByText('Documents')).toBeTruthy();
    expect(screen.queryByText('web')).toBeNull();
    expect((typed as HTMLInputElement).value).toBe('~');
  });

  it('leaves ArrowRight to the text caret while editing the typed path', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    await renderAddFlow(daemon);
    await openProjectsInPicker();

    fireEvent.click(folderButton('tea-shop'));
    const typed = screen.getByLabelText('Type or paste a folder path');
    typed.focus();
    fireEvent.change(typed, { target: { value: '~/projects-draft' } });
    fireEvent.keyDown(typed, { key: 'ArrowRight' });
    await settleBrowser();

    expect((typed as HTMLInputElement).value).toBe('~/projects-draft');
    expect(screen.queryByText('web')).toBeNull();
    expect(folderButton('tea-shop')).toBeTruthy();
  });

  it('canonicalizes a symlinked picked folder and detects the already-added target', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    daemon.data.projects[0] = { ...daemon.data.projects[0], id: 'proj_tea', name: 'Tea Shop', slug: 'tea-shop', repo_path: '/home/demo/projects/tea-shop' };
    daemon.data.fsDirs['/home/demo'].entries.push({ name: 'links', path: '/home/demo/links', is_git_repo: false, git_branch: null, is_symlink: false, hidden: false });
    daemon.data.fsDirs['/home/demo/links'] = {
      entries: [{ name: 'shop', path: '/home/demo/links/shop', is_git_repo: true, git_branch: 'main', is_symlink: true, hidden: false }],
    };
    daemon.data.fsLinks['/home/demo/links/shop'] = '/home/demo/projects/tea-shop';
    await renderAddFlow(daemon);

    fireEvent.click(await screen.findByRole('button', { name: 'Browse folders…' }));
    const list = await screen.findByRole('listbox', { name: 'Folders' });
    fireEvent.doubleClick(await within(list).findByText('links'));
    fireEvent.click(await within(list).findByText('shop'));
    fireEvent.click(screen.getByRole('button', { name: 'Use “shop”' }));

    const dialog = await screen.findByRole('dialog', { name: 'Project details' });
    expect(await within(dialog).findByText('~/projects/tea-shop')).toBeTruthy();
    expect(within(dialog).getByText(/Already added as/)).toBeTruthy();
    expect(within(dialog).getByText('Tea Shop')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/fs/browse').some((call) => (call.body as { path?: string }).path === '/home/demo/links/shop')).toBe(true);
    expect(daemon.callsTo('POST', '/api/projects')).toHaveLength(0);
  });

  it('shows folder browser errors with a macOS permission hint and folder-not-found copy', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    await renderAddFlow(daemon);
    fireEvent.click(await screen.findByRole('button', { name: 'Browse folders…' }));

    const typed = await screen.findByLabelText('Type or paste a folder path');
    fireEvent.change(typed, { target: { value: '~/Documents' } });
    fireEvent.keyDown(typed, { key: 'Enter' });
    expect(await screen.findByText(/permission denied/)).toBeTruthy();
    expect(screen.getByText(/macOS.*Files and Folders access/)).toBeTruthy();

    fireEvent.change(typed, { target: { value: '/missing-nowhere' } });
    fireEvent.keyDown(typed, { key: 'Enter' });
    expect(await screen.findByText("That folder doesn't exist on this computer.")).toBeTruthy();
  });

  it('uses the leaf folder name from a pasted Windows path', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    daemon.on('POST /api/fs/browse', () => json({
      path: 'C:\\Users\\Demo\\win-shop',
      display_path: 'C:\\Users\\Demo\\win-shop',
      parent: 'C:\\Users\\Demo',
      home: 'C:\\Users\\Demo',
      roots: ['C:\\'],
      host_label: 'windows-daemon',
      is_git_repo: true,
      git_branch: 'main',
      entries: [],
      truncated: false,
    }));
    await renderAddFlow(daemon);

    const dialog = await pastePath('C:\\Users\\Demo\\win-shop');
    expect((dialog.getByLabelText(/Project name/) as HTMLInputElement).value).toBe('win-shop');
  });

  it('prefills details, makes the slug unique, carries the branch, and creates the project', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    daemon.data.projects[0] = { ...daemon.data.projects[0], slug: 'tea-shop', repo_path: '/workspace/opensui-mobile' };
    await renderAddFlow(daemon);

    const dialog = await pastePath('/home/demo/projects/tea-shop');
    expect((dialog.getByLabelText(/Project name/) as HTMLInputElement).value).toBe('tea-shop');
    fireEvent.click(dialog.getByRole('button', { name: /More settings/ }));
    expect((dialog.getByLabelText('Slug') as HTMLInputElement).value).toBe('tea-shop-2');
    expect((dialog.getByLabelText('Default branch') as HTMLInputElement).value).toBe('main');
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/projects')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/projects')[0].body).toMatchObject({
      name: 'tea-shop',
      slug: 'tea-shop-2',
      repo_path: '/home/demo/projects/tea-shop',
      default_branch: 'main',
    });
    expect(await screen.findByText('tea-shop is ready')).toBeTruthy();
  });

  it('keeps discovery non-hidden, validates manual slugs, and keeps Done focused without a toast or empty roster section', async () => {
    const daemon = installFakeDaemon();
    daemon.data.agents = [];
    daemon.data.projects = [];
    daemon.data.threads = [];
    await renderAddFlow(daemon);

    expect(await screen.findByText('tea-shop')).toBeTruthy();
    expect(screen.queryByText('.hidden-lab')).toBeNull();

    const dialog = await pastePath('/home/demo/projects/tea-shop');
    fireEvent.click(dialog.getByRole('button', { name: /More settings/ }));
    fireEvent.change(dialog.getByLabelText('Slug'), { target: { value: 'Bad Slug' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));
    expect(await dialog.findByText('Use lowercase letters, numbers, and single hyphens.')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/projects')).toHaveLength(0);

    fireEvent.change(dialog.getByLabelText('Slug'), { target: { value: 'tea-shop' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));
    expect(await screen.findByText('tea-shop is ready')).toBeTruthy();
    expect(screen.queryByText('Work here with an existing droplet')).toBeNull();
    expect(screen.queryByText('No active droplets yet.')).toBeNull();
    expect(screen.queryByText('Project “tea-shop” is ready.')).toBeNull();
  });

  it('opens More settings and prefills the next free slug after a slug_taken conflict', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    const base = daemon.data.projects[0];
    daemon.data.projects.push(
      { ...base, id: 'proj_archived_shop', name: 'Archived Shop', slug: 'tea-shop', archived_at: '2026-11-01T00:00:00.000Z' },
      { ...base, id: 'proj_archived_shop_2', name: 'Archived Shop 2', slug: 'tea-shop-2', archived_at: '2026-11-02T00:00:00.000Z' },
    );
    await renderAddFlow(daemon);

    const dialog = await pastePath('/workspace/erp-modernization');
    fireEvent.click(dialog.getByRole('button', { name: /More settings/ }));
    fireEvent.change(dialog.getByLabelText('Slug'), { target: { value: 'tea-shop' } });
    fireEvent.click(dialog.getByRole('button', { name: /More settings/ }));
    expect(dialog.getByRole('button', { name: /More settings/ }).getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));

    expect(await dialog.findByText('Project slug “tea-shop” is already used.')).toBeTruthy();
    expect(dialog.getByRole('button', { name: /More settings/ }).getAttribute('aria-expanded')).toBe('true');
    expect((dialog.getByLabelText('Slug') as HTMLInputElement).value).toBe('tea-shop-3');
    expect(dialog.getByLabelText('Slug').getAttribute('aria-invalid')).toBe('true');

    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));
    expect(await screen.findByText(/is ready/)).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/projects')).toHaveLength(2);
    expect(daemon.callsTo('POST', '/api/projects')[1].body).toMatchObject({ slug: 'tea-shop-3' });
  });

  it('warns and requires an extra confirmation before adding the whole home folder', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    await renderAddFlow(daemon);

    const dialog = await pastePath('~');
    expect(dialog.getByText(/whole home folder/)).toBeTruthy();
    fireEvent.click(dialog.getByRole('button', { name: 'I understand — continue' }));
    expect(daemon.callsTo('POST', '/api/projects')).toHaveLength(0);
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/projects')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/projects')[0].body).toMatchObject({ repo_path: '/home/demo' });
  });

  it('shows duplicates before submit and handles a project_path_taken conflict', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    daemon.data.projects[0] = { ...daemon.data.projects[0], repo_path: '/home/demo/projects/tea-shop' };
    await renderAddFlow(daemon);

    let dialog = await pastePath('/home/demo/projects/tea-shop/');
    expect(await dialog.findByText(/Already added as/)).toBeTruthy();
    fireEvent.click(dialog.getByRole('button', { name: 'Open project' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

    await act(async () => installFakeDaemon().data);
  });

  it('handles a 409 project_path_taken response without losing the chosen folder', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    daemon.on('POST /api/projects', () => json({ error: 'project_path_taken', message: 'Project “Shop” already uses this folder.', project_id: 'proj_parity' }, 409));
    await renderAddFlow(daemon);

    const dialog = await pastePath('/workspace/erp-modernization');
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));
    expect(await dialog.findByText(/Already added as/)).toBeTruthy();
    expect(dialog.getByText('Mobile Parity')).toBeTruthy();
    expect(dialog.getByRole('button', { name: 'Open project' })).toBeTruthy();
    expect(dialog.getByText('/workspace/erp-modernization')).toBeTruthy();
    await waitFor(() => expect(daemon.callsTo('GET', '/api/projects').length).toBeGreaterThan(1));
  });

  it('creates a project thread for an existing droplet from the done step', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    const harness = await renderAddFlow(daemon);

    const dialog = await pastePath('/workspace/erp-modernization');
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));
    expect(await screen.findByText(/is ready/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText('Choose an existing droplet'), { target: { value: 'agent_kori' } });
    fireEvent.click(screen.getByRole('button', { name: 'Start project thread' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads')).toHaveLength(1));
    const createdProjectId = daemon.data.projects.at(-1)?.id;
    expect(daemon.callsTo('POST', '/api/threads')[0].body).toMatchObject({
      agent_id: 'agent_kori',
      project_id: createdProjectId,
      repo_path: '/workspace/erp-modernization',
    });
    await waitFor(() => expect(harness.value().state.activeView).toBe('home'));
  });

  it('opens Studio prefilled and binding summon creates a project Main Chat and atomically joins the roster', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    const harness = await renderAddFlow(daemon, { studio: true });

    const dialog = await pastePath('/workspace/erp-modernization');
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));
    expect(await screen.findByText(/is ready/)).toBeTruthy();
    // Simulate a teammate who joined the new project between creation and summoning; the roster write must not drop them.
    const createdProjectId = daemon.data.projects.at(-1)?.id ?? '';
    daemon.data.projectAgents[createdProjectId] = [{ project_id: createdProjectId, agent_id: 'agent_existing', role_in_project: 'Reviewer', is_primary: true }];
    fireEvent.click(screen.getByRole('button', { name: 'Summon a droplet here' }));

    const studio = await screen.findByRole('dialog', { name: /3D Droplet Studio/ });
    expect((within(studio).getByLabelText(/Workspace path/) as HTMLInputElement).value).toBe('/workspace/erp-modernization');
    expect(within(studio).getByText(/will join/)).toBeTruthy();
    fireEvent.change(within(studio).getByLabelText('Name'), { target: { value: 'Nami' } });
    fireEvent.change(within(studio).getByLabelText('Role title'), { target: { value: 'Mobile QA' } });
    fireEvent.click(within(studio).getByRole('tab', { name: /^Policy & instructions/ }));
    fireEvent.change(within(studio).getByLabelText('Standing instructions'), { target: { value: 'Keep the project healthy.' } });
    await act(async () => {
      fireEvent.click(within(studio).getByRole('button', { name: 'Summon droplet' }));
    });

    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/threads')[0].body).toMatchObject({ project_id: createdProjectId, repo_path: '/workspace/erp-modernization' });
    const createdAgentId = daemon.data.agents.at(-1)?.id ?? '';
    await waitFor(() => expect(daemon.callsTo('PUT', `/api/projects/${createdProjectId}/agents/${createdAgentId}`)).toHaveLength(1));
    expect(daemon.callsTo('PUT', `/api/projects/${createdProjectId}/agents`)).toHaveLength(0);
    expect(daemon.callsTo('PUT', `/api/projects/${createdProjectId}/agents/${createdAgentId}`)[0].body).toEqual({
      role_in_project: 'Mobile QA',
      make_primary_if_none: true,
    });
    const roster = daemon.data.projectAgents[createdProjectId];
    expect(roster.map((item) => item.agent_id)).toEqual(expect.arrayContaining(['agent_existing', createdAgentId]));
    expect(roster.find((item) => item.agent_id === 'agent_existing')?.is_primary).toBe(true);
    expect(roster.find((item) => item.agent_id === createdAgentId)).toMatchObject({ role_in_project: 'Mobile QA', is_primary: false });
    expect(harness.value().state.studioOpen).toBe(false);
  });

  it('reports only the failure when the summoned droplet cannot join the project team', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    const harness = await renderAddFlow(daemon, { studio: true });

    const dialog = await pastePath('/workspace/erp-modernization');
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));
    expect(await screen.findByText(/is ready/)).toBeTruthy();
    const createdProjectId = daemon.data.projects.at(-1)?.id ?? '';
    fireEvent.click(screen.getByRole('button', { name: 'Summon a droplet here' }));

    const studio = await screen.findByRole('dialog', { name: /3D Droplet Studio/ });
    fireEvent.change(within(studio).getByLabelText('Name'), { target: { value: 'Nami' } });
    fireEvent.change(within(studio).getByLabelText('Role title'), { target: { value: 'Mobile QA' } });
    fireEvent.click(within(studio).getByRole('tab', { name: /^Policy & instructions/ }));
    fireEvent.change(within(studio).getByLabelText('Standing instructions'), { target: { value: 'Keep the project healthy.' } });
    // The daemon refuses the team join for the new droplet (for example, the project was just deleted).
    daemon.on('POST /api/agents', async (call) => {
      const response = await daemon.builtIn(call);
      const createdAgentId = daemon.data.agents.at(-1)?.id ?? '';
      daemon.on(`PUT /api/projects/${createdProjectId}/agents/${createdAgentId}`, () => json({ error: 'not_found', message: 'Project not found' }, 404));
      return response;
    });
    await act(async () => {
      fireEvent.click(within(studio).getByRole('button', { name: 'Summon droplet' }));
    });

    await waitFor(() => expect(harness.value().state.notices.some((notice) => /joining the project team failed/.test(notice.message))).toBe(true));
    expect(harness.value().state.notices.some((notice) => /splashed into the workspace/.test(notice.message))).toBe(false);
  });

  it('falls back to validate-dir with clear copy when the daemon does not support browsing', async () => {
    const daemon = installFakeDaemon();
    seedWorkspace(daemon);
    daemon.on('POST /api/fs/discover-projects', () => json({}, 404));
    daemon.on('POST /api/fs/browse', () => json({}, 404));
    await renderAddFlow(daemon);

    expect(await screen.findByText('Folder browsing needs a newer daemon.')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Browse folders…' })).toBeNull();
    const input = screen.getByLabelText('Search found projects or paste a path');
    fireEvent.change(input, { target: { value: '/home/dev/code/service-api' } });
    await screen.findByText(/press Enter to use it/);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/fs/validate-dir')).toHaveLength(1));
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(await screen.findByRole('dialog', { name: 'Project details' })).toBeTruthy();
  });

  it('uses the canned offline tree in demo mode without filesystem network calls', async () => {
    const daemon = installFakeDaemon();
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<AddProjectDialog />);
    await harness.ready('demo');
    await act(async () => harness.value().openAddProject());

    expect(await screen.findByText('tea-shop')).toBeTruthy();
    const before = daemon.callsTo('POST', '/api/fs/discover-projects').length;
    fireEvent.click(screen.getByRole('button', { name: 'Browse folders…' }));
    expect(await screen.findByRole('listbox', { name: 'Folders' })).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/fs/discover-projects')).toHaveLength(before);
  });
});
