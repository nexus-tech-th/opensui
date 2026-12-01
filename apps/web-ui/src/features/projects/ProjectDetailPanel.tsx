import { useEffect, useMemo, useState } from 'react';
import { ExternalLink, GitBranch, Save, Undo2, Users } from 'lucide-react';
import { CssDroplet } from '../../components/sui-droplet-3d/CssDroplet';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Agent, ProjectAgentAssignmentInput, ProjectStartConfirmationMode, ProjectSummary, UpdateProjectRequest } from '../../types/protocol';
import type { ProjectDetailState } from './useProjectsData';
import { confirmationModeLabel, countLabel, joinListInput, parseListInput, projectAliases, projectTags } from './project-line';

function rosterRows(detail: ProjectDetailState): ProjectAgentAssignmentInput[] {
  return detail.agents.map((assignment) => ({
    agent_id: assignment.agent_id,
    role_in_project: assignment.role_in_project,
    is_primary: assignment.is_primary,
  }));
}

function TeamRosterEditor({
  project,
  detail,
  agents,
  busy,
  onSave,
}: {
  project: ProjectSummary;
  detail: ProjectDetailState;
  agents: Agent[];
  busy: boolean;
  onSave: (projectId: string, assignments: ProjectAgentAssignmentInput[]) => Promise<boolean>;
}) {
  const [draft, setDraft] = useState<ProjectAgentAssignmentInput[]>([]);
  useEffect(() => {
    setDraft(rosterRows(detail));
  }, [project.id, detail.agents]);

  const visibleAgents = agents.filter((agent) => !agent.hidden_at || draft.some((assignment) => assignment.agent_id === agent.id));
  const assigned = (agentId: string) => draft.find((assignment) => assignment.agent_id === agentId);
  const updateAgent = (agentId: string, patch: Partial<ProjectAgentAssignmentInput>) => {
    setDraft((current) => current.map((assignment) => assignment.agent_id === agentId ? { ...assignment, ...patch } : assignment));
  };
  const toggleAgent = (agent: Agent, checked: boolean) => {
    setDraft((current) => {
      if (!checked) {
        const next = current.filter((assignment) => assignment.agent_id !== agent.id);
        if (next.length > 0 && !next.some((assignment) => assignment.is_primary)) next[0] = { ...next[0], is_primary: true };
        return next;
      }
      if (current.some((assignment) => assignment.agent_id === agent.id)) return current;
      return [...current, { agent_id: agent.id, role_in_project: agent.role_title || 'Teammate', is_primary: current.length === 0 }];
    });
  };
  const setPrimary = (agentId: string) => {
    setDraft((current) => current.map((assignment) => ({ ...assignment, is_primary: assignment.agent_id === agentId })));
  };
  const rosterDirty = useMemo(() => {
    const normalize = (rows: ProjectAgentAssignmentInput[]) => rows
      .map((assignment) => ({ agent_id: assignment.agent_id, role_in_project: assignment.role_in_project.trim() || 'Teammate', is_primary: Boolean(assignment.is_primary) }))
      .sort((a, b) => a.agent_id.localeCompare(b.agent_id));
    return JSON.stringify(normalize(draft)) !== JSON.stringify(normalize(rosterRows(detail)));
  }, [draft, detail]);
  const reset = () => setDraft(rosterRows(detail));
  const save = async () => {
    const rows = draft.map((assignment, index) => ({
      ...assignment,
      role_in_project: assignment.role_in_project.trim() || 'Teammate',
      is_primary: assignment.is_primary || (!draft.some((item) => item.is_primary) && index === 0),
    }));
    await onSave(project.id, rows);
  };
  const rosterStatus = busy ? 'Saving roster…' : rosterDirty ? 'Unsaved roster changes' : 'Roster is up to date';

  return (
    <section className="inset p-3.5" aria-labelledby={`team-roster-${project.id}`}>
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0">
          <h3 id={`team-roster-${project.id}`} className="section-title flex items-center gap-2"><Users className="size-4 text-ink-3" /> Team roster</h3>
          <p className="hint mt-1">Choose teammates, name their project role, and keep one primary lead when teammates are assigned.</p>
        </div>
        <span className="rounded-full bg-surface px-2.5 py-1 text-[11px] font-medium text-ink-3">{countLabel(draft.length, 'teammate')}</span>
      </div>

      <div className="mt-3 grid gap-2">
        {visibleAgents.map((agent) => {
          const row = assigned(agent.id);
          const checked = Boolean(row);
          return (
            <div key={agent.id} className={cx('card min-w-0 p-3 transition-colors', checked && 'border-accent-line bg-accent-soft/20')}>
              <label className="flex min-h-11 min-w-0 cursor-pointer items-center gap-3">
                <input type="checkbox" checked={checked} onChange={(event) => toggleAgent(agent, event.target.checked)} aria-label={`Assign ${agent.name} to project`} className="size-4.5 shrink-0 accent-[var(--accent)]" />
                <span className="relative block size-9 shrink-0"><CssDroplet config={agent.droplet_config} status={agent.status} /></span>
                <span className="min-w-0">
                  <span className="block truncate text-[13px] font-semibold text-ink" title={agent.name}>{agent.name}</span>
                  <span className="block truncate text-[11.5px] text-ink-3" title={agent.role_title}>{agent.role_title}{agent.hidden_at ? ' · hidden' : ''}</span>
                </span>
              </label>
              <div className="mt-2 flex min-w-0 flex-wrap items-end gap-2 pl-12 max-sm:pl-0">
                <label className="min-w-36 flex-1">
                  <span className="mb-1 block text-[11px] font-medium text-ink-3">Project role</span>
                  <input
                    value={row?.role_in_project ?? ''}
                    disabled={!checked}
                    onChange={(event) => updateAgent(agent.id, { role_in_project: event.target.value })}
                    aria-label={`Project role for ${agent.name}`}
                    placeholder={checked ? 'Lead, backend, QA…' : 'Assign to choose a role'}
                    className="field h-11"
                  />
                </label>
                <label className={cx(
                  'flex min-h-11 shrink-0 items-center gap-2 rounded-lg border px-3 text-[12px] font-medium',
                  checked ? 'border-line bg-surface text-ink-2' : 'border-line/60 bg-sunken text-ink-3 opacity-70',
                )}>
                  <input type="radio" name={`primary-lead-${project.id}`} disabled={!checked} checked={Boolean(row?.is_primary)} onChange={() => setPrimary(agent.id)} aria-label={`Make ${agent.name} primary lead`} className="size-4 accent-[var(--accent)]" />
                  Primary lead
                </label>
              </div>
            </div>
          );
        })}
        {visibleAgents.length === 0 && <p className="hint">Summon a droplet first, then assign it here.</p>}
      </div>

      <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
        <p className="hint" aria-live="polite">{rosterStatus}</p>
        <div className="flex flex-wrap gap-2">
          {rosterDirty && <button type="button" disabled={busy} onClick={reset} className="ghost-button min-h-11 px-3"><Undo2 className="size-4" /> Reset</button>}
          <button type="button" disabled={busy || !rosterDirty} onClick={() => void save()} className={cx(rosterDirty ? 'cute-button' : 'outline-button', 'min-h-11')}><Save className="size-4" /> {busy ? 'Saving…' : 'Save agent roster'}</button>
        </div>
      </div>
    </section>
  );
}

