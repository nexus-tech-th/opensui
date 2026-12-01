import { useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { AlertTriangle, CheckCircle2, GitBranch, History, Loader2, RefreshCw, RotateCcw, Trash2, X } from 'lucide-react';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { api } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Thread, TurnCheckpoint } from '../../types/protocol';

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

type CleanupWorktreeResult = {
  removed?: boolean;
  removed_worktree?: boolean;
  branch_deleted?: boolean;
  branch_retained_reason?: string | null;
  checkpoint?: { git_ref?: string | null } | null;
  checkpoint_ref?: string | null;
  blocked_reasons?: string[] | null;
};

function checkpointSummary(checkpoint: TurnCheckpoint): string {
  const files = checkpoint.changed_files.length;
  return `Turn ${checkpoint.turn_seq} · ${files} changed file${files === 1 ? '' : 's'}`;
}

export function CheckpointsRecoveryModal({ thread, open, onClose }: { thread: Thread; open: boolean; onClose: () => void }) {
  const { state, notify, refreshWorkspace } = useWorkspace();
  const [checkpoints, setCheckpoints] = useState<TurnCheckpoint[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [confirmRestore, setConfirmRestore] = useState<string | null>(null);
  const [confirmCleanup, setConfirmCleanup] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const live = state.connectionMode === 'live';
  useDialogFocus(open, onClose, dialogRef, closeRef);

  const load = useCallback(async () => {
    if (!open || !live) return;
    setLoading(true);
    setError(null);
    try {
      setCheckpoints(await api.listCheckpoints(thread.id));
    } catch (loadError) {
      setError(errorMessage(loadError, 'Unable to load checkpoints for this thread.'));
    } finally {
      setLoading(false);
    }
  }, [live, open, thread.id]);

  useEffect(() => {
    if (!open) return;
    setConfirmRestore(null);
    setConfirmCleanup(false);
    setNotice(null);
    void load();
  }, [load, open]);

  if (!open) return null;

  const restore = async (checkpoint: TurnCheckpoint) => {
    if (confirmRestore !== checkpoint.id) {
      setConfirmRestore(checkpoint.id);
      return;
    }
    setConfirmRestore(null);
    setBusy(`restore:${checkpoint.id}`);
    setError(null);
    setNotice(null);
    try {
      const result = await api.restoreCheckpoint(thread.id, checkpoint.id);
      setNotice(`${result.restored ? 'Checkpoint restored.' : 'Restore finished.'} A pre-restore safety checkpoint is available at ${result.safety_checkpoint_ref}.`);
      notify(result.restored ? 'Checkpoint restored — inspect the worktree before continuing.' : 'Restore completed with caveats.', 'success');
      await refreshWorkspace();
      await load();
    } catch (restoreError) {
      setError(errorMessage(restoreError, 'Unable to restore this checkpoint.'));
    } finally {
      setBusy(null);
    }
  };

  const cleanup = async () => {
    if (!confirmCleanup) {
      setConfirmCleanup(true);
      return;
    }
    setConfirmCleanup(false);
    setBusy('cleanup');
    setError(null);
    setNotice(null);
    try {
      const repoRoot = thread.repo_path || thread.worktree_path;
      const result = await api.cleanupWorktree({
        repo_root: repoRoot ?? '',
        worktree_path: thread.worktree_path ?? '',
        branch: thread.worktree_branch ?? '',
        mode: 'checkpoint_if_dirty',
      }) as CleanupWorktreeResult | null;
      const removed = result?.removed ?? result?.removed_worktree ?? false;
      const checkpointRef = result?.checkpoint_ref ?? result?.checkpoint?.git_ref ?? null;
      const retained = result?.branch_retained_reason ? ` Branch retained: ${result.branch_retained_reason}.` : '';
      if (!removed) {
        const reasons = result?.blocked_reasons?.length ? ` Blocked: ${result.blocked_reasons.join('; ')}` : '';
        setNotice(`Worktree was not removed.${checkpointRef ? ` A safety checkpoint was captured at ${checkpointRef}.` : ''}${reasons}${retained}`);
      } else {
        setNotice(`Worktree cleaned safely.${checkpointRef ? ` Dirty work was first captured at ${checkpointRef}.` : ''}${retained}`);
      }
      notify(removed ? 'Worktree cleanup finished safely.' : 'Worktree cleanup was blocked safely.', removed ? 'success' : 'info');
      await refreshWorkspace();
    } catch (cleanupError) {
      setError(errorMessage(cleanupError, 'Unable to clean the worktree.'));
    } finally {
      setBusy(null);
    }
  };

  return createPortal(
    <div className="fixed inset-0 z-[80] flex items-end justify-center bg-slate-950/45 p-3 backdrop-blur-[3px] sm:items-center" role="presentation" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="recovery-title" aria-describedby="recovery-description" tabIndex={-1} className="card flex max-h-[calc(100dvh-1.5rem)] w-full max-w-2xl flex-col overflow-hidden p-0 shadow-pop sm:max-h-[86vh]">
        <div className="flex items-start justify-between gap-3 border-b border-line px-4 py-3">
          <div className="min-w-0">
            <h2 id="recovery-title" className="section-title flex items-center gap-2"><History className="size-4 shrink-0 text-accent" /> <span className="truncate">Checkpoints and worktree recovery</span></h2>
            <p id="recovery-description" className="hint mt-0.5">Hidden refs preserve work before destructive cleanup. Restore is explicit, never automatic.</p>
          </div>
          <button ref={closeRef} type="button" onClick={onClose} className="ghost-button size-9 shrink-0 max-md:size-11" aria-label="Close recovery dialog"><X className="size-4" /></button>
        </div>

        <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 sm:p-4">
          {!live && <div className="inset mb-3 p-3 text-[13px] text-ink-2">Recovery actions need a live daemon connection. The demo shows the layout, but cannot inspect or change a real worktree.</div>}
          {error && <div role="alert" className="mb-3 rounded-xl bg-bad-soft px-3 py-2 text-[13px] text-bad">{error}</div>}
          {notice && <div role="status" className="mb-3 rounded-xl bg-good-soft px-3 py-2 text-[13px] text-good">{notice}</div>}

          <section className="inset p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="min-w-0 flex-1">
                <div className="text-[13px] font-semibold text-ink">Current worktree</div>
                <div className="mt-1 flex min-w-0 flex-wrap items-center gap-1.5 text-[11.5px] text-ink-3">
                  <span className="min-w-0 max-w-full font-mono [overflow-wrap:anywhere]">{thread.worktree_path || thread.repo_path || 'No worktree path recorded'}</span>
                  {thread.worktree_branch && <span className="chip max-w-full" title={thread.worktree_branch}><GitBranch className="size-3 shrink-0" /><span className="truncate">{thread.worktree_branch}</span></span>}
                </div>
              </div>
              <button
                type="button"
                onClick={() => void cleanup()}
                disabled={!live || busy !== null || !(thread.repo_path || thread.worktree_path) || !thread.worktree_path || !thread.worktree_branch}
                title={!live ? 'Needs a live daemon connection' : !(thread.worktree_path && thread.worktree_branch) ? 'No complete worktree branch is recorded for safe cleanup' : 'Dirty-check and checkpoint before removing this worktree'}
                className={cx('outline-button h-9 shrink-0 px-3 text-xs max-sm:w-full', confirmCleanup && 'border-warn text-warn')}
              >
                {busy === 'cleanup' ? <Loader2 className="size-3.5 animate-spin" /> : <Trash2 className="size-3.5" />}
                {busy === 'cleanup' ? 'Cleaning…' : confirmCleanup ? 'Confirm safe cleanup' : 'Safe worktree cleanup'}
              </button>
            </div>
            {confirmCleanup && (
              <p className="mt-2 flex items-start gap-1.5 rounded-lg bg-warn-soft px-2.5 py-2 text-xs leading-relaxed text-warn">
                <AlertTriangle className="mt-0.5 size-3.5 shrink-0" /> Confirming asks the daemon to dirty-check first and capture a hidden checkpoint before removal. The action is still refused if the worktree is unsafe.
              </p>
            )}
          </section>

          <div className="mt-4 flex items-center justify-between gap-2">
            <div className="text-[11px] font-medium text-ink-3">Checkpoints</div>
            <button type="button" onClick={() => void load()} disabled={!live || loading || busy !== null} className="ghost-button h-8 px-2 text-xs max-md:min-h-11"><RefreshCw className={cx('size-3', loading && 'animate-spin')} /> Reload</button>
          </div>
          {loading && checkpoints.length === 0 && <div className="inset mt-2 p-4 text-center text-sm text-ink-3">Loading checkpoints…</div>}
          {!loading && checkpoints.length === 0 && (
            <div className="inset mt-2 p-4 text-center text-sm text-ink-3">
              {live ? 'No checkpoints have been captured for this thread yet.' : 'The offline demo cannot inspect this thread’s checkpoints. Connect a daemon to list and restore them.'}
            </div>
          )}
          <ul className="mt-2 grid gap-2">
            {checkpoints.map((checkpoint) => {
              const key = `restore:${checkpoint.id}`;
              return (
                <li key={checkpoint.id} className="card p-3 shadow-none">
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-[13px] font-semibold text-ink">{checkpointSummary(checkpoint)}</span>
                        {checkpoint.verify_passed === true && <span className="chip" data-tone="good"><CheckCircle2 className="size-3" /> verified</span>}
                      </div>
                      <div className="mt-1 flex flex-wrap gap-x-2 gap-y-1 text-[11.5px] text-ink-3">
                        <span>{timeAgo(checkpoint.created_at)}</span>
                        {checkpoint.base_sha && <span className="font-mono">base {checkpoint.base_sha.slice(0, 10)}</span>}
                        {checkpoint.tree_sha && <span className="font-mono">tree {checkpoint.tree_sha.slice(0, 10)}</span>}
                      </div>
                      {checkpoint.git_checkpoint_ref && <code className="mt-2 block max-w-full rounded-lg bg-sunken px-2 py-1 font-mono text-[10.5px] text-ink-3 [overflow-wrap:anywhere]">{checkpoint.git_checkpoint_ref}</code>}
                    </div>
                    <button type="button" onClick={() => void restore(checkpoint)} disabled={!live || busy !== null} className={cx('outline-button h-9 shrink-0 px-3 text-xs max-sm:w-full', confirmRestore === checkpoint.id && 'border-warn text-warn')}>
                      {busy === key ? <Loader2 className="size-3.5 animate-spin" /> : <RotateCcw className="size-3.5" />}
                      {busy === key ? 'Restoring…' : confirmRestore === checkpoint.id ? 'Confirm restore' : 'Restore checkpoint'}
                    </button>
                  </div>
                  {confirmRestore === checkpoint.id && <p className="mt-2 text-xs text-warn">Restoring rewrites files in this worktree. Confirm only if the visible thread state is what you expect.</p>}
                </li>
              );
            })}
          </ul>
        </div>
      </div>
    </div>,
    document.body,
  );
}
