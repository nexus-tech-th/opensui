import { useEffect, useMemo, useState } from 'react';
import { BellRing, Check, Clock3, X } from 'lucide-react';
import { DropletView } from '../../components/sui-droplet-3d';
import { cx, sentenceCase, timeAgo } from '../../lib/utils';
import type { Agent, PendingChannelActionRecord, ProjectSummary } from '../../types/protocol';
import { actionExpiryLabel, lineActionKindLabel, pendingActionCandidates, pendingActionText, projectNameById } from './project-line';

export interface LineActionCardProps {
  action: PendingChannelActionRecord;
  projects: ProjectSummary[];
  /** Any LINE action is resolving: the shared hook refuses a second one, so every card waits. */
  busy: boolean;
  /** This card's own action is the one resolving. */
  resolving?: boolean;
  /** Tightens the outer padding for dense project grids without changing the card structure. */
  compact?: boolean;
  approveLabel?: string;
  agent?: Agent;
  /** Marks the card as part of the Needs You keyboard-focus restoration order. */
  inbox?: boolean;
  onResolve: (action: PendingChannelActionRecord, decision: 'approve' | 'reject', projectId?: string) => Promise<boolean>;
}

/** The one LINE approval card: project banners and the Needs You inbox share structure and behaviour. */
export function LineActionCard({
  action,
  projects,
  busy,
  resolving = false,
  compact = false,
  approveLabel = 'Approve and start',
  agent,
  inbox = false,
  onResolve,
}: LineActionCardProps) {
  const candidates = useMemo(() => pendingActionCandidates(action), [action]);
  const candidatesKey = candidates.join('|');
  const [projectId, setProjectId] = useState(action.selected_project_id ?? candidates[0] ?? '');
  useEffect(() => {
    setProjectId(action.selected_project_id ?? candidates[0] ?? '');
  }, [action.id, action.selected_project_id, candidatesKey]);

  const requiresProject = action.kind === 'pick_project' || candidates.length > 0;
  const canApprove = !busy && (!requiresProject || Boolean(projectId));
  const requester = action.requester_external_id?.trim() || 'LINE user';
  const requesterInitial = Array.from(requester)[0]?.toUpperCase() ?? 'L';
  const label = lineActionKindLabel(action.kind);
  const expiry = actionExpiryLabel(action.expires_at);
  const prompt = pendingActionText(action).trim() || 'No task text was included.';
  const projectHintId = `line-action-project-hint-${action.id}`;

  return (
    <article
      className={cx('card min-w-0 overflow-hidden', inbox && 'inbox-card', compact ? 'p-3' : 'p-3.5 md:p-4')}
      aria-label={`LINE ${label} request`}
      aria-busy={resolving}
      data-line-action-card={action.id}
      data-inbox-card={inbox ? `line:${action.id}` : undefined}
      tabIndex={inbox ? -1 : undefined}
    >
      <div className="flex items-start gap-3">
        {agent ? (
          <div className="relative size-10 shrink-0">
            <DropletView size="sm" config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} LINE request`} />
          </div>
        ) : (
          <div className="chip grid size-10 shrink-0 place-items-center rounded-[10px]! p-0!" data-tone="iris">
            <BellRing className="size-[18px]" />
          </div>
        )}
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className="chip" data-tone="iris"><BellRing className="size-3" /> LINE {label}</span>
            <span className="inline-flex min-w-0 max-w-full items-center gap-1.5 text-xs text-ink-3">
              <span className="grid size-5 shrink-0 place-items-center rounded-full bg-iris-soft text-[10px] font-semibold text-iris" aria-hidden>
                {requesterInitial}
              </span>
              <span className="min-w-0 break-all font-mono text-[11px] text-ink-2" title={`LINE user ${requester}`}>{requester}</span>
              <span aria-hidden>·</span>
              <span className="shrink-0 whitespace-nowrap">{timeAgo(action.created_at)}</span>
            </span>
            {expiry && (
              <span className="chip" data-tone={expiry === 'expired' ? 'bad' : 'warn'} title={sentenceCase(expiry)}>
                <Clock3 className="size-3" /> {sentenceCase(expiry)}
              </span>
            )}
          </div>
          <h3 className="mt-1.5 text-[14.5px] leading-snug font-semibold tracking-[-0.005em] break-words text-ink">
            {prompt}
          </h3>
        </div>
      </div>

      <div className="mt-3 md:pl-[52px]">
        <div className="flex flex-wrap items-end gap-2">
          {requiresProject && (
            <label className="field-label min-w-44 flex-1 max-sm:min-w-full">
              Project
              <select
                aria-label={`Project for LINE action ${action.id}`}
                aria-describedby={!projectId ? projectHintId : undefined}
                value={projectId}
                onChange={(event) => setProjectId(event.target.value)}
                className="field min-h-11"
              >
                <option value="">Choose project…</option>
                {candidates.map((candidate) => (
                  <option key={candidate} value={candidate}>{projectNameById(projects, candidate)}</option>
                ))}
                {projectId && !candidates.includes(projectId) && <option value={projectId}>{projectNameById(projects, projectId)}</option>}
              </select>
            </label>
          )}
          <div className="grid w-full grid-cols-[minmax(0,1fr)_auto] gap-2 sm:ml-auto sm:flex sm:w-auto sm:flex-wrap sm:justify-end">
            <button type="button" disabled={!canApprove} onClick={() => void onResolve(action, 'approve', projectId || undefined)} className="cute-button min-h-11 justify-center whitespace-normal">
              <Check className="size-4 shrink-0" /> {resolving ? 'Approving…' : approveLabel}
            </button>
            <button type="button" disabled={busy} onClick={() => void onResolve(action, 'reject')} className="outline-button min-h-11 justify-center" data-tone="bad">
              <X className="size-4 shrink-0" /> Reject
            </button>
          </div>
        </div>
        {requiresProject && !projectId && (
          <p id={projectHintId} className="hint mt-2">Choose a project before approving this LINE request.</p>
        )}
      </div>
    </article>
  );
}
