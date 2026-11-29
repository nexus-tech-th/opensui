import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { Check, ChevronDown, ChevronRight, Clock3, GitBranch, History, ListChecks, MoreHorizontal, Pin, PinOff, X } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Thread, ThreadOrganizeRequest } from '../../types/protocol';
import { useDropletOccluder } from '../sui-droplet-3d';
import { threadUnread, useOrganizedThread, useThreadOrganizeActions } from './threadOrganization';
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
      className={cx('chip min-h-7 shrink-0 cursor-pointer whitespace-nowrap px-2 max-md:min-h-11 max-md:px-2.5', plan && 'font-semibold', className)}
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
    <button type="button" role="menuitem" onClick={onClick} disabled={disabled} className="ghost-button h-auto min-h-9 w-full items-start justify-start gap-2 px-2 py-1.5 text-left text-[13px] text-ink max-md:min-h-11">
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
  const { state, notify, refreshWorkspace, createSideThread } = useWorkspace();
  const { organize } = useThreadOrganizeActions();
  const [open, setOpen] = useState(false);
  const [forkOpen, setForkOpen] = useState(false);
  const [recoveryOpen, setRecoveryOpen] = useState(false);
  const [forkTitle, setForkTitle] = useState('');
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  useDismissable(open, () => setOpen(false), panelRef, triggerRef);
  useDropletOccluder(panelRef, open);

  useEffect(() => {
    if (!open) return;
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

  const run = async (key: string, request: ThreadOrganizeRequest, message: string) => {
    setBusyAction(key);
    try {
      const updated = await organize(organized, request, message);
      if (updated) setOpen(false);
    } finally {
      setBusyAction(null);
    }
  };

  const submitFork = async (event: FormEvent) => {
    event.preventDefault();
    const title = forkTitle.trim() || `Fork of ${organized.title || 'thread'}`;
    setBusyAction('fork');
    try {
      const created = await createSideThread(title);
      if (!created) return;
      if (state.connectionMode === 'live') await refreshWorkspace();
      notify(`Forked into “${created.title}”.`, 'success');
      setForkTitle('');
      setForkOpen(false);
      setOpen(false);
    } finally {
      setBusyAction(null);
    }
  };

  return (
    <div className="relative shrink-0">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((value) => !value)}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label="Organize thread"
        title="Organize, snooze, fork, or archive this thread"
        className="ghost-button size-8 max-md:size-11"
      >
        <MoreHorizontal className="size-4" />
      </button>
      {open && (
        <div ref={panelRef} role="menu" aria-label={`Organize ${organized.title || 'thread'}`} onKeyDown={menuKeyDown} className="popover-panel absolute top-9 right-0 z-50 w-[min(18rem,calc(100vw-1.5rem))] p-1.5">
          <div className="eyebrow px-2 py-1">Thread organization</div>
          <MenuRow
            label={pinned ? 'Unpin thread' : 'Pin thread'}
            detail={pinned ? 'Remove it from the pinned set' : 'Keep it close at hand'}
            icon={pinned ? <PinOff className="mt-0.5 size-4 shrink-0 text-ink-3" /> : <Pin className="mt-0.5 size-4 shrink-0 text-ink-3" />}
            disabled={busy}
            onClick={() => void run(pinned ? 'unpin' : 'pin', { action: pinned ? 'unpin' : 'pin' }, pinned ? 'Thread unpinned' : 'Thread pinned')}
          />

          <div className="mt-1 border-t border-line px-2 pt-2 pb-1">
            <div className="eyebrow flex items-center gap-1.5"><Clock3 className="size-3" /> Snooze</div>
            {snoozed ? (
              <MenuRow
                label="Unsnooze"
                detail={`Snoozed until ${new Date(organized.snoozed_until ?? '').toLocaleString()}`}
                disabled={busy}
                onClick={() => void run('unsnooze', { action: 'unsnooze' }, 'Thread unsnoozed')}
              />
            ) : (
              <div className="mt-1 grid grid-cols-2 gap-1">
                <button type="button" role="menuitem" disabled={busy} onClick={() => void run('snooze-hour', { action: 'snooze', snoozed_until: inOneHour() }, 'Thread snoozed for 1 hour')} className="outline-button h-8 px-2 text-xs max-md:h-11">
                  1h
                </button>
                <button type="button" role="menuitem" disabled={busy} onClick={() => void run('snooze-tomorrow', { action: 'snooze', snoozed_until: tomorrowAtNine() }, 'Thread snoozed until tomorrow 9am')} className="outline-button h-8 px-2 text-xs max-md:h-11">
                  Tomorrow 9am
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
              detail={archived ? 'Return it to the active thread list' : 'Tuck it away without deleting history'}
              disabled={busy}
              onClick={() => void run(archived ? 'unarchive' : 'archive', { action: archived ? 'unarchive' : 'archive' }, archived ? 'Thread unarchived' : 'Thread archived')}
            />
            <MenuRow
              label={unread ? 'Mark read' : 'Mark unread'}
              detail={unread ? 'Clear the unread marker' : 'Leave yourself a reason to return'}
              disabled={busy}
              onClick={() => void run(unread ? 'mark-read' : 'mark-unread', { action: unread ? 'mark_read' : 'mark_unread' }, unread ? 'Thread marked read' : 'Thread marked unread')}
            />
          </div>

          <div className="mt-1 border-t border-line pt-1">
            <MenuRow
              label="Checkpoints & recovery"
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
              disabled={busy}
              className="ghost-button h-9 w-full justify-start gap-2 px-2 text-[13px] text-ink max-md:h-11"
            >
              <GitBranch className="size-4 shrink-0 text-ink-3" />
              <span className="flex-1 text-left">Fork thread</span>
              {forkOpen ? <ChevronDown className="size-3.5 text-ink-3" /> : <ChevronRight className="size-3.5 text-ink-3" />}
            </button>
            {forkOpen && (
              <form onSubmit={(event) => void submitFork(event)} className="px-2 pt-1 pb-2">
                <label className="field-label text-[11.5px]">
                  Fork title
                  <input autoFocus value={forkTitle} onChange={(event) => setForkTitle(event.target.value)} placeholder={`Fork of ${organized.title || 'thread'}`} className="field h-9 text-xs" />
                </label>
                <div className="mt-2 flex gap-1.5">
                  <button type="submit" disabled={busy} className="cute-button h-8 px-2.5 text-xs max-md:h-11">
                    {busyAction === 'fork' ? 'Forking…' : 'Create fork'}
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
      <CheckpointsRecoveryModal thread={organized} open={recoveryOpen} onClose={() => setRecoveryOpen(false)} />
    </div>
  );
}
