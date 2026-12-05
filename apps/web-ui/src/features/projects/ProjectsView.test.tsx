import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import {
  createDemoExternalChatGroups,
  createDemoPendingChannelActions,
  createDemoProjectAssignments,
  createDemoProjects,
} from '../../lib/demo-data';
import { agent, installFakeDaemon, json, renderWithWorkspace, thread, type FakeDaemon } from '../../test/fake-daemon';
import { AddProjectDialog } from './AddProjectDialog';
import { ProjectsView } from './ProjectsView';

function seedProjects(daemon: FakeDaemon) {
  daemon.data.agents = [
    agent({ id: 'agent_kori', name: 'Kori', role_title: 'Backend Lead' }),
    agent({ id: 'agent_mizu', name: 'Mizu', role_title: 'QA Engineer' }),
    agent({ id: 'agent_sora', name: 'Sora', role_title: 'Reviewer' }),
    agent({ id: 'agent_aqua', name: 'Aqua', role_title: 'Researcher' }),
  ];
  daemon.data.projects = structuredClone(createDemoProjects());
  daemon.data.projectAgents = structuredClone(createDemoProjectAssignments());
  daemon.data.externalGroups = structuredClone(createDemoExternalChatGroups());
  daemon.data.threads = [
    thread({ id: 'thread_parity', agent_id: 'agent_kori', project_id: 'proj_parity', title: 'Parity follow-up' }),
    thread({ id: 'thread_ops', agent_id: 'agent_sora', project_id: 'proj_ops', title: 'LINE ops triage' }),
  ];
  daemon.data.pendingChannelActions = [];
}

async function renderProjects(daemon: FakeDaemon) {
  const harness = renderWithWorkspace(<><ProjectsView /><AddProjectDialog /></>);
  await harness.ready('live');
  await screen.findByRole('heading', { name: 'Team projects' });
  await screen.findByRole('button', { name: 'Select project Mobile Parity' });
  return harness;
}