function RoutingSettingsForm({
  project,
  busy,
  onUpdate,
}: {
  project: ProjectSummary;
  busy: boolean;
  onUpdate: (projectId: string, patch: UpdateProjectRequest) => Promise<unknown>;
}) {
  const [description, setDescription] = useState(project.description ?? '');
  const [aliases, setAliases] = useState(joinListInput(projectAliases(project)));
  const [tags, setTags] = useState(joinListInput(projectTags(project)));
  const [mode, setMode] = useState<ProjectStartConfirmationMode>(project.start_confirmation_mode ?? 'always_confirm');
  useEffect(() => {
    setDescription(project.description ?? '');
    setAliases(joinListInput(projectAliases(project)));
    setTags(joinListInput(projectTags(project)));
    setMode(project.start_confirmation_mode ?? 'always_confirm');
  }, [project]);
  const routingDirty = useMemo(() => (
    description.trim() !== (project.description ?? '').trim()
    || JSON.stringify(parseListInput(aliases)) !== JSON.stringify(projectAliases(project))
    || JSON.stringify(parseListInput(tags)) !== JSON.stringify(projectTags(project))
    || mode !== (project.start_confirmation_mode ?? 'always_confirm')
  ), [aliases, description, mode, project, tags]);
  const reset = () => {
    setDescription(project.description ?? '');
    setAliases(joinListInput(projectAliases(project)));
    setTags(joinListInput(projectTags(project)));
    setMode(project.start_confirmation_mode ?? 'always_confirm');
  };
  const modeHelp = mode === 'auto_start'
    ? 'Auto-start is convenient, but LINE requests can begin work without a human approval.'
    : mode === 'confirm_when_unsure'
      ? 'OpenSUI starts clear requests and asks when routing is ambiguous.'
      : 'Every LINE start request waits for a human approval.';

  return (
    <form className="inset grid gap-3 p-3.5" aria-labelledby={`routing-settings-${project.id}`} onSubmit={(event) => {
      event.preventDefault();
      if (!routingDirty || busy) return;
      void onUpdate(project.id, {
        description: description.trim(),
        aliases: parseListInput(aliases),
        tags: parseListInput(tags),
        start_confirmation_mode: mode,
      });
    }}>
      <div>
        <h3 id={`routing-settings-${project.id}`} className="section-title flex items-center gap-2"><GitBranch className="size-4 text-ink-3" /> Routing and confirmations</h3>
        <p className="hint mt-1">How LINE messages recognize this project and how much confirmation work may start with.</p>
      </div>
      <label className="field-label">Description
        <textarea value={description} onChange={(event) => setDescription(event.target.value)} rows={2} className="field min-h-16" />
      </label>
      <div className="grid gap-3 sm:grid-cols-2">
        <div className="grid content-start gap-1.5">
          <label className="field-label">Aliases
            <input value={aliases} onChange={(event) => setAliases(event.target.value)} placeholder="@erp, checkout" className="field h-11" aria-describedby={`aliases-help-${project.id}`} />
          </label>
          <span id={`aliases-help-${project.id}`} className="hint">Separate aliases with commas or new lines.</span>
        </div>
        <div className="grid content-start gap-1.5">
          <label className="field-label">Tags
            <input value={tags} onChange={(event) => setTags(event.target.value)} placeholder="erp, finance" className="field h-11" aria-describedby={`tags-help-${project.id}`} />
          </label>
          <span id={`tags-help-${project.id}`} className="hint">Tags group related projects without affecting routing.</span>
        </div>
      </div>
      <div className="grid content-start gap-1.5">
        <label className="field-label">LINE start confirmation
          <select value={mode} onChange={(event) => setMode(event.target.value as ProjectStartConfirmationMode)} className="field h-11" aria-describedby={`mode-help-${project.id}`}>
            <option value="always_confirm">Always confirm — safest default</option>
            <option value="confirm_when_unsure">Ask when unsure</option>
            <option value="auto_start">Auto-start</option>
          </select>
        </label>
        <span id={`mode-help-${project.id}`} className={cx('hint', mode === 'auto_start' && 'text-warn')}>{confirmationModeLabel(mode)}: {modeHelp}</span>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
        <p className="hint" aria-live="polite">{busy ? 'Saving routing…' : routingDirty ? 'Unsaved routing changes' : 'Routing is up to date'}</p>
        <div className="flex flex-wrap justify-end gap-2">
          {routingDirty && <button type="button" disabled={busy} onClick={reset} className="ghost-button min-h-11 px-3"><Undo2 className="size-4" /> Reset</button>}
          <button type="submit" disabled={busy || !routingDirty} className={cx(routingDirty ? 'cute-button' : 'outline-button', 'min-h-11')}><Save className="size-4" /> {busy ? 'Saving…' : 'Save LINE routing'}</button>
        </div>
      </div>
    </form>
  );
}

