import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { Archive, ArchiveRestore, Check, ChevronDown, ChevronRight, Clock3, GitBranch, History, ListChecks, Mail, MailOpen, MoreHorizontal, Pin, PinOff, Shrink, X } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx, percent } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Thread, ThreadOrganizeRequest } from '../../types/protocol';
import { useDropletOccluder } from '../sui-droplet-3d';
import { threadUnread, useOrganizedThread, useOrganizedThreads, useThreadOrganizeActions } from './threadOrganization';
import { CheckpointsRecoveryModal } from './CheckpointsRecoveryModal';

export function PlanModeToggle({ thread, className }: { thread: Thread; className?: string }) {
  const organized = useOrganizedThread(thread);
  const { setInteractionMode } = useThreadOrganizeActions();
  const [busy, setBusy] = useState(false);
  const plan = organized.interaction_mode === 'plan';

  const toggle = async () => {
    setBusy(true);
    try {
      await setInteractionMode(organized, plan ? 'default' : 'plan');
    } finally {
      setBusy(false);
    }
  };

  return (
    <button
      type="button"
      aria-pressed={plan}
      aria-label={plan ? 'Switch to default mode' : 'Switch to plan mode'}
      title={plan ? 'Plan mode is on: read-only planning and architecture' : 'Turn on Plan mode for read-only planning and architecture'}
      disabled={busy}
      onClick={() => void toggle()}
      data-tone={plan ? 'iris' : undefined}
      className={cx('chip-button shrink-0 whitespace-nowrap px-2 max-md:min-h-11 max-md:px-2.5', plan && 'font-semibold', className)}
    >
      <ListChecks className="size-3.5" />
      Plan
    </button>
  );
}

function tomorrowAtNine(): string {
  const date = new Date();
  date.setDate(date.getDate() + 1);
  date.setHours(9, 0, 0, 0);
  return date.toISOString();
}

function inOneHour(): string {
  return new Date(Date.now() + 60 * 60 * 1000).toISOString();
}

function MenuRow({
  label,
  detail,
  icon,
  onClick,
  disabled,
}: {
  label: string;
  detail?: string;
  icon?: React.ReactNode;
  onClick: () => void;
  disabled?: boolean;
}) {
  return (
    <button type="button" role="menuitem" onClick={onClick} disabled={disabled} title={detail ? `${label} — ${detail}` : label} className="ghost-button h-auto min-h-9 w-full items-start justify-start gap-2 px-2 py-1.5 text-left text-[13px] text-ink max-md:min-h-11">
      {icon}
      <span className="min-w-0 flex-1">
        <span className="block truncate">{label}</span>
        {detail && <span className="block truncate text-[11px] font-normal text-ink-3">{detail}</span>}
      </span>
    </button>
  );
}

