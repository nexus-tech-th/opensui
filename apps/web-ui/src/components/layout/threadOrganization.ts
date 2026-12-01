import { useCallback, useEffect, useMemo, useState } from 'react';
import { api } from '../../lib/api';
import { useWorkspace } from '../../state/workspace';
import { describeError } from '../../state/workspace-data';
import type { InteractionMode, Thread, ThreadOrganizeRequest } from '../../types/protocol';

export interface ThreadOrganizationPatch {
  pinned?: boolean;
  archived?: boolean;
  unread?: boolean;
  snoozed_until?: string | null;
  settled_at?: string | null;
  interaction_mode?: InteractionMode;
}

interface OverrideRecord {
  baseUpdatedAt: string;
  patch: ThreadOrganizationPatch;
}

const overrides = new Map<string, OverrideRecord>();
const listeners = new Set<() => void>();
const organizeQueues = new Map<string, Promise<unknown>>();
let overrideVersion = 0;

function serializeForThread<T>(threadId: string, work: () => Promise<T>): Promise<T> {
  const previous = organizeQueues.get(threadId) ?? Promise.resolve();
  const next = previous.catch(() => undefined).then(work);
  const tracked = next.finally(() => {
    if (organizeQueues.get(threadId) === tracked) organizeQueues.delete(threadId);
  });
  organizeQueues.set(threadId, tracked);
  return next;
}

function emitOverrideChange(): void {
  overrideVersion += 1;
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function useOverrideVersion(): number {
  const [version, setVersion] = useState(overrideVersion);
  useEffect(() => subscribe(() => setVersion(overrideVersion)), []);
  return version;
}

/** The wire has used both `unread` and `unread_count`; either one means the same thing here. */
export function threadUnread(thread: Thread): boolean {
  if (typeof thread.unread === 'boolean') return thread.unread;
  const count = (thread as Thread & { unread_count?: number }).unread_count;
  return typeof count === 'number' && count > 0;
}

export function organizationPatchFromThread(thread: Thread): ThreadOrganizationPatch {
  return {
    pinned: Boolean(thread.pinned),
    archived: Boolean(thread.archived),
    unread: threadUnread(thread),
    snoozed_until: thread.snoozed_until ?? null,
    settled_at: thread.settled_at ?? null,
    interaction_mode: thread.interaction_mode === 'plan' ? 'plan' : 'default',
  };
}

export function previewOrganizePatch(thread: Thread, request: ThreadOrganizeRequest): ThreadOrganizationPatch {
  const patch: ThreadOrganizationPatch = {};
  switch (request.action) {
    case 'pin':
      patch.pinned = true;
      break;
    case 'unpin':
      patch.pinned = false;
      break;
    case 'snooze':
      patch.snoozed_until = request.snoozed_until ?? null;
      break;
    case 'unsnooze':
      patch.snoozed_until = null;
      break;
    case 'settle':
      patch.settled_at = new Date().toISOString();
      break;
    case 'unsettle':
      patch.settled_at = null;
      break;
    case 'archive':
      patch.archived = true;
      break;
    case 'unarchive':
      patch.archived = false;
      break;
    case 'mark_unread':
      patch.unread = true;
      break;
    case 'mark_read':
      patch.unread = false;
      break;
    case 'set_interaction_mode':
      break;
  }
  if (request.interaction_mode) patch.interaction_mode = request.interaction_mode;
  return { ...organizationPatchFromThread(thread), ...patch };
}

export function rememberThreadOrganizationPatch(thread: Thread, patch: ThreadOrganizationPatch): void {
  const existing = overrides.get(thread.id);
  overrides.set(thread.id, {
    baseUpdatedAt: thread.updated_at,
    patch: { ...(existing?.baseUpdatedAt === thread.updated_at ? existing.patch : {}), ...patch },
  });
  emitOverrideChange();
}

export function withOrganizationOverride(thread: Thread): Thread {
  const record = overrides.get(thread.id);
  if (!record || record.baseUpdatedAt !== thread.updated_at) return thread;
  return { ...thread, ...record.patch };
}

/** Applies the small client-side preview used by demo mode and by live mode while a refresh lands. */
export function useOrganizedThread<T extends Thread | null | undefined>(thread: T): T {
  const version = useOverrideVersion();
  return useMemo(() => {
    if (!thread) return thread;
    return withOrganizationOverride(thread) as T;
  }, [thread, version]);
}

/** Same preview bridge for a whole roster, so tab visibility and archived lists agree with the menu. */
export function useOrganizedThreads(threads: Thread[]): Thread[] {
  const version = useOverrideVersion();
  return useMemo(() => threads.map((thread) => withOrganizationOverride(thread)), [threads, version]);
}

export function useThreadOrganizeActions() {
  const { state, notify, refreshWorkspace } = useWorkspace();

  const organize = useCallback(
    async (thread: Thread, request: ThreadOrganizeRequest, successMessage?: string): Promise<Thread | null> =>
      serializeForThread(thread.id, async () => {
        if (state.connectionMode === 'live') {
          try {
            const updated = await api.organizeThread(thread.id, request);
            rememberThreadOrganizationPatch(thread, organizationPatchFromThread(updated));
            if (successMessage) notify(successMessage, 'success');
            void refreshWorkspace().catch(() => undefined);
            return updated;
          } catch (error) {
            notify(`Couldn’t organize this thread: ${describeError(error)}`, 'error');
            return null;
          }
        }

        const current = withOrganizationOverride(thread);
        const patch = previewOrganizePatch(current, request);
        rememberThreadOrganizationPatch(thread, patch);
        if (successMessage) notify(`Demo preview: ${successMessage}`, 'info');
        return { ...current, ...patch };
      }),
    [notify, refreshWorkspace, state.connectionMode],
  );

  const setInteractionMode = useCallback(
    async (thread: Thread, interactionMode: InteractionMode): Promise<Thread | null> =>
      organize(
        thread,
        { action: 'set_interaction_mode', interaction_mode: interactionMode },
        interactionMode === 'plan'
          ? 'Plan mode on — write and shell tools stay held back in Rust'
          : 'Default mode on — implementation tools follow the normal access ceiling',
      ),
    [organize],
  );

  return { organize, setInteractionMode };
}
