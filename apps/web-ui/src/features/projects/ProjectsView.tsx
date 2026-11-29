import { useEffect, useMemo, useState } from 'react';
import { CloudOff, FolderKanban, Plus, RefreshCw } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { Page, PageHeader, Stat } from '../../components/ui/primitives';
import { useWorkspace } from '../../state/workspace';
import { PendingLineActionsBanner, usePendingLineActions } from './line-actions';
import { pendingActionCandidates } from './project-line';
import { ProjectCard } from './ProjectCard';
import { ProjectDetailPanel } from './ProjectDetailPanel';
import { ProjectFormDialog } from './ProjectFormDialog';
import { useProjectsData } from './useProjectsData';

export function ProjectsView() {
  const { state } = useWorkspace();
  const controller = useProjectsData();
  const lineActions = usePendingLineActions();
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);

  useEffect(() => {
    if (controller.projects.length === 0) {
      setSelectedProjectId(null);
      return;
    }
    if (!selectedProjectId || !controller.projects.some((project) => project.id === selectedProjectId)) {
      setSelectedProjectId(controller.projects[0].id);
    }
  }, [controller.projects, selectedProjectId]);

  const selectedProject = controller.projects.find((project) => project.id === selectedProjectId) ?? null;
  const selectedDetail = useMemo(
    () => controller.detailFor(selectedProject?.id),
    [controller, selectedProject?.id],
  );
  const totalBoundGroups = controller.projects.reduce((sum, project) => sum + controller.detailFor(project.id).bound_groups.length, 0);
  const detailActionIds = new Set(
    selectedProject
      ? lineActions.actions
        .filter((action) => action.selected_project_id === selectedProject.id || pendingActionCandidates(action).includes(selectedProject.id))
        .map((action) => action.id)
      : [],
  );
  const overviewLineActions = {
    ...lineActions,
    actions: lineActions.actions.filter((action) => !detailActionIds.has(action.id)),
  };

  return (
    <Page width="max-w-[1220px]">
      <PageHeader
        title="Team Projects"
        subtitle="One warm home for each repository, its droplet team, routing aliases, LINE group bindings, and start-confirmation policy."
        actions={
          <>
            <Stat value={controller.projects.length} label="projects" />
            <Stat value={lineActions.actions.length} label="LINE waiting" tone={lineActions.actions.length ? 'warn' : undefined} />
            <button type="button" onClick={() => setCreateOpen(true)} className="cute-button min-h-11"><Plus className="size-4" /> New Project</button>
          </>
        }
      />

      <PendingLineActionsBanner controller={overviewLineActions} />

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
          <span>This daemon does not expose the Team Projects API yet. The page stays honest and empty until the LP-W4 backend routes are available.</span>
        </div>
      )}
      {controller.loading && <div className="inset p-3 text-[13px] text-ink-2">Gathering project teams…</div>}

      {!controller.loading && controller.projects.length === 0 && !controller.unsupported && !controller.error ? (
        <EmptyState title="No team projects yet" mascot="welcome" mood="ROUTINE_CHECKING">
          Create the first project home, then assign droplets and bind LINE groups to it.
          <div className="mt-3">
            <button type="button" onClick={() => setCreateOpen(true)} className="cute-button min-h-11"><Plus className="size-4" /> Create your first project</button>
          </div>
        </EmptyState>
      ) : controller.projects.length > 0 ? (
        <div className="grid min-w-0 items-start gap-4 xl:grid-cols-[minmax(0,1fr)_410px]">
          <section className="grid min-w-0 content-start gap-3 lg:grid-cols-2" aria-label="Project overview">
            {controller.projects.map((project) => (
              <ProjectCard
                key={project.id}
                project={project}
                detail={controller.detailFor(project.id)}
                agents={state.agents}
                selected={project.id === selectedProjectId}
                onSelect={() => setSelectedProjectId(project.id)}
              />
            ))}
          </section>
          <aside className="card min-w-0 p-3.5 md:p-4" aria-label="Selected project details">
            {selectedProject ? (
              <>
                <div className="mb-3 flex flex-wrap items-start justify-between gap-2">
                  <div className="min-w-0">
                    <h2 className="section-title truncate">{selectedProject.name}</h2>
                    <p className="mt-0.5 font-mono text-[11.5px] break-all text-ink-3">{selectedProject.repo_path} · {selectedProject.default_branch}</p>
                  </div>
                  <span className="chip" data-tone="accent">{selectedDetail.threads.length} threads</span>
                </div>
                <PendingLineActionsBanner controller={lineActions} projectId={selectedProject.id} />
                <div className="mt-3">
                  <ProjectDetailPanel
                    project={selectedProject}
                    detail={selectedDetail}
                    agents={state.agents}
                    busy={controller.busy}
                    onSaveAgents={controller.saveProjectAgents}
                    onUpdate={controller.updateProject}
                  />
                </div>
              </>
            ) : (
              <p className="hint">Choose a project card to edit its team and routing.</p>
            )}
          </aside>
        </div>
      ) : null}

      <ProjectFormDialog open={createOpen} busy={Boolean(controller.busy['create-project'])} onClose={() => setCreateOpen(false)} onCreate={controller.createProject} />
      <span className="sr-only" aria-live="polite">{totalBoundGroups} LINE group bindings shown</span>
    </Page>
  );
}
