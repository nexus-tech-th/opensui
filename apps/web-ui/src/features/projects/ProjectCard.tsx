import { GitBranch, MessageSquare, ShieldCheck, Star, Users } from 'lucide-react';
import { cx } from '../../lib/utils';
import type { Agent, ProjectSummary } from '../../types/protocol';
import type { ProjectDetailState } from './useProjectsData';
import { confirmationModeLabel, confirmationModeTone, projectActiveThreadCount, projectAliases, projectBoundGroupCount, projectTags } from './project-line';

export function ProjectCard({
  project,
  detail,
  agents,
  selected,
  onSelect,
}: {
  project: ProjectSummary;
  detail: ProjectDetailState;
  agents: Agent[];
  selected: boolean;
  onSelect: () => void;
}) {
  const aliases = projectAliases(project);
  const tags = projectTags(project);
  const assignments = detail.agents;
  return (
    <button
      type="button"
      aria-pressed={selected}
      aria-label={`Select project ${project.name}`}
      onClick={onSelect}
      className={cx(
        'card block w-full min-w-0 p-4 text-left transition-transform hover:-translate-y-0.5 hover:border-accent-line',
        selected && 'border-accent-line bg-accent-soft/35 shadow-[0_0_0_3px_var(--accent-soft)]',
      )}
    >
      <span className="flex min-w-0 items-start justify-between gap-3">
        <span className="min-w-0">
          <span className="block truncate text-[15px] font-semibold tracking-[-0.01em] text-ink">{project.name}</span>
          <span className="mt-0.5 block font-mono text-[11.5px] text-ink-3">{project.slug}</span>
        </span>
        <span className="chip shrink-0" data-tone={confirmationModeTone(project.start_confirmation_mode)}>
          <ShieldCheck className="size-3" /> {confirmationModeLabel(project.start_confirmation_mode)}
        </span>
      </span>
      {project.description && <span className="mt-2 line-clamp-2 block text-[13px] leading-snug text-ink-2">{project.description}</span>}
      <span className="mt-3 flex min-w-0 flex-wrap items-center gap-1.5 font-mono text-[11.5px] text-ink-3">
        <span className="max-w-full truncate rounded-md bg-sunken px-1.5 py-0.5">{project.repo_path}</span>
        <span className="chip"><GitBranch className="size-3" /> {project.default_branch}</span>
      </span>
      <span className="mt-3 flex min-w-0 flex-wrap gap-1.5" aria-label="Assigned agent team">
        {assignments.map((assignment) => {
          const agent = agents.find((item) => item.id === assignment.agent_id);
          const color = agent?.droplet_config.accent_color ?? '#38bdf8';
          return (
            <span key={assignment.agent_id} className="chip max-w-full" style={{ borderColor: `${color}66`, background: `${color}16`, color: 'var(--ink)' }}>
              <span className="size-2 rounded-full" style={{ background: color }} aria-hidden />
              <span className="truncate">{agent?.name ?? assignment.agent_id}</span>
              <span className="text-ink-3">· {assignment.role_in_project}</span>
              {assignment.is_primary && <Star className="size-3 fill-current text-warn" aria-label="Primary lead" />}
            </span>
          );
        })}
        {assignments.length === 0 && <span className="chip"><Users className="size-3" /> No agents assigned yet</span>}
      </span>
      <span className="mt-3 flex min-w-0 flex-wrap gap-1.5">
        {aliases.map((alias) => <span key={alias} className="chip" data-tone="accent">{alias}</span>)}
        {tags.map((tag) => <span key={tag} className="chip">#{tag}</span>)}
      </span>
      <span className="mt-3 flex flex-wrap items-center gap-2 text-[11.5px] text-ink-3">
        <span className="inline-flex items-center gap-1"><MessageSquare className="size-3" /> {projectBoundGroupCount(project, detail.bound_groups.length)} LINE groups</span>
        <span aria-hidden>•</span>
        <span>{projectActiveThreadCount(project, detail.threads.length)} active threads</span>
      </span>
    </button>
  );
}
