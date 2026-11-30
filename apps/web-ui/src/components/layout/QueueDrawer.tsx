import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import { ArrowDown, ArrowUp, Check, ChevronDown, ChevronUp, ListOrdered, Save, X, Zap } from 'lucide-react';
import { api } from '../../lib/api';
import { timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import { describeError } from '../../state/workspace-data';
import type { QueuedMailboxMessageDto } from '../../types/protocol';

export function orderedQueue(items: QueuedMailboxMessageDto[]): QueuedMailboxMessageDto[] {
  return [...items].sort((a, b) => a.queue_position - b.queue_position || a.created_at.localeCompare(b.created_at));
}

function withPositions(items: QueuedMailboxMessageDto[]): QueuedMailboxMessageDto[] {
  return items.map((item, index) => ({ ...item, queue_position: index + 1 }));
}

function demoQueue(threadId: string): QueuedMailboxMessageDto[] {
  return [
    {
      id: `demo-queue-${threadId}`,
      thread_id: threadId,
      coalesce_key: null,
      mode: 'QUEUE',
      fresh_context: false,
      created_by: 'user',
      payload_text: 'Demo queued note — edit, reorder, promote, or cancel it here without touching a daemon.',
      metadata: {},
      status: 'PENDING',
      queue_position: 1,
      created_at: '2026-11-28T10:00:00.000Z',
      dispatched_at: null,
    },
  ];
}

export function QueueDrawer({ threadId }: { threadId: string }) {
  const { state, notify, refreshWorkspace } = useWorkspace();
  const live = state.connectionMode === 'live';
  const [items, setItems] = useState<QueuedMailboxMessageDto[]>([]);
  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editText, setEditText] = useState('');
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const demoTouchedRef = useRef(false);
  const sectionRef = useRef<HTMLElement>(null);
  // The edit form replaces the row's buttons, so closing it would drop keyboard focus to <body>.
  // Remember which row was being edited and hand focus back to that row's Edit button.
  const restoreEditFocusRef = useRef<string | null>(null);

  const closeEditor = (id: string | null) => {
    restoreEditFocusRef.current = id;
    setEditingId(null);
  };

  useEffect(() => {
    if (editingId !== null) return;
    const id = restoreEditFocusRef.current;
    if (!id) return;
    restoreEditFocusRef.current = null;
    const buttons = sectionRef.current?.querySelectorAll<HTMLButtonElement>('[data-queue-edit]') ?? [];
    Array.from(buttons).find((button) => button.dataset.queueEdit === id)?.focus();
  }, [editingId]);

  const loadQueue = useCallback(
    async (silent = true) => {
      setLoading(true);
      try {
        if (!live) {
          setItems((current) => (current.length > 0 || demoTouchedRef.current ? current : demoQueue(threadId)));
          setLoadError(null);
          return;
        }
        const queue = orderedQueue(await api.listQueue(threadId));
        setItems(queue);
        setLoadError(null);
      } catch (error) {
        const message = describeError(error);
        setLoadError(message);
        if (!silent) notify(`Couldn’t load the queue: ${message}`, 'error');
      } finally {
        setLoading(false);
      }
    },
    [live, notify, threadId],
  );

  const pendingSignature = state.pendingSends.map((send) => `${send.id}:${send.status}`).join('|');
  useEffect(() => {
    let cancelled = false;
    const run = async () => {
      setLoading(true);
      try {
        if (!live) {
          const next = demoQueue(threadId);
          if (!cancelled) {
            setItems((current) => (current.length > 0 || demoTouchedRef.current ? current : next));
            setLoadError(null);
          }
          return;
        }
        const queue = orderedQueue(await api.listQueue(threadId));
        if (!cancelled) {
          setItems(queue);
          setLoadError(null);
        }
      } catch (error) {
        if (!cancelled) setLoadError(describeError(error));
      } finally {
        if (!cancelled) setLoading(false);
      }
    };
    void run();
    return () => {
      cancelled = true;
    };
  }, [threadId, live, state.viewerSendCount, pendingSignature]);

  const queue = useMemo(() => orderedQueue(items), [items]);
  const count = queue.length;
  const busy = busyKey !== null;
  const markDemoTouched = () => {
    if (!live) demoTouchedRef.current = true;
  };

  const replaceItem = (updated: QueuedMailboxMessageDto) => {
    setItems((current) => current.map((item) => (item.id === updated.id ? updated : item)));
  };

  const startEdit = (item: QueuedMailboxMessageDto) => {
    setEditingId(item.id);
    setEditText(item.payload_text);
  };

  const saveEdit = async (event: FormEvent) => {
    event.preventDefault();
    if (!editingId || !editText.trim()) return;
    const id = editingId;
    const before = items;
    const text = editText.trim();
    markDemoTouched();
    setBusyKey(`edit:${id}`);
    setItems((current) => current.map((item) => (item.id === id ? { ...item, payload_text: text } : item)));
    try {
      if (live) replaceItem(await api.editQueueMessage(threadId, id, text));
      closeEditor(id);
      setEditText('');
      notify(live ? 'Queued message updated.' : 'Demo queued message updated locally.', 'success');
    } catch (error) {
      setItems(before);
      notify(`Couldn’t edit the queued message: ${describeError(error)}`, 'error');
    } finally {
      setBusyKey(null);
    }
  };

  const reorder = async (item: QueuedMailboxMessageDto, direction: 'up' | 'down') => {
    const ordered = orderedQueue(items);
    const index = ordered.findIndex((entry) => entry.id === item.id);
    const target = direction === 'up' ? index - 1 : index + 1;
    if (index < 0 || target < 0 || target >= ordered.length) return;
    const next = ordered.filter((entry) => entry.id !== item.id);
    next.splice(target, 0, item);
    const optimistic = withPositions(next);
    const before = items;
    markDemoTouched();
    setBusyKey(`reorder:${item.id}`);
    setItems(optimistic);
    try {
      if (live) {
        const beforeMsgId = direction === 'up' ? ordered[index - 1]?.id ?? null : ordered[index + 2]?.id ?? null;
        setItems(orderedQueue(await api.reorderQueueMessage(threadId, item.id, beforeMsgId)));
      }
      notify(live ? 'Queue reordered.' : 'Demo queue reordered locally.', 'success');
    } catch (error) {
      setItems(before);
      notify(`Couldn’t reorder the queue: ${describeError(error)}`, 'error');
    } finally {
      setBusyKey(null);
    }
  };

  const promote = async (item: QueuedMailboxMessageDto) => {
    const before = items;
    markDemoTouched();
    setBusyKey(`promote:${item.id}`);
    setItems((current) => current.filter((entry) => entry.id !== item.id));
    try {
      if (live) {
        await api.promoteQueueMessage(threadId, item.id);
        notify('Promoted to steer — it redirects the active turn now.', 'success');
        void refreshWorkspace().catch(() => undefined);
        void loadQueue();
      } else {
        notify('Demo only — a live queue would steer the active turn now.', 'success');
      }
    } catch (error) {
      setItems(before);
      notify(`Couldn’t promote the queued message: ${describeError(error)}`, 'error');
    } finally {
      setBusyKey(null);
    }
  };

  const cancel = async (item: QueuedMailboxMessageDto) => {
    const before = items;
    markDemoTouched();
    setBusyKey(`cancel:${item.id}`);
    setItems((current) => current.filter((entry) => entry.id !== item.id));
    try {
      if (live) await api.cancelQueueMessage(threadId, item.id);
      notify(live ? 'Queued message cancelled.' : 'Demo queued message cancelled locally.', 'success');
    } catch (error) {
      setItems(before);
      notify(`Couldn’t cancel the queued message: ${describeError(error)}`, 'error');
    } finally {
      setBusyKey(null);
    }
  };

  if (count === 0 && !loadError && !open) return null;

  const drawerId = `queue-drawer-${threadId}`;

  return (
    <section ref={sectionRef} className="mx-auto mb-1 w-full max-w-[780px]" aria-label="Queued message controls">
      <button
        type="button"
        onClick={() => setOpen((value) => !value)}
        aria-expanded={open}
        aria-controls={open ? drawerId : undefined}
        className="chip min-h-7 cursor-pointer whitespace-nowrap px-2.5 text-ink max-md:min-h-11 pointer-coarse:min-h-11"
        data-tone={loadError && count === 0 ? 'warn' : 'accent'}
      >
        <ListOrdered className="size-3.5" />
        {loadError && count === 0 ? 'Queue unavailable' : `Queued (${count})`}
        {open ? <ChevronUp className="size-3.5" /> : <ChevronDown className="size-3.5" />}
      </button>
      {open && (
        <div id={drawerId} className="card mt-1 overflow-hidden rounded-xl">
          <div className="flex items-center justify-between gap-2 border-b border-line px-3 py-2">
            <div className="min-w-0">
              <h2 className="section-title text-[13px]">Queued messages</h2>
              <p className="hint">{live ? 'Optimistic edits; the daemon stays the source of truth.' : 'Demo — changes stay local in this browser.'}</p>
            </div>
            <button type="button" onClick={() => void loadQueue(false)} disabled={loading} className="ghost-button h-8 px-2 text-xs max-md:h-11">
              {loading ? 'Refreshing…' : 'Refresh'}
            </button>
          </div>
          {loadError && <div className="px-3 py-2 text-xs text-warn" role="status">Queue refresh is unavailable: {loadError}</div>}
          <ol className="max-h-[min(22rem,48dvh)] divide-y divide-line overflow-y-auto" aria-label="Queued messages">
            {queue.map((item, index) => {
              const editing = editingId === item.id;
              return (
                <li key={item.id} className="px-3 py-2.5">
                  <div className="flex min-w-0 items-start gap-2">
                    <span className="chip mt-0.5 shrink-0 tabular-nums" title={`Queue position ${index + 1}`}>#{index + 1}</span>
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5 text-[11px] text-ink-3">
                        <span className="font-semibold text-ink-2">{item.mode.charAt(0) + item.mode.slice(1).toLowerCase()}</span>
                        <span aria-hidden>·</span>
                        <span>{timeAgo(item.created_at)}</span>
                      </div>
                      {editing ? (
                        <form onSubmit={(event) => void saveEdit(event)} className="mt-2">
                          <textarea
                            value={editText}
                            onChange={(event) => setEditText(event.target.value)}
                            onKeyDown={(event) => {
                              if (event.key === 'Escape' && !event.nativeEvent.isComposing) {
                                event.preventDefault();
                                closeEditor(item.id);
                              }
                            }}
                            rows={2}
                            autoFocus
                            aria-label={`Edit queued message ${index + 1}`}
                            className="field min-h-16 resize-y text-[13px]"
                          />
                          <div className="mt-1.5 flex flex-wrap gap-1.5">
                            <button type="submit" disabled={busy || !editText.trim()} className="cute-button h-8 px-2.5 text-xs max-md:min-h-11">
                              <Save className="size-3.5" /> Save edit
                            </button>
                            <button type="button" onClick={() => closeEditor(item.id)} className="outline-button h-8 px-2.5 text-xs max-md:min-h-11">
                              Cancel edit
                            </button>
                          </div>
                        </form>
                      ) : (
                        <p className="mt-1 text-[13px] leading-relaxed break-words whitespace-pre-wrap text-ink">{item.payload_text}</p>
                      )}
                    </div>
                  </div>
                  {!editing && (
                    <div className="mt-2 flex flex-wrap items-center gap-1.5 sm:pl-9">
                      <button type="button" onClick={() => startEdit(item)} disabled={busy} data-queue-edit={item.id} aria-label={`Edit queued message ${index + 1}`} className="icon-button h-7 px-2 text-[11.5px] max-md:min-h-11">
                        Edit
                      </button>
                      <button type="button" onClick={() => void reorder(item, 'up')} disabled={busy || index === 0} aria-label={`Move queued message ${index + 1} up`} className="icon-button size-7 max-md:size-11">
                        <ArrowUp className="size-3.5" />
                      </button>
                      <button type="button" onClick={() => void reorder(item, 'down')} disabled={busy || index === queue.length - 1} aria-label={`Move queued message ${index + 1} down`} className="icon-button size-7 max-md:size-11">
                        <ArrowDown className="size-3.5" />
                      </button>
                      <button type="button" onClick={() => void promote(item)} disabled={busy} aria-label={`Promote queued message ${index + 1} to steer`} className="icon-button h-7 px-2 text-[11.5px] text-accent max-md:min-h-11">
                        <Zap className="size-3.5" /> Steer now
                      </button>
                      <button type="button" onClick={() => void cancel(item)} disabled={busy} aria-label={`Cancel queued message ${index + 1}`} className="icon-button h-7 px-2 text-[11.5px] text-bad max-md:min-h-11 sm:ml-auto">
                        <X className="size-3.5" /> Cancel
                      </button>
                    </div>
                  )}
                </li>
              );
            })}
          </ol>
          {count === 0 && !loadError && (
            <div className="px-3 py-4 text-center text-xs text-ink-3">
              {loading ? 'Checking the queue…' : <><Check className="mr-1 inline size-3.5 text-good" /> Nothing is waiting in the queue.</>}
            </div>
          )}
        </div>
      )}
    </section>
  );
}
