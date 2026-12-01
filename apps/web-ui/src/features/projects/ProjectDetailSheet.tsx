import { useRef } from 'react';
import { createPortal } from 'react-dom';
import { ArrowLeft, GitBranch, X } from 'lucide-react';
import { useDropletOccluder } from '../../components/sui-droplet-3d';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import type { Agent, ProjectAgentAssignmentInput, ProjectSummary, UpdateProjectRequest } from '../../types/protocol';
import type { PendingLineActionsController } from './line-actions';
import { PendingLineActionsBanner } from './line-actions';
import { countLabel } from './project-line';
import { ProjectDetailPanel } from './ProjectDetailPanel';
import type { ProjectDetailState } from './useProjectsData';

export function ProjectDetailSheet({
  open,
  project,
  detail,
  agents,
  busy,
  lineActions,
  onClose,
  onSaveAgents,
  onUpdate,
}: {
  open: boolean;
  project: ProjectSummary | null;
  detail: ProjectDetailState;
  agents: Agent[];
  busy: Record<string, boolean>;
  lineActions: PendingLineActionsController;
  onClose: () => void;
  onSaveAgents: (projectId: string, assignments: ProjectAgentAssignmentInput[]) => Promise<boolean>;
  onUpdate: (projectId: string, patch: UpdateProjectRequest) => Promise<unknown>;
}) {
  const dialogRef = useRef<HTMLElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  useDialogFocus(open, onClose, dialogRef, closeRef);
  useDropletOccluder(dialogRef, open);

  if (!open || !project) return null;

  return createPortal(
    <div
      className="fixed inset-0 z-[70] bg-slate-950/38 backdrop-blur-[2px]"
      role="presentation"
      onMouseDown={(event) => event.target === event.currentTarget && onClose()}
    >
      <section
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={`project-detail-title-${project.id}`}
        className="studio-dialog absolute inset-x-0 bottom-0 flex max-h-[calc(100dvh-3rem)] min-h-0 flex-col overflow-hidden border border-line bg-surface shadow-pop sm:inset-y-0 sm:left-auto sm:right-0 sm:h-full sm:max-h-none sm:w-[min(31rem,calc(100vw-2rem))] sm:rounded-l-[24px] sm:rounded-tr-none rounded-t-[24px]"
      >
        <header className="flex shrink-0 items-start gap-3 border-b border-line px-4 py-3">
          <button
            ref={closeRef}
            type="button"
            onClick={onClose}
            aria-label="Close project details"
            className="outline-button min-h-11 shrink-0 px-3 sm:size-11 sm:px-0"
          >
            <ArrowLeft className="size-4 sm:hidden" />
            <X className="hidden size-4 sm:block" />
            <span className="sm:hidden">Projects</span>
          </button>
          <div className="min-w-0 flex-1">
            <p className="eyebrow">Project details</p>
            <h2 id={`project-detail-title-${project.id}`} className="mt-0.5 line-clamp-2 text-[17px] leading-snug font-semibold tracking-[-0.01em] text-ink [overflow-wrap:anywhere]" title={project.name}>
              {project.name}
            </h2>
            <p className="mt-1 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-[11.5px] text-ink-3">
              <span className="min-w-0 max-w-full truncate font-mono" title={project.repo_path}>{project.repo_path}</span>
              <span className="inline-flex min-w-0 items-center gap-1 font-mono"><GitBranch className="size-3 shrink-0" /> <span className="max-w-36 truncate" title={project.default_branch}>{project.default_branch}</span></span>
            </p>
          </div>
          <span className="chip mt-1 shrink-0" data-tone="accent">{countLabel(detail.threads.length, 'thread')}</span>
        </header>

        <div className="chat-scroll min-h-0 flex-1 overflow-y-auto px-4 py-4 pb-[max(1rem,env(safe-area-inset-bottom))]">
          <PendingLineActionsBanner controller={lineActions} projectId={project.id} />
          <div className="mt-3">
            <ProjectDetailPanel
              project={project}
              detail={detail}
              agents={agents}
              busy={busy}
              onSaveAgents={onSaveAgents}
              onUpdate={onUpdate}
            />
          </div>
        </div>
      </section>
    </div>,
    document.body,
  );
}
