import { useEffect, useState } from 'react';
import { CloudOff, FolderKanban, Plus, RefreshCw } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { Page, PageHeader, Stat } from '../../components/ui/primitives';
import { useWorkspace } from '../../state/workspace';
import { PendingLineActionsBanner, usePendingLineActions } from './line-actions';
import { ProjectCard } from './ProjectCard';
import { ProjectDetailSheet } from './ProjectDetailSheet';
import { ProjectFormDialog } from './ProjectFormDialog';
import { useProjectsData } from './useProjectsData';

function ProjectCardsSkeleton() {
  return (
    <section className="grid min-w-0 content-start gap-3 [grid-template-columns:repeat(auto-fit,minmax(min(100%,300px),1fr))]" aria-label="Loading team projects">
      <span role="status" className="sr-only">Gathering project teams…</span>
      {[0, 1, 2, 3].map((item) => (
        <div key={item} aria-hidden className="card flex min-h-[218px] flex-col p-4">
          <div className="flex items-start justify-between gap-3">
            <div className="grid w-full gap-2">
              <div className="h-4 w-2/5 animate-pulse rounded bg-sunken" />
              <div className="h-3 w-1/4 animate-pulse rounded bg-sunken" />
            </div>
            <div className="h-6 w-24 animate-pulse rounded-full bg-sunken" />
          </div>
          <div className="mt-4 h-3.5 w-4/5 animate-pulse rounded bg-sunken" />
          <div className="mt-2 h-3.5 w-3/5 animate-pulse rounded bg-sunken" />
          <div className="mt-5 flex items-center gap-2">
            {[0, 1, 2].map((dot) => <div key={dot} className="size-7 animate-pulse rounded-full bg-sunken" />)}
            <div className="h-3 w-28 animate-pulse rounded bg-sunken" />
          </div>
          <div className="mt-auto h-3 w-44 animate-pulse rounded bg-sunken" />
        </div>
      ))}
    </section>
  );
}

export function ProjectsView() {
  const { state } = useWorkspace();
  const controller = useProjectsData();
  const lineActions = usePendingLineActions();
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);
  const [detailOpen, setDetailOpen] = useState(false);
  const [createOpen, setCreateOpen] = useState(false);

  useEffect(() => {
    if (selectedProjectId && !controller.projects.some((project) => project.id === selectedProjectId)) {
      setSelectedProjectId(null);
      setDetailOpen(false);
    }
  }, [controller.projects, selectedProjectId]);

  const selectedProject = controller.projects.find((project) => project.id === selectedProjectId) ?? null;
  const selectedDetail = controller.detailFor(selectedProject?.id);
  const projectCountLabel = controller.projects.length === 1 ? 'project' : 'projects';
  const lineCountLabel = lineActions.actions.length === 1 ? 'LINE approval' : 'LINE approvals';

  const openProject = (projectId: string) => {
    setSelectedProjectId(projectId);
    setDetailOpen(true);
  };
  const createAndOpenProject = async (input: Parameters<typeof controller.createProject>[0]) => {
    const created = await controller.createProject(input);
    if (created) {
      setSelectedProjectId(created.id);
      setDetailOpen(true);
    }
    return created;
  };

  return (
    <Page width="max-w-[1220px]">
      <PageHeader
        title="Team projects"
        subtitle="Give each repository a clear home, a droplet team, routing aliases, and a LINE start policy."
        actions={
          <>
            <Stat value={controller.projects.length} label={projectCountLabel} />
            <Stat value={lineActions.actions.length} label={lineCountLabel} tone={lineActions.actions.length ? 'warn' : undefined} />
            <button type="button" onClick={() => setCreateOpen(true)} className="cute-button min-h-11"><Plus className="size-4" /> New project</button>
          </>
        }
      />

      <PendingLineActionsBanner controller={lineActions} />

      {controller.error && (
        <div role="alert" className="panel-error flex flex-wrap items-center gap-2 px-3 py-2 text-[13px] font-medium text-ink">
          <CloudOff className="size-4 text-warn" />
          <span className="min-w-0 flex-1">Projects could not be loaded. {controller.error}</span>
          <button type="button" onClick={() => void controller.reload()} className="icon-button h-8 px-3 max-md:min-h-11"><RefreshCw className="size-3.5" /> Retry</button>
        </div>
      )}
      {controller.unsupported && (
        <div className="inset flex items-start gap-3 p-4 text-[13px] text-ink-2">
          <FolderKanban className="mt-0.5 size-4 shrink-0 text-ink-3" />
          <span>This daemon does not expose the team projects API yet. Upgrade the daemon to manage team projects here.</span>
        </div>
      )}
      {controller.loading && controller.projects.length === 0 ? (
        <ProjectCardsSkeleton />
      ) : controller.loading ? (
        <div className="inset flex items-center gap-2 p-3 text-[13px] text-ink-2"><RefreshCw className="size-3.5 motion-safe:animate-spin" /> Refreshing project teams…</div>
      ) : null}

      {!controller.loading && controller.projects.length === 0 && !controller.unsupported && !controller.error ? (
        <EmptyState title="No team projects yet" mascot="welcome" mood="ROUTINE_CHECKING">
          Create the first project home, then assign droplets and bind LINE groups to it.
          <div className="mt-3">
            <button type="button" onClick={() => setCreateOpen(true)} className="cute-button min-h-11"><Plus className="size-4" /> Create your first project</button>
          </div>
        </EmptyState>
      ) : controller.projects.length > 0 ? (
        <section className="grid min-w-0 content-start gap-3 [grid-template-columns:repeat(auto-fit,minmax(min(100%,300px),1fr))]" aria-label="Project overview">
          {controller.projects.map((project) => (
            <ProjectCard
              key={project.id}
              project={project}
              detail={controller.detailFor(project.id)}
              agents={state.agents}
              selected={project.id === selectedProjectId && detailOpen}
              onSelect={() => openProject(project.id)}
            />
          ))}
        </section>
      ) : null}

      <ProjectDetailSheet
        open={detailOpen}
        project={selectedProject}
        detail={selectedDetail}
        agents={state.agents}
        busy={controller.busy}
        lineActions={lineActions}
        onClose={() => setDetailOpen(false)}
        onSaveAgents={controller.saveProjectAgents}
        onUpdate={controller.updateProject}
      />
      <ProjectFormDialog open={createOpen} busy={Boolean(controller.busy['create-project'])} onClose={() => setCreateOpen(false)} onCreate={createAndOpenProject} />
    </Page>
  );
}