async function choosePathInAddProject(path: string) {
  fireEvent.click(screen.getByRole('button', { name: /^Add project$/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Add a project' });
  const input = within(dialog).getByLabelText('Search found projects or paste a path');
  fireEvent.change(input, { target: { value: path } });
  await within(dialog).findByText(/press Enter to use it/);
  fireEvent.keyDown(input, { key: 'Enter' });
  return within(await screen.findByRole('dialog', { name: 'Project details' }));
}

async function openProjectDetail(name = 'Mobile Parity') {
  fireEvent.click(screen.getByRole('button', { name: `Select project ${name}` }));
  return screen.findByRole('dialog', { name });
}

describe('Team Projects workspace', () => {
  it('renders water-glass project cards with team, routing, confirmation, and activity badges', async () => {
    const daemon = installFakeDaemon();
    seedProjects(daemon);
    await renderProjects(daemon);

    const parity = screen.getByRole('button', { name: 'Select project Mobile Parity' });
    expect(within(parity).getByText('mobile-parity')).toBeTruthy();
    expect(within(parity).getByText('/workspace/opensui-mobile')).toBeTruthy();
    expect(within(parity).getByText('main')).toBeTruthy();
    expect(within(parity).getByText('Ask when unsure')).toBeTruthy();
    expect(within(parity).getByText('@parity')).toBeTruthy();
    expect(within(parity).getByText('checkout')).toBeTruthy();
    expect(within(parity).getByText('#mobile')).toBeTruthy();
    expect(within(parity).getByText(/Kori · Lead/)).toBeTruthy();
    expect(within(parity).getByLabelText('Primary lead')).toBeTruthy();
    expect(within(parity).getByText(/1 LINE group$/)).toBeTruthy();
    expect(within(parity).getByText(/1 active thread$/)).toBeTruthy();

    const ops = screen.getByRole('button', { name: 'Select project LINE Ops Hub' });
    expect(within(ops).getByText('Always confirm')).toBeTruthy();
    expect(within(ops).getByText('@erp')).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/projects').length).toBeGreaterThan(0);
    expect(daemon.callsTo('GET', '/api/projects/proj_parity').length).toBeGreaterThan(0);
  });

  it('creates a validated project with comma-separated aliases, tags, and default confirmation policy', async () => {
    const daemon = installFakeDaemon();
    seedProjects(daemon);
    await renderProjects(daemon);

    const dialog = await choosePathInAddProject('/workspace/erp-modernization');
    fireEvent.change(dialog.getByLabelText(/Project name/), { target: { value: 'ERP Modernization' } });
    fireEvent.change(dialog.getByLabelText(/Description/), { target: { value: 'Modernize checkout ERP flows.' } });
    fireEvent.click(dialog.getByRole('button', { name: /More settings/ }));
    fireEvent.change(dialog.getByLabelText(/Routing aliases/), { target: { value: '@erp, checkout' } });
    fireEvent.change(dialog.getByLabelText(/^Tags/), { target: { value: 'erp, finance' } });
    fireEvent.change(dialog.getByLabelText(/Start confirmation policy/), { target: { value: 'confirm_when_unsure' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/projects')).toHaveLength(1));
    const body = daemon.callsTo('POST', '/api/projects')[0].body as Record<string, unknown>;
    expect(body).toMatchObject({
      name: 'ERP Modernization',
      slug: 'erp-modernization',
      repo_path: '/workspace/erp-modernization',
      aliases: ['@erp', 'checkout'],
      tags: ['erp', 'finance'],
      start_confirmation_mode: 'confirm_when_unsure',
    });
    expect(await screen.findByRole('button', { name: 'Select project ERP Modernization' })).toBeTruthy();
  });

  it('keeps dialog focus contained, closes with Escape, and returns focus to the opener', async () => {
    const daemon = installFakeDaemon();
    seedProjects(daemon);
    await renderProjects(daemon);

    const card = screen.getByRole('button', { name: 'Select project Mobile Parity' });
    card.focus();
    fireEvent.click(card);
    const detail = await screen.findByRole('dialog', { name: 'Mobile Parity' });
    expect(document.activeElement).toBe(within(detail).getByRole('button', { name: 'Close project details' }));
    fireEvent.keyDown(document, { key: 'Escape' });
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Mobile Parity' })).toBeNull());
    expect(document.activeElement).toBe(card);

    const createButton = screen.getByRole('button', { name: /^Add project$/ });
    createButton.focus();
    fireEvent.click(createButton);
    const form = await screen.findByRole('dialog', { name: 'Add a project' });
    expect(document.activeElement).toBe(within(form).getByLabelText('Search found projects or paste a path'));
    fireEvent.keyDown(document, { key: 'Escape' });
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Add a project' })).toBeNull());
    expect(document.activeElement).toBe(createButton);
  });

  it('shows project-name validation and focuses the invalid field', async () => {
    const daemon = installFakeDaemon();
    seedProjects(daemon);
    await renderProjects(daemon);

    const dialog = await choosePathInAddProject('/workspace/erp-modernization');
    fireEvent.change(dialog.getByLabelText(/Project name/), { target: { value: '' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Add project' }));
    expect(await dialog.findByText('Give the project a warm, recognizable name.')).toBeTruthy();
    expect(document.activeElement).toBe(dialog.getByLabelText(/Project name/));
  });

  it('assigns agents to the roster with roles and exactly one primary lead', async () => {
    const daemon = installFakeDaemon();
    seedProjects(daemon);
    await renderProjects(daemon);
    await openProjectDetail();

    await waitFor(() => expect(screen.getByRole<HTMLInputElement>('radio', { name: 'Make Kori primary lead' }).checked).toBe(true));
    const initialSaveRoster = screen.getByRole('button', { name: /Save agent roster/ }) as HTMLButtonElement;
    expect(initialSaveRoster.className).toContain('outline-button');
    expect(initialSaveRoster.disabled).toBe(true);
    fireEvent.click(await screen.findByLabelText('Assign Aqua to project'));
    fireEvent.change(screen.getByLabelText('Project role for Aqua'), { target: { value: 'QA' } });
    const saveRoster = screen.getByRole('button', { name: /Save agent roster/ }) as HTMLButtonElement;
    fireEvent.click(screen.getByLabelText('Make Aqua primary lead'));
    expect(saveRoster.className).toContain('cute-button');
    expect(saveRoster.disabled).toBe(false);
    fireEvent.click(saveRoster);

    await waitFor(() => expect(daemon.callsTo('PUT', '/api/projects/proj_parity/agents')).toHaveLength(1));
    const body = daemon.callsTo('PUT', '/api/projects/proj_parity/agents')[0].body as {
      agents: Array<{ agent_id: string; role_in_project: string; is_primary: boolean }>;
    };
    const aqua = body.agents.find((assignment) => assignment.agent_id === 'agent_aqua');
    expect(aqua).toMatchObject({ role_in_project: 'QA', is_primary: true });
    expect(body.agents.filter((assignment) => assignment.is_primary)).toHaveLength(1);
    expect(body.agents.find((assignment) => assignment.agent_id === 'agent_kori')?.is_primary).toBe(false);
  });

  it('updates routing aliases and the start confirmation mode', async () => {
    const daemon = installFakeDaemon();
    seedProjects(daemon);
    await renderProjects(daemon);
    await openProjectDetail();

    const saveRouting = await screen.findByRole<HTMLButtonElement>('button', { name: /Save LINE routing/ });
    expect(saveRouting.className).toContain('outline-button');
    expect(saveRouting.disabled).toBe(true);
    fireEvent.change(screen.getByLabelText(/^Aliases/), { target: { value: '@parity, android' } });
    fireEvent.change(screen.getByLabelText('LINE start confirmation'), { target: { value: 'auto_start' } });
    expect(saveRouting.className).toContain('cute-button');
    expect(saveRouting.disabled).toBe(false);
    fireEvent.click(saveRouting);

    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/projects/proj_parity')).toHaveLength(1));
    const body = daemon.callsTo('PATCH', '/api/projects/proj_parity')[0].body as Record<string, unknown>;
    expect(body.aliases).toEqual(['@parity', 'android']);
    expect(body.start_confirmation_mode).toBe('auto_start');
    expect(await screen.findAllByText('Auto-start')).not.toHaveLength(0);
  });


  it('demo mode renders fallback projects and saves roster/routing locally without network writes', async () => {
    const daemon = installFakeDaemon();
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<><ProjectsView /><AddProjectDialog /></>);
    await harness.ready('demo');

    const parity = await screen.findByRole('button', { name: 'Select project Mobile Parity' });
    expect(within(parity).getByText('@parity')).toBeTruthy();
    const projectReadsAfterDemoReady = daemon.callsTo('GET', '/api/projects').length;

    await openProjectDetail();
    fireEvent.click(await screen.findByLabelText('Assign Aqua to project'));
    fireEvent.change(screen.getByLabelText('Project role for Aqua'), { target: { value: 'Mobile QA' } });
    fireEvent.click(screen.getByRole('button', { name: /Save agent roster/ }));
    await waitFor(() => expect(within(screen.getByRole('button', { name: 'Select project Mobile Parity' })).getByTitle(/Aqua · Mobile QA/)).toBeTruthy());
    expect(daemon.callsTo('PUT', '/api/projects/proj_parity/agents')).toHaveLength(0);

    fireEvent.change(screen.getByLabelText('LINE start confirmation'), { target: { value: 'auto_start' } });
    fireEvent.click(screen.getByRole('button', { name: /Save LINE routing/ }));
    await waitFor(() => expect(within(screen.getByRole('button', { name: 'Select project Mobile Parity' })).getByText('Auto-start')).toBeTruthy());
    expect(daemon.callsTo('PATCH', '/api/projects/proj_parity')).toHaveLength(0);
    expect(daemon.callsTo('GET', '/api/projects')).toHaveLength(projectReadsAfterDemoReady);
  });

  it('renders uppercase PENDING task_prompt and resolves it with selected_project_id', async () => {
    const daemon = installFakeDaemon();
    seedProjects(daemon);
    daemon.data.pendingChannelActions = structuredClone(createDemoPendingChannelActions())
      .filter((action) => action.kind === 'confirm_project_start');
    expect(daemon.data.pendingChannelActions[0]).toMatchObject({ status: 'PENDING', task_prompt: '@kori start the Login parity follow-up.' });
    await renderProjects(daemon);

    expect(await screen.findByText(/@kori start the Login parity follow-up./)).toBeTruthy();
    const picker = screen.getByLabelText('Project for LINE action line_action_confirm') as HTMLSelectElement;
    expect((picker.closest('[data-line-action-card]') as HTMLElement | null)?.dataset.lineActionCard).toBe('line_action_confirm');
    expect(picker.value).toBe('proj_parity');
    fireEvent.click(screen.getByRole('button', { name: /Approve and start/ }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/channels/actions/line_action_confirm/resolve')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/channels/actions/line_action_confirm/resolve')[0].body).toEqual({
      decision: 'approve',
      selected_project_id: 'proj_parity',
    });
    await waitFor(() => expect(screen.queryByText(/@kori start the Login parity follow-up./)).toBeNull());
  });
  it('keeps honest summary counts and an inline alert when one project detail fails', async () => {
    const daemon = installFakeDaemon();
    seedProjects(daemon);
    daemon.on('GET /api/projects/proj_parity', () => json({ error: 'detail unavailable' }, 500));
    await renderProjects(daemon);

    const parity = screen.getByRole('button', { name: 'Select project Mobile Parity' });
    expect(within(parity).getByText(/1 LINE group$/)).toBeTruthy();
    expect(within(parity).getByText(/3 active threads$/)).toBeTruthy();
    await openProjectDetail();
    expect(await screen.findByText(/Project details could not be fully loaded/)).toBeTruthy();
  });

  it('shows a warm empty state whose action opens the add-project flow', async () => {
    const daemon = installFakeDaemon();
    const harness = renderWithWorkspace(<><ProjectsView /><AddProjectDialog /></>);
    await harness.ready('live');

    expect(await screen.findByText('No team projects yet')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Add your first project' }));
    expect(await screen.findByRole('dialog', { name: 'Add a project' })).toBeTruthy();
  });

  it('surfaces project loading errors with a working retry action', async () => {
    const daemon = installFakeDaemon();
    daemon.on('GET /api/projects', () => json({ error: 'database unavailable' }, 500));
    const harness = renderWithWorkspace(<><ProjectsView /><AddProjectDialog /></>);
    await harness.ready('live');

    expect(await screen.findByRole('alert')).toBeTruthy();
    expect(screen.getByText(/Projects could not be loaded/)).toBeTruthy();
    const before = daemon.callsTo('GET', '/api/projects').length;
    fireEvent.click(screen.getByRole('button', { name: /Retry/ }));
    await waitFor(() => expect(daemon.callsTo('GET', '/api/projects').length).toBeGreaterThan(before));
  });

  it('uses clean upgrade copy without internal workstream codes when projects are unsupported', async () => {
    const daemon = installFakeDaemon();
    daemon.on('GET /api/projects', () => json({ error: 'not_found' }, 404));
    const harness = renderWithWorkspace(<><ProjectsView /><AddProjectDialog /></>);
    await harness.ready('live');
    expect(await screen.findByText('This daemon does not expose the team projects API yet. Upgrade the daemon to manage team projects here.')).toBeTruthy();
    expect(document.body.textContent).not.toContain('LP-W4');
  });


});