export function ThreadOrganizeMenu({ thread }: { thread: Thread }) {
  const organized = useOrganizedThread(thread);
  const { state, notify, refreshWorkspace, createSideThread, selectThread, compactThread } = useWorkspace();
  const threads = useOrganizedThreads(state.threads);
  const { organize } = useThreadOrganizeActions();
  const [open, setOpen] = useState(false);
  const [forkOpen, setForkOpen] = useState(false);
  const [recoveryOpen, setRecoveryOpen] = useState(false);
  const [forkTitle, setForkTitle] = useState('');
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  // Set when the user dismisses the menu (outside press or Escape) while an action is in flight.
  const dismissedDuringBusy = useRef(false);
  useDismissable(open, () => {
    dismissedDuringBusy.current = true;
    setOpen(false);
  }, panelRef, triggerRef);
  useDropletOccluder(panelRef, open);

  useEffect(() => {
    if (!open) {
      setForkOpen(false);
      return;
    }
    panelRef.current?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus();
  }, [open]);

  const menuKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
      return;
    }
    const editingText = event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement;
    if (editingText) return;
    const keys = ['ArrowDown', 'ArrowUp', 'Home', 'End'];
    if (!keys.includes(event.key)) return;
    const items = Array.from(panelRef.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? []);
    if (items.length === 0) return;
    event.preventDefault();
    const current = items.indexOf(document.activeElement as HTMLElement);
    const next = event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? items.length - 1
        : (current + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
    items[next]?.focus();
  };

  const busy = busyAction !== null || Boolean(state.busy.fork);
  const unread = threadUnread(organized);
  const snoozed = Boolean(organized.snoozed_until);
  const settled = Boolean(organized.settled_at);
  const archived = Boolean(organized.archived);
  const pinned = Boolean(organized.pinned);
  const utilization = percent(organized.context_tokens_used, organized.context_tokens_limit);
  const archivedThreads = threads
    .filter((item) => item.agent_id === organized.agent_id && item.relationship_to_parent !== 'subagent' && item.archived)
    .sort((a, b) => a.title.localeCompare(b.title));

  const selectActiveFallback = () => {
    const candidates = threads.filter((item) => item.agent_id === organized.agent_id && item.id !== organized.id && item.relationship_to_parent !== 'subagent' && !item.archived);
    const fallback = candidates.find((item) => item.relationship_to_parent === 'root') ?? candidates[0];
    if (fallback) selectThread(fallback.id);
  };

  // Read the selection after the request settles; the user may have picked another thread meanwhile.
  const selectedThreadRef = useRef(state.selectedThreadId);
  selectedThreadRef.current = state.selectedThreadId;

  // A finished action closes the menu and unmounts the focused item, so focus returns to the trigger
  // (menu-button pattern); a failed one leaves the menu open, so focus returns to the control that ran
  // it. Runs after the commit, never takes focus the user already moved elsewhere meanwhile, and does
  // nothing when the user dismissed the menu mid-request: they chose where focus goes.
  const focusAfterBusy = useRef<HTMLElement | 'trigger' | null>(null);
  useEffect(() => {
    const target = focusAfterBusy.current;
    if (busyAction !== null || !target) return;
    focusAfterBusy.current = null;
    const active = document.activeElement;
    if (active && active !== document.body && active.isConnected) return;
    if (target === 'trigger') triggerRef.current?.focus();
    else if (target.isConnected) target.focus();
    else panelRef.current?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus();
  }, [busyAction]);

  const withBusy = async (key: string, action: () => Promise<boolean>) => {
    const origin = document.activeElement;
    let closed = false;
    dismissedDuringBusy.current = false;
    setBusyAction(key);
    try {
      closed = await action();
    } finally {
      focusAfterBusy.current = dismissedDuringBusy.current
        ? null
        : !closed && origin instanceof HTMLElement && origin !== document.body ? origin : 'trigger';
      setBusyAction(null);
    }
  };

  const run = (key: string, request: ThreadOrganizeRequest, message: string) => withBusy(key, async () => {
    const updated = await organize(organized, request, message);
    if (!updated) return false;
    if (request.action === 'archive' && selectedThreadRef.current === organized.id) selectActiveFallback();
    setOpen(false);
    return true;
  });

  const reopen = (target: Thread) => withBusy(`reopen:${target.id}`, async () => {
    const updated = await organize(target, { action: 'unarchive' }, `Reopened “${target.title || 'thread'}”.`);
    if (!updated) return false;
    selectThread(target.id);
    setOpen(false);
    return true;
  });

  const compact = () => withBusy('compact', async () => {
    if (!(await compactThread())) return false;
    setOpen(false);
    return true;
  });

  const submitFork = (event: FormEvent) => {
    event.preventDefault();
    const title = forkTitle.trim() || `Branch of ${organized.title || 'thread'}`;
    return withBusy('fork', async () => {
      const created = await createSideThread(title);
      if (!created) return false;
      if (state.connectionMode === 'live') await refreshWorkspace();
      notify(`Branched into “${created.title}”.`, 'success');
      setForkTitle('');
      setForkOpen(false);
      setOpen(false);
      return true;
    });
  };

  const closeRecovery = () => {
    setRecoveryOpen(false);
    window.setTimeout(() => triggerRef.current?.focus(), 0);
  };

  const snoozeDetail = (() => {
    const time = Date.parse(organized.snoozed_until ?? '');
    return Number.isFinite(time) ? `Snoozed until ${new Date(time).toLocaleString()}` : 'Snoozed';
  })();

  return (
    <div className="relative shrink-0">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((value) => !value)}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label="Organize thread"
        title="Organize, compact, branch, or recover this thread"
        className="ghost-button size-9 max-md:size-11"
      >
        <MoreHorizontal className="size-4" />
      </button>
      {open && (
        <div ref={panelRef} role="menu" aria-label={`Actions for ${organized.title || 'thread'}`} onKeyDown={menuKeyDown} className="popover-panel chat-scroll absolute top-10 right-0 z-50 max-h-[calc(100dvh-4rem)] w-[min(18rem,calc(100vw-1.5rem))] overflow-y-auto p-1.5 max-md:fixed max-md:top-24 max-md:right-3 max-md:left-3 max-md:w-auto max-md:max-h-[calc(100dvh-8rem)]">
          <div className="px-2 py-1 text-[11px] font-medium text-ink-3">Thread actions</div>
          <MenuRow
            label={busyAction === 'compact' ? 'Compacting context…' : 'Compact context'}
            detail={`${utilization}% of the model context is in use`}
            icon={<Shrink className="mt-0.5 size-4 shrink-0 text-ink-3" />}
            disabled={busy || Boolean(state.busy.compact)}
            onClick={() => void compact()}
          />
          <MenuRow
            label={pinned ? 'Unpin thread' : 'Pin thread'}
            detail={pinned ? 'Remove it from the front of the tab row' : 'Keep it near the front of the thread tabs'}
            icon={pinned ? <PinOff className="mt-0.5 size-4 shrink-0 text-ink-3" /> : <Pin className="mt-0.5 size-4 shrink-0 text-ink-3" />}
            disabled={busy}
            onClick={() => void run(pinned ? 'unpin' : 'pin', { action: pinned ? 'unpin' : 'pin' }, pinned ? 'Thread unpinned' : 'Thread pinned')}
          />

          <div className="mt-1 border-t border-line px-2 pt-2 pb-1">
            <div className="flex items-center gap-1.5 text-[11px] font-medium text-ink-3"><Clock3 className="size-3" /> Snooze</div>
            {snoozed ? (
              <MenuRow
                label="Unsnooze"
                detail={snoozeDetail}
                disabled={busy}
                onClick={() => void run('unsnooze', { action: 'unsnooze' }, 'Thread unsnoozed')}
              />
            ) : (
              <div className="mt-1 grid grid-cols-2 gap-1">
                <button type="button" role="menuitem" disabled={busy} onClick={() => void run('snooze-hour', { action: 'snooze', snoozed_until: inOneHour() }, 'Thread snoozed for 1 hour')} className="outline-button h-8 px-2 text-xs max-md:h-11" aria-label="1h">
                  1 hour
                </button>
                <button type="button" role="menuitem" disabled={busy} onClick={() => void run('snooze-tomorrow', { action: 'snooze', snoozed_until: tomorrowAtNine() }, 'Thread snoozed until tomorrow 9 am')} className="outline-button h-8 px-2 text-xs max-md:h-11">
                  Tomorrow 9 am
                </button>
              </div>
            )}
          </div>

          <div className="mt-1 border-t border-line pt-1">
            <MenuRow
              label={settled ? 'Unsettle thread' : 'Settle thread'}
              detail={settled ? 'Bring it back into the active set' : 'Mark the current outcome as settled'}
              icon={<Check className="mt-0.5 size-4 shrink-0 text-ink-3" />}
              disabled={busy}
              onClick={() => void run(settled ? 'unsettle' : 'settle', { action: settled ? 'unsettle' : 'settle' }, settled ? 'Thread unsettled' : 'Thread settled')}
            />
            <MenuRow
              label={archived ? 'Unarchive thread' : 'Archive thread'}
              detail={archived ? 'Return it to the active thread list' : 'Close the tab without deleting history'}
              icon={archived ? <ArchiveRestore className="mt-0.5 size-4 shrink-0 text-ink-3" /> : <Archive className="mt-0.5 size-4 shrink-0 text-ink-3" />}
              disabled={busy}
              onClick={() => void run(archived ? 'unarchive' : 'archive', { action: archived ? 'unarchive' : 'archive' }, archived ? 'Thread unarchived' : 'Thread archived')}
            />
            <MenuRow
              label={unread ? 'Mark read' : 'Mark unread'}
              detail={unread ? 'Clear the unread marker' : 'Leave yourself a reason to return'}
              icon={unread ? <MailOpen className="mt-0.5 size-4 shrink-0 text-ink-3" /> : <Mail className="mt-0.5 size-4 shrink-0 text-ink-3" />}
              disabled={busy}
              onClick={() => void run(unread ? 'mark-read' : 'mark-unread', { action: unread ? 'mark_read' : 'mark_unread' }, unread ? 'Thread marked read' : 'Thread marked unread')}
            />
          </div>

          {archivedThreads.length > 0 && (
            <div className="mt-1 border-t border-line pt-1">
              <div className="px-2 py-1 text-[11px] font-medium text-ink-3">Archived threads</div>
              {archivedThreads.map((item) => (
                <MenuRow
                  key={item.id}
                  label={`Reopen ${item.title.trim() || 'side thread'}`}
                  detail={item.worktree_branch ?? 'Archived history is preserved'}
                  icon={<ArchiveRestore className="mt-0.5 size-4 shrink-0 text-ink-3" />}
                  disabled={busy}
                  onClick={() => void reopen(item)}
                />
              ))}
            </div>
          )}

          <div className="mt-1 border-t border-line pt-1">
            <MenuRow
              label="Checkpoints and recovery"
              detail="Restore hidden checkpoints or clean the worktree safely"
              icon={<History className="mt-0.5 size-4 shrink-0 text-ink-3" />}
              disabled={busy}
              onClick={() => {
                setOpen(false);
                setRecoveryOpen(true);
              }}
            />
            <button
              type="button"
              role="menuitem"
              onClick={() => setForkOpen((value) => !value)}
              aria-expanded={forkOpen}
              aria-label="Fork thread — branch from here"
              disabled={busy}
              className="ghost-button h-9 w-full justify-start gap-2 px-2 text-[13px] text-ink max-md:h-11"
            >
              <GitBranch className="size-4 shrink-0 text-ink-3" />
              <span className="flex-1 text-left">Branch from here</span>
              {forkOpen ? <ChevronDown className="size-3.5 text-ink-3" /> : <ChevronRight className="size-3.5 text-ink-3" />}
            </button>
            {forkOpen && (
              <form onSubmit={(event) => void submitFork(event)} className="px-2 pt-1 pb-2">
                <label className="field-label text-[11.5px]">
                  Branch title
                  <input autoFocus aria-label="Fork title" value={forkTitle} onChange={(event) => setForkTitle(event.target.value)} placeholder={`Branch of ${organized.title || 'thread'}`} className="field h-9 text-xs" />
                </label>
                <div className="mt-2 flex gap-1.5">
                  <button type="submit" aria-label="Create fork" disabled={busy} className="cute-button h-8 px-2.5 text-xs max-md:h-11">
                    {busyAction === 'fork' ? 'Branching…' : 'Create branch'}
                  </button>
                  <button type="button" onClick={() => setForkOpen(false)} className="outline-button h-8 px-2.5 text-xs max-md:h-11">
                    <X className="size-3.5" /> Cancel
                  </button>
                </div>
              </form>
            )}
          </div>
        </div>
      )}
      <CheckpointsRecoveryModal thread={organized} open={recoveryOpen} onClose={closeRecovery} />
    </div>
  );
}
