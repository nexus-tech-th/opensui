import { AtSign, FolderGit2, GitBranch, MessageSquare, ShieldCheck, Star, Users } from 'lucide-react';
import { CssDroplet } from '../../components/sui-droplet-3d/CssDroplet';
import { cx } from '../../lib/utils';
import type { Agent, ProjectAgentAssignment, ProjectSummary } from '../../types/protocol';
import type { ProjectDetailState } from './useProjectsData';
import { confirmationModeLabel, confirmationModeTone, countLabel, projectActiveThreadCount, projectAliases, projectBoundGroupCount, projectTags } from './project-line';

function AgentTeamSummary({
  assignments,
  agents,
}: {
  assignments: ProjectAgentAssignment[];
  agents: Agent[];
}) {
  if (assignments.length === 0) {
    return (
      <span className="mt-4 flex min-h-9 items-center gap-2 text-[12px] font-medium text-ink-3">
        <Users className="size-3.5" /> No agents assigned yet
      </span>
    );
  }

  const members = assignments.map((assignment) => ({
    assignment,
    agent: agents.find((item) => item.id === assignment.agent_id),
  }));
  const primary = members.find(({ assignment }) => assignment.is_primary) ?? members[0];
  const visible = members.slice(0, 4);
  const overflow = members.length - visible.length;

  return (
    <span className="mt-4 flex min-w-0 items-center gap-2.5">
      <span className="flex shrink-0 -space-x-1.5" aria-hidden>
        {visible.map(({ assignment, agent }) => (
          <span
            key={assignment.agent_id}
            title={`${agent?.name ?? assignment.agent_id} · ${assignment.role_in_project}${assignment.is_primary ? ' · primary lead' : ''}`}
            className="relative block size-7 rounded-full bg-surface ring-2 ring-surface"
          >
            {agent
              ? <CssDroplet config={agent.droplet_config} status={agent.status} />
              : <span className="grid h-full place-items-center rounded-full bg-accent-soft text-[10px] font-semibold text-accent">{assignment.agent_id.slice(0, 1).toUpperCase()}</span>}
          </span>
        ))}
        {overflow > 0 && (
          <span className="relative z-10 grid size-7 place-items-center rounded-full bg-sunken text-[10px] font-semibold text-ink-2 ring-2 ring-surface">
            +{overflow}
          </span>
        )}
      </span>
      <span className="min-w-0">
        <span className="flex items-center gap-1 text-[12.5px] leading-tight font-semibold text-ink">
          <span className="truncate">{primary.agent?.name ?? primary.assignment.agent_id} · {primary.assignment.role_in_project}</span>
          {primary.assignment.is_primary && <Star className="size-3 shrink-0 fill-current text-warn" aria-label="Primary lead" />}
        </span>
        <span className="mt-0.5 block text-[11px] leading-tight text-ink-3">{countLabel(members.length, 'teammate')} assigned</span>
      </span>
    </span>
  );
}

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
  const routingItems = [
    ...aliases.map((value) => ({ key: `alias:${value}`, value, alias: true })),
    ...tags.map((value) => ({ key: `tag:${value}`, value: `#${value}`, alias: false })),
  ];
  const visibleRouting = routingItems.slice(0, routingItems.length > 4 ? 3 : 4);
  const routingOverflow = routingItems.length - visibleRouting.length;
  const routingTitle = routingItems.map((item) => item.value).join(' · ');
  const groupCount = projectBoundGroupCount(project, detail.error ? undefined : detail.bound_groups.length);
  const threadCount = projectActiveThreadCount(project, detail.error ? undefined : detail.threads.length);

  return (
    <button
      type="button"
      aria-haspopup="dialog"
      aria-expanded={selected}
      aria-label={`Select project ${project.name}`}
      aria-describedby={`project-card-summary-${project.id}`}
      onClick={onSelect}
      className={cx(
        'card flex min-h-[218px] w-full min-w-0 flex-col p-4 text-left transition-transform hover:-translate-y-0.5 hover:border-accent-line',
        selected && 'border-accent-line bg-accent-soft/35 shadow-[0_0_0_3px_var(--accent-soft)]',
      )}
    >
      <span className="flex min-w-0 items-start justify-between gap-3">
        <span className="min-w-0">
          <span className="block truncate text-[15px] font-semibold tracking-[-0.01em] text-ink" title={project.name}>{project.name}</span>
          <span className="mt-0.5 block truncate font-mono text-[11.5px] text-ink-3" title={project.slug}>{project.slug}</span>
        </span>
        <span className="chip min-w-0 max-w-[58%] shrink" data-tone={confirmationModeTone(project.start_confirmation_mode)} title={`LINE start confirmation: ${confirmationModeLabel(project.start_confirmation_mode)}`}>
          <ShieldCheck className="size-3 shrink-0" /> <span className="truncate">{confirmationModeLabel(project.start_confirmation_mode)}</span>
        </span>
      </span>

      {project.description && (
        <span className="mt-2 line-clamp-2 block text-[13px] leading-snug text-ink-2 [overflow-wrap:anywhere]" title={project.description}>
          {project.description}
        </span>
      )}

      <span className="mt-3 flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1.5 text-[11.5px] text-ink-3">
        <span className="flex min-w-0 max-w-full items-center gap-1.5 font-mono">
          <FolderGit2 className="size-3.5 shrink-0" />
          <span className="truncate" title={project.repo_path}>{project.repo_path}</span>
        </span>
        <span className="flex min-w-0 items-center gap-1.5">
          <GitBranch className="size-3.5 shrink-0" />
          <span className="max-w-32 truncate font-mono" title={project.default_branch}>{project.default_branch}</span>
        </span>
      </span>

      <AgentTeamSummary assignments={detail.agents} agents={agents} />

      {routingItems.length > 0 && (
        <span className="mt-3 flex min-w-0 items-start gap-1.5 text-[11.5px]">
          <AtSign className="mt-0.5 size-3.5 shrink-0 text-ink-3" />
          <span className="flex min-w-0 flex-wrap gap-x-2 gap-y-1" title={routingTitle}>
            {visibleRouting.map((item) => (
              <span key={item.key} className={cx('max-w-28 truncate', item.alias ? 'font-semibold text-accent' : 'text-ink-3')}>
                {item.value}
              </span>
            ))}
            {routingOverflow > 0 && <span className="font-medium text-ink-3">+{routingOverflow} more</span>}
          </span>
        </span>
      )}

      <span id={`project-card-summary-${project.id}`} className="sr-only">
        {`${confirmationModeLabel(project.start_confirmation_mode)}. ${countLabel(detail.agents.length, 'teammate')} assigned. ${countLabel(groupCount, 'LINE group')}. ${countLabel(threadCount, 'active thread')}.`}
      </span>

      <span className="mt-auto flex flex-wrap items-center gap-x-2 gap-y-1 pt-3 text-[11.5px] text-ink-3">
        <span className="inline-flex items-center gap-1"><MessageSquare className="size-3" /> {countLabel(groupCount, 'LINE group')}</span>
        <span aria-hidden>•</span>
        <span>{countLabel(threadCount, 'active thread')}</span>
      </span>
    </button>
  );
}
