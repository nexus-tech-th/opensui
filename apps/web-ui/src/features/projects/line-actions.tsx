import { useCallback, useEffect, useMemo, useState } from 'react';
import { BellRing, Check, Clock3, RefreshCw, X } from 'lucide-react';
import { api, ApiError } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { PendingChannelActionRecord, ProjectSummary } from '../../types/protocol';
import { createDemoPendingChannelActions, createDemoProjects } from '../../lib/demo-data';
import { actionExpiryLabel, isPendingChannelAction, lineActionKindLabel, pendingActionCandidates, pendingActionText, projectNameById } from './project-line';

const RESOLVED_EVENT = 'opensui:line-channel-action-resolved';

function describe(error: unknown): string {
  return error instanceof Error && error.message ? error.message : 'LINE action request failed';
}

export interface PendingLineActionsController {
  actions: PendingChannelActionRecord[];
  projects: ProjectSummary[];
  loading: boolean;
  error: string | null;
  unsupported: boolean;
  resolvingId: string | null;
  reload: () => Promise<void>;
  resolve: (action: PendingChannelActionRecord, decision: 'approve' | 'reject', projectId?: string) => Promise<boolean>;
}

export function usePendingLineActions(): PendingLineActionsController {
  const { state, notify, refreshWorkspace } = useWorkspace();
  const [actions, setActions] = useState<PendingChannelActionRecord[]>([]);
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [resolvingId, setResolvingId] = useState<string | null>(null);

  const load = useCallback(async () => {
    if (state.connectionMode === 'connecting' || state.connectionMode === 'locked') return;
    if (state.connectionMode === 'demo') {
      setProjects(createDemoProjects());
      setActions(createDemoPendingChannelActions().filter(isPendingChannelAction));
      setError(null);
      setUnsupported(false);
      return;
    }
    setLoading(true);
    const [actionsResult, projectsResult] = await Promise.allSettled([
      api.listPendingChannelActions(),
      api.listProjects(),
    ]);
    if (actionsResult.status === 'fulfilled') {
      setActions((actionsResult.value.actions ?? []).filter(isPendingChannelAction));
      setError(null);
      setUnsupported(false);
    } else if (actionsResult.reason instanceof ApiError && actionsResult.reason.status === 404) {
      setActions([]);
      setError(null);
      setUnsupported(true);
    } else {
      setError(describe(actionsResult.reason));
    }
    if (projectsResult.status === 'fulfilled') setProjects(projectsResult.value.projects ?? []);
    setLoading(false);
  }, [state.connectionMode]);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    const onResolved = (event: Event) => {
      const id = (event as CustomEvent<string>).detail;
      setActions((current) => current.filter((action) => action.id !== id));
    };
    window.addEventListener(RESOLVED_EVENT, onResolved);
    return () => window.removeEventListener(RESOLVED_EVENT, onResolved);
  }, []);

  const resolve = useCallback(async (action: PendingChannelActionRecord, decision: 'approve' | 'reject', projectId?: string) => {
    if (resolvingId) return false;
    setResolvingId(action.id);
    try {
      let threadId: string | undefined;
      if (state.connectionMode === 'live') {
        const reply = await api.resolvePendingChannelAction(action.id, {
          decision,
          ...(projectId ? { selected_project_id: projectId } : {}),
        });
        threadId = reply.thread_id ?? undefined;
      }
      setActions((current) => current.filter((item) => item.id !== action.id));
      window.dispatchEvent(new CustomEvent(RESOLVED_EVENT, { detail: action.id }));
      notify(
        decision === 'approve'
          ? `LINE request approved${projectId ? ` for ${projectNameById(projects, projectId)}` : ''}${threadId ? ' — thread started.' : '.'}`
          : 'LINE request rejected.',
        'success',
      );
      if (state.connectionMode === 'live' && decision === 'approve') void refreshWorkspace();
      return true;
    } catch (error) {
      notify(`Could not resolve LINE request: ${describe(error)}`, 'error');
      return false;
    } finally {
      setResolvingId(null);
    }
  }, [notify, projects, refreshWorkspace, resolvingId, state.connectionMode]);

  return { actions, projects, loading, error, unsupported, resolvingId, reload: load, resolve };
}

