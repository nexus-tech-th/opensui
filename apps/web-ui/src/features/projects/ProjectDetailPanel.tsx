import { useEffect, useMemo, useState } from 'react';
import { ExternalLink, GitBranch, Save, Users } from 'lucide-react';
import { CssDroplet } from '../../components/sui-droplet-3d/CssDroplet';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Agent, ProjectAgentAssignmentInput, ProjectStartConfirmationMode, ProjectSummary, UpdateProjectRequest } from '../../types/protocol';
import type { ProjectDetailState } from './useProjectsData';
import { confirmationModeLabel, joinListInput, parseListInput, projectAliases, projectTags } from './project-line';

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
    setDraft(detail.agents.map((assignment) => ({
      agent_id: assignment.agent_id,
      role_in_project: assignment.role_in_project,
      is_primary: assignment.is_primary,
    })));
  }, [project.id, detail.agents]);

  const visibleAgents = agents.filter((agent) => !agent.hidden_at);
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
    return JSON.stringify(normalize(draft)) !== JSON.stringify(normalize(detail.agents.map((assignment) => ({
      agent_id: assignment.agent_id,
      role_in_project: assignment.role_in_project,
      is_primary: assignment.is_primary,
    }))));
  }, [draft, detail.agents]);
  const save = async () => {
    const rows = draft.map((assignment, index) => ({
      ...assignment,
      role_in_project: assignment.role_in_project.trim() || 'Teammate',
      is_primary: assignment.is_primary || (!draft.some((item) => item.is_primary) && index === 0),
    }));
    await onSave(project.id, rows);
  };

  return (
    <section className="inset p-3" aria-labelledby={`team-roster-${project.id}`}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 id={`team-roster-${project.id}`} className="section-title flex items-center gap-2"><Users className="size-4 text-ink-3" /> Team roster</h3>
        <button type="button" disabled={busy || !rosterDirty} onClick={() => void save()} className={cx(rosterDirty ? 'cute-button' : 'outline-button', 'min-h-11')}><Save className="size-4" /> {busy ? 'Saving…' : 'Save agent roster'}</button>
      </div>
      <div className="mt-3 grid gap-2">
        {visibleAgents.map((agent) => {
          const row = assigned(agent.id);
          const checked = Boolean(row);
          return (
            <div key={agent.id} className={cx('card grid gap-2 p-2.5 sm:grid-cols-[minmax(0,1fr)_150px_auto] sm:items-center', checked && 'border-accent-line bg-accent-soft/25')}>
              <label className="flex min-w-0 items-center gap-2.5">
                <input type="checkbox" checked={checked} onChange={(event) => toggleAgent(agent, event.target.checked)} aria-label={`Assign ${agent.name} to project`} className="size-4 accent-[var(--accent)]" />
                <span className="relative block size-8 shrink-0"><CssDroplet config={agent.droplet_config} status={agent.status} /></span>
                <span className="min-w-0">
                  <span className="block truncate text-[13px] font-semibold text-ink">{agent.name}</span>
                  <span className="block truncate text-[11.5px] text-ink-3">{agent.role_title}</span>
                </span>
              </label>
              <label className="field-label">
                <span className="sr-only">Project role for {agent.name}</span>
                <input value={row?.role_in_project ?? ''} disabled={!checked} onChange={(event) => updateAgent(agent.id, { role_in_project: event.target.value })} aria-label={`Project role for ${agent.name}`} placeholder="Lead, Backend, QA…" className="field h-9" />
              </label>
              <label className={cx('chip min-h-9 justify-center', !checked && 'opacity-45')}>
                <input type="radio" name={`primary-lead-${project.id}`} disabled={!checked} checked={Boolean(row?.is_primary)} onChange={() => setPrimary(agent.id)} aria-label={`Make ${agent.name} primary lead`} className="size-3.5 accent-[var(--accent)]" />
                Primary lead
              </label>
            </div>
          );
        })}
        {visibleAgents.length === 0 && <p className="hint">Summon a droplet first, then assign it here.</p>}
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
  return (
    <form className="inset grid gap-3 p-3" aria-labelledby={`routing-settings-${project.id}`} onSubmit={(event) => {
      event.preventDefault();
      if (!routingDirty || busy) return;
      void onUpdate(project.id, {
        description: description.trim(),
        aliases: parseListInput(aliases),
        tags: parseListInput(tags),
        start_confirmation_mode: mode,
      });
    }}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 id={`routing-settings-${project.id}`} className="section-title flex items-center gap-2"><GitBranch className="size-4 text-ink-3" /> Routing & confirmations</h3>
        <span className="chip" data-tone="accent">{confirmationModeLabel(mode)}</span>
      </div>
      <label className="field-label">Description
        <textarea value={description} onChange={(event) => setDescription(event.target.value)} rows={2} className="field min-h-16" />
      </label>
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="field-label">Aliases
          <input value={aliases} onChange={(event) => setAliases(event.target.value)} placeholder="@erp, checkout" className="field" />
        </label>
        <label className="field-label">Tags
          <input value={tags} onChange={(event) => setTags(event.target.value)} placeholder="erp, finance" className="field" />
        </label>
      </div>
      <label className="field-label">LINE start confirmation
        <select value={mode} onChange={(event) => setMode(event.target.value as ProjectStartConfirmationMode)} className="field">
          <option value="always_confirm">Always confirm</option>
          <option value="confirm_when_unsure">Ask when unsure</option>
          <option value="auto_start">Auto-start</option>
        </select>
      </label>
      <div className="flex justify-end">
        <button type="submit" disabled={busy || !routingDirty} className={cx(routingDirty ? 'cute-button' : 'outline-button', 'min-h-11')}><Save className="size-4" /> {busy ? 'Saving…' : 'Save LINE routing'}</button>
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
      <section className="inset p-3" aria-labelledby={`bound-line-groups-${project.id}`}>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 id={`bound-line-groups-${project.id}`} className="section-title">Bound LINE groups</h3>
          <button type="button" onClick={jumpToLineSettings} className="ghost-button min-h-11 px-2 text-accent!">
            Open LINE OA settings <ExternalLink className="size-3.5" />
          </button>
        </div>
        <div className="mt-2 grid gap-2">
          {detail.bound_groups.map((group) => (
            <div key={group.id} className="card flex flex-wrap items-center gap-2 p-2.5">
              <span className="min-w-0 flex-1">
                <span className="block truncate text-[13px] font-medium text-ink">{group.title}</span>
                <span className="block truncate font-mono text-[11px] text-ink-3">{group.external_group_id}</span>
              </span>
              <span className="chip" data-tone={group.multi_project ? 'iris' : 'good'}>{group.multi_project ? 'Multi-project group' : 'Default project'}</span>
              <span className="chip">{group.allowed_agent_ids.length} agents read history</span>
            </div>
          ))}
          {detail.bound_groups.length === 0 && <p className="hint">No LINE group defaults to this project yet. Bind one in LINE OA Channels settings.</p>}
        </div>
      </section>
    </div>
  );
}