export function ProjectDetailPanel({
  project,
  detail,
  agents,
  busy,
  onSaveAgents,
  onUpdate,
}: {
  project: ProjectSummary;
  detail: ProjectDetailState;
  agents: Agent[];
  busy: Record<string, boolean>;
  onSaveAgents: (projectId: string, assignments: ProjectAgentAssignmentInput[]) => Promise<boolean>;
  onUpdate: (projectId: string, patch: UpdateProjectRequest) => Promise<unknown>;
}) {
  const { setActiveView } = useWorkspace();
  const jumpToLineSettings = () => {
    const lineHash = '#/settings/channels/line-oa-channels';
    if (window.location.hash !== lineHash) {
      window.location.hash = lineHash;
    }
    setActiveView('settings');
    window.setTimeout(() => {
      const target = document.getElementById('line-oa-channels');
      if (target && typeof target.scrollIntoView === 'function') target.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }, 80);
  };
  return (
    <div className="grid min-w-0 gap-3">
      {detail.error && <p role="alert" className="panel-error px-3 py-2 text-[13px] text-ink">Project details could not be fully loaded. {detail.error}</p>}
      <TeamRosterEditor project={project} detail={detail} agents={agents} busy={Boolean(busy[`project:${project.id}:agents`])} onSave={onSaveAgents} />
      <RoutingSettingsForm project={project} busy={Boolean(busy[`project:${project.id}:update`])} onUpdate={onUpdate} />
      <section className="inset p-3.5" aria-labelledby={`bound-line-groups-${project.id}`}>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 id={`bound-line-groups-${project.id}`} className="section-title">Bound LINE groups</h3>
            <p className="hint mt-1">Groups whose messages land here by default.</p>
          </div>
          <button type="button" onClick={jumpToLineSettings} className="ghost-button min-h-11 px-2 text-accent">
            Open LINE OA settings <ExternalLink className="size-3.5" />
          </button>
        </div>
        <div className="mt-3 grid gap-2">
          {detail.bound_groups.map((group) => {
            const readerCount = group.allowed_agent_ids.length;
            return (
              <div key={group.id} className="card min-w-0 p-3">
                <div className="flex min-w-0 flex-wrap items-center gap-2">
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-[13px] font-medium text-ink" title={group.title}>{group.title}</span>
                    <span className="block truncate font-mono text-[11px] text-ink-3" title={group.external_group_id}>{group.external_group_id}</span>
                  </span>
                  <span className="chip shrink-0" data-tone={group.multi_project ? 'iris' : 'good'}>{group.multi_project ? 'Multi-project' : 'Default'}</span>
                </div>
                <p className="mt-2 text-[11.5px] text-ink-3">
                  {group.multi_project ? 'Can route to multiple projects' : 'Routes here unless a teammate is mentioned'} · {readerCount === 1 ? '1 agent can read history' : `${readerCount} agents can read history`}
                </p>
              </div>
            );
          })}
          {detail.bound_groups.length === 0 && <p className="hint">No LINE group defaults to this project yet. Bind one in LINE OA channels settings.</p>}
        </div>
      </section>
    </div>
  );
}