export function PendingLineActionCard({
  action,
  projects,
  busy,
  resolving = false,
  compact = false,
  approveLabel = 'Approve and start',
  onResolve,
}: {
  action: PendingChannelActionRecord;
  projects: ProjectSummary[];
  busy: boolean;
  resolving?: boolean;
  compact?: boolean;
  approveLabel?: string;
  onResolve: (action: PendingChannelActionRecord, decision: 'approve' | 'reject', projectId?: string) => Promise<boolean>;
}) {
  const candidates = useMemo(() => pendingActionCandidates(action), [action]);
  const [projectId, setProjectId] = useState(action.selected_project_id ?? candidates[0] ?? '');
  useEffect(() => {
    setProjectId(action.selected_project_id ?? candidates[0] ?? '');
  }, [action.id, action.selected_project_id, candidates]);
  const requiresProject = action.kind === 'pick_project' || candidates.length > 0;
  const canApprove = !busy && (!requiresProject || Boolean(projectId));
  const requester = action.requester_external_id ?? 'LINE user';
  const expiry = actionExpiryLabel(action.expires_at);
  const prompt = pendingActionText(action).trim() || 'No task text was included.';
  return (
    <article className={cx('card min-w-0 overflow-hidden', compact ? 'p-3' : 'p-3.5')} aria-label={`LINE ${lineActionKindLabel(action.kind)} request`}>
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        <span className="inline-flex min-w-0 items-center gap-1.5 rounded-md bg-iris-soft px-2 py-1 text-[11.5px] font-semibold text-iris">
          <BellRing className="size-3 shrink-0" /> <span className="truncate">LINE {lineActionKindLabel(action.kind)}</span>
        </span>
        <span className="min-w-0 truncate text-[11.5px] text-ink-3" title={`${requester} · ${timeAgo(action.created_at)}`}>{requester} · {timeAgo(action.created_at)}</span>
        {expiry && (
          <span className={cx('inline-flex items-center gap-1 text-[11px] font-medium', expiry === 'expired' ? 'text-bad' : 'text-warn')} title={expiry}>
            <Clock3 className="size-3" /> {expiry}
          </span>
        )}
      </div>
      <p className="mt-2.5 rounded-lg bg-sunken px-2.5 py-2 text-[13.5px] leading-snug font-medium text-ink [overflow-wrap:anywhere]">{prompt}</p>
      <div className="mt-3 flex flex-wrap items-end gap-2">
        {requiresProject && (
          <label className="field-label min-w-40 flex-1 max-sm:w-full max-sm:flex-none">
            Project
            <select aria-label={`Project for LINE action ${action.id}`} value={projectId} onChange={(event) => setProjectId(event.target.value)} className="field h-11">
              <option value="">Choose project…</option>
              {candidates.map((candidate) => (
                <option key={candidate} value={candidate}>{projectNameById(projects, candidate)}</option>
              ))}
              {projectId && !candidates.includes(projectId) && <option value={projectId}>{projectNameById(projects, projectId)}</option>}
            </select>
          </label>
        )}
        <div className="flex min-w-0 flex-1 flex-wrap gap-2 max-sm:w-full sm:flex-none">
          <button type="button" disabled={!canApprove} onClick={() => void onResolve(action, 'approve', projectId || undefined)} className="cute-button min-h-11 flex-1 sm:flex-none">
            <Check className="size-4" /> {resolving ? 'Approving…' : approveLabel}
          </button>
          <button type="button" disabled={busy} onClick={() => void onResolve(action, 'reject')} className="outline-button min-h-11 flex-1 sm:flex-none" data-tone="bad">
            <X className="size-4" /> Reject
          </button>
        </div>
      </div>
    </article>
  );
}

export function PendingLineActionsBanner({
  controller,
  projectId,
}: {
  controller: PendingLineActionsController;
  projectId?: string;
}) {
  const actions = projectId
    ? controller.actions.filter((action) => action.selected_project_id === projectId || pendingActionCandidates(action).includes(projectId))
    : controller.actions;
  if (controller.loading && actions.length === 0) return <div className="inset p-3 text-[13px] text-ink-2">Listening for LINE confirmations…</div>;
  if (actions.length === 0 && !controller.error) return null;
  return (
    <section className="grid min-w-0 gap-2" aria-label="Pending LINE project confirmations">
      {controller.error && (
        <div role="alert" className="panel-error flex flex-wrap items-center gap-2 px-3 py-2 text-[13px] font-medium text-ink">
          <BellRing className="size-4 text-warn" />
          <span className="min-w-0 flex-1">LINE confirmations could not be loaded. {controller.error}</span>
          <button type="button" onClick={() => void controller.reload()} className="icon-button h-8 px-3 max-md:min-h-11"><RefreshCw className="size-3.5" /> Retry</button>
        </div>
      )}
      {actions.length > 0 && (
        <div className="grid min-w-0 gap-2 [grid-template-columns:repeat(auto-fit,minmax(min(100%,340px),1fr))]">
          {actions.map((action) => (
            <PendingLineActionCard
              key={action.id}
              action={action}
              projects={controller.projects}
              busy={controller.resolvingId !== null}
              resolving={controller.resolvingId === action.id}
              compact
              approveLabel="Approve and start"
              onResolve={controller.resolve}
            />
          ))}
        </div>
      )}
    </section>
  );
}
