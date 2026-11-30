import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Brain, Check, CloudOff, Pencil, Pin, PinOff, Plus, RefreshCw, Search, ShieldCheck, Star, Trash2 } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { InlineError } from '../../components/ui/PanelError';
import { api } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { CreateMemoryNoteRequest, MemoryNoteDto, PatchMemoryNoteRequest } from '../../types/protocol';

interface MemoryDraft {
  title: string;
  content: string;
  category: string;
  pinned: boolean;
  essential: boolean;
}

const EMPTY_DRAFT: MemoryDraft = {
  title: '',
  content: '',
  category: '',
  pinned: false,
  essential: false,
};

const DEMO_MEMORY_NOTES: MemoryNoteDto[] = [
  {
    id: 'mem_demo_review',
    title: 'Pair every approval with evidence',
    content: 'Before asking a human to approve a PR or mission step, include the verification command, the exact commit, and the remaining risk in one short note.',
    category: 'review',
    pinned: true,
    essential: true,
    created_at: '2026-11-28T09:00:00.000Z',
    updated_at: '2026-11-29T16:30:00.000Z',
  },
  {
    id: 'mem_demo_ui',
    title: 'Waterglass UI covenant',
    content: 'Keep panels warm, rounded, tactile, and honest. Dense engineering data is welcome; cold admin-table chrome is not.',
    category: 'design',
    pinned: false,
    essential: true,
    created_at: '2026-11-27T11:00:00.000Z',
    updated_at: '2026-11-29T09:10:00.000Z',
  },
  {
    id: 'mem_demo_ops',
    title: 'Release verification ritual',
    content: 'Run typecheck, focused tests, and a production build before reporting frontend work. Capture a phone-width screenshot for visible layout changes.',
    category: 'ops',
    pinned: false,
    essential: false,
    created_at: '2026-11-26T08:30:00.000Z',
    updated_at: '2026-11-28T14:20:00.000Z',
  },
];

function errorMessage(error: unknown, fallback: string, secrets: Array<string | undefined> = []): string {
  let message = error instanceof Error && error.message ? error.message : fallback;
  for (const secret of secrets) {
    if (secret && secret.length >= 4) message = message.split(secret).join('[redacted]');
  }
  return message;
}

function categoryFromFilter(filter: string): string | undefined {
  return filter.startsWith('category:') ? filter.slice('category:'.length) : undefined;
}

function noteMatchesFilter(note: MemoryNoteDto, filter: string): boolean {
  if (filter === 'pinned') return note.pinned;
  if (filter === 'essential') return note.essential;
  const category = categoryFromFilter(filter);
  return category ? note.category === category : true;
}

function sortedNotes(notes: MemoryNoteDto[]): MemoryNoteDto[] {
  return [...notes].sort((a, b) => {
    if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
    if (a.essential !== b.essential) return a.essential ? -1 : 1;
    return b.updated_at.localeCompare(a.updated_at);
  });
}

function MemoryEditor({
  draft,
  busy,
  disabled = false,
  submitLabel,
  onChange,
  onCancel,
  onSubmit,
}: {
  draft: MemoryDraft;
  busy: boolean;
  disabled?: boolean;
  submitLabel: string;
  onChange: (patch: Partial<MemoryDraft>) => void;
  onCancel?: () => void;
  onSubmit: () => void;
}) {
  return (
    <form
      className="grid min-w-0 gap-2.5"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit();
      }}
    >
      <fieldset disabled={disabled} className="grid min-w-0 gap-2.5 border-0 p-0">
        <label className="field-label">Title
          <input value={draft.title} onChange={(event) => onChange({ title: event.target.value })} required placeholder="A durable lesson worth remembering" className="field min-h-11 md:min-h-9" />
        </label>
        <label className="field-label">Content
          <textarea value={draft.content} onChange={(event) => onChange({ content: event.target.value })} required rows={4} placeholder="Write the exact rule, evidence, or habit the droplets should carry forward…" className="field" />
        </label>
        <label className="field-label">Category
          <input value={draft.category} onChange={(event) => onChange({ category: event.target.value })} placeholder="general" className="field min-h-11 md:min-h-9" />
        </label>
        <div className="flex flex-wrap gap-2">
          <label className="chip min-h-11 cursor-pointer gap-1.5 px-2.5 md:min-h-8">
            <input type="checkbox" checked={draft.pinned} onChange={(event) => onChange({ pinned: event.target.checked })} className="size-3.5 accent-current" />
            Pinned
          </label>
          <label className="chip min-h-11 cursor-pointer gap-1.5 px-2.5 md:min-h-8">
            <input type="checkbox" checked={draft.essential} onChange={(event) => onChange({ essential: event.target.checked })} className="size-3.5 accent-current" />
            Essential
          </label>
        </div>
        <div className="flex flex-wrap gap-2">
          <button type="submit" disabled={busy || !draft.title.trim() || !draft.content.trim()} className="cute-button min-h-11 max-md:w-full md:min-h-9">
            {busy ? 'Saving…' : submitLabel}
          </button>
          {onCancel && <button type="button" onClick={onCancel} className="outline-button min-h-11 max-md:w-full md:min-h-9">Cancel</button>}
        </div>
      </fieldset>
    </form>
  );
}

export function MemoryManagerCard() {
  const { state, notify } = useWorkspace();
  const live = state.connectionMode === 'live';
  const demo = state.connectionMode === 'demo';
  const [notes, setNotes] = useState<MemoryNoteDto[]>([]);
  const [knownCategories, setKnownCategories] = useState<string[]>([]);
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState('all');
  const [loading, setLoading] = useState(false);
  const [hasLoaded, setHasLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [newDraft, setNewDraft] = useState<MemoryDraft>(EMPTY_DRAFT);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editDraft, setEditDraft] = useState<MemoryDraft>(EMPTY_DRAFT);
  const [confirmingDelete, setConfirmingDelete] = useState<string | null>(null);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const requestNumber = useRef(0);

  const rememberCategories = useCallback((items: MemoryNoteDto[]) => {
    setKnownCategories((current) => Array.from(new Set([...current, ...items.map((note) => note.category).filter(Boolean)])).sort());
  }, []);

  const loadNotes = useCallback(async (search: string, selectedFilter: string) => {
    if (!live) return false;
    const request = ++requestNumber.current;
    setLoading(true);
    setError(null);
    try {
      const result = await api.listMemoryNotes(search.trim() || undefined, categoryFromFilter(selectedFilter));
      if (request !== requestNumber.current) return false;
      setNotes(result);
      rememberCategories(result);
      setHasLoaded(true);
      return true;
    } catch (loadError) {
      if (request !== requestNumber.current) return false;
      setError(errorMessage(loadError, 'Unable to load memory notes.'));
      setHasLoaded(true);
      return false;
    } finally {
      if (request === requestNumber.current) setLoading(false);
    }
  }, [live, rememberCategories]);

  useEffect(() => {
    if (!live) return;
    const delay = query || filter !== 'all' ? 180 : 0;
    const timer = window.setTimeout(() => void loadNotes(query, filter), delay);
    return () => window.clearTimeout(timer);
  }, [filter, live, loadNotes, query]);

  const createNote = async () => {
    if (!live) return;
    const body: CreateMemoryNoteRequest = {
      title: newDraft.title.trim(),
      content: newDraft.content,
      category: newDraft.category.trim() || undefined,
      pinned: newDraft.pinned,
      essential: newDraft.essential,
    };
    if (!body.title || !body.content.trim()) return;
    setBusyKey('create');
    setActionError(null);
    try {
      const created = await api.createMemoryNote(body);
      setNotes((current) => [created, ...current.filter((note) => note.id !== created.id)]);
      rememberCategories([created]);
      setNewDraft(EMPTY_DRAFT);
      notify(`Memory note “${created.title}” saved.`, 'success');
      await loadNotes(query, filter);
    } catch (createError) {
      setActionError(errorMessage(createError, 'Unable to save this memory note.', [body.title, body.content]));
    } finally {
      setBusyKey(null);
    }
  };

  const patchNote = async (note: MemoryNoteDto, patch: PatchMemoryNoteRequest, secrets: Array<string | undefined> = []) => {
    if (!live) return false;
    setBusyKey(`patch:${note.id}`);
    setActionError(null);
    try {
      const updated = await api.patchMemoryNote(note.id, patch);
      setNotes((current) => current.map((item) => (item.id === note.id ? updated : item)));
      rememberCategories([updated]);
      if (editingId === note.id) setEditingId(null);
      return true;
    } catch (patchError) {
      setActionError(errorMessage(patchError, 'Unable to update this memory note.', secrets));
      return false;
    } finally {
      setBusyKey(null);
    }
  };

  const saveEdit = async (note: MemoryNoteDto) => {
    const patch = {
      title: editDraft.title.trim(),
      content: editDraft.content,
      category: editDraft.category.trim() || 'general',
      pinned: editDraft.pinned,
      essential: editDraft.essential,
    };
    await patchNote(note, patch, [patch.title, patch.content]);
  };

  const deleteNote = async (note: MemoryNoteDto) => {
    if (!live) return;
    setBusyKey(`delete:${note.id}`);
    setActionError(null);
    try {
      await api.deleteMemoryNote(note.id);
      setNotes((current) => current.filter((item) => item.id !== note.id));
      setConfirmingDelete(null);
      notify(`Memory note “${note.title}” forgotten.`, 'success');
    } catch (deleteError) {
      setActionError(errorMessage(deleteError, 'Unable to forget this memory note.', [note.title, note.content]));
    } finally {
      setBusyKey(null);
    }
  };

  const sourceNotes = demo ? DEMO_MEMORY_NOTES : notes;
  const visibleNotes = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return sortedNotes(sourceNotes.filter((note) => {
      if (!noteMatchesFilter(note, filter)) return false;
      if (!needle) return true;
      return `${note.title}\n${note.content}\n${note.category}`.toLowerCase().includes(needle);
    }));
  }, [filter, query, sourceNotes]);
  const categoryChips = useMemo(() => Array.from(new Set([
    ...knownCategories,
    ...sourceNotes.map((note) => note.category),
  ].filter(Boolean))).sort(), [knownCategories, sourceNotes]);

  return (
    <section className="card min-w-0 p-4" aria-labelledby="memory-manager-title">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 id="memory-manager-title" className="section-title flex items-center gap-2"><Brain className="size-4 text-iris" /> Git-backed memory</h2>
          <div className="hint mt-0.5">Human-reviewed memory lives in Git; essential notes are always included in agent context.</div>
        </div>
        <span className="chip tabular-nums" data-tone="iris">{visibleNotes.length} shown</span>
      </div>

      <div className="mt-3 grid gap-2.5 md:grid-cols-[minmax(0,1fr)_auto]">
        <label className="field-label">Search memory
          <span className="relative block">
            <Search className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-ink-3" />
            <input type="search" value={query} onChange={(event) => setQuery(event.target.value)} placeholder="Search memory titles and content…" autoComplete="off" className="field min-h-11 pl-8 md:min-h-9" />
          </span>
        </label>
        <div className="flex items-end">
          <button type="button" onClick={() => void loadNotes(query, filter)} disabled={!live || loading} className="outline-button h-11 max-md:w-full md:h-9">
            <RefreshCw className={cx('size-3.5', loading && 'animate-spin')} /> Refresh
          </button>
        </div>
      </div>
      <div className="mt-2 flex flex-wrap gap-1.5" aria-label="Memory category filters">
        {['all', 'pinned', 'essential', ...categoryChips.map((category) => `category:${category}`)].map((item) => {
          const label = item === 'all' ? 'All' : item === 'pinned' ? 'Pinned' : item === 'essential' ? 'Essential' : categoryFromFilter(item);
          return (
            <button key={item} type="button" onClick={() => setFilter(item)} className="chip-button max-w-full whitespace-normal text-left" data-tone={filter === item ? 'iris' : undefined} aria-pressed={filter === item}>
              {label}
            </button>
          );
        })}
      </div>
      {!live && (
        <p className="inset mt-3 flex items-start gap-2 px-3 py-2 text-[13px] text-ink-2">
          <CloudOff className="mt-0.5 size-4 shrink-0 text-ink-3" />
          <span>{demo ? 'Demo memory is a read-only sample. Connect to the daemon to pin, edit, or save Git-backed notes.' : 'Memory notes load after the daemon connection is live.'}</span>
        </p>
      )}
      {error && <InlineError title="Couldn’t load memory notes" detail={error} busy={loading} onRetry={() => void loadNotes(query, filter)} className="mt-3" />}
      {actionError && <div role="alert" className="mt-3 rounded-xl bg-bad-soft px-3 py-2 text-[13px] break-words text-bad">{actionError}</div>}

      <div className="mt-4 grid min-w-0 items-start gap-4 xl:grid-cols-[minmax(0,1fr)_minmax(280px,340px)]">
        <div className="min-w-0">
          <div className="eyebrow">Notes</div>
          <div className="mt-2 flex min-w-0 flex-col gap-2.5" aria-live="polite">
            {visibleNotes.map((note) => {
              const editing = editingId === note.id;
              const patchBusy = busyKey === `patch:${note.id}`;
              const deleteBusy = busyKey === `delete:${note.id}`;
              return (
                <article key={note.id} className="min-w-0 rounded-xl border border-line bg-surface p-3">
                  {editing ? (
                    <MemoryEditor
                      draft={editDraft}
                      busy={patchBusy}
                      disabled={!live}
                      submitLabel="Save memory"
                      onChange={(patch) => setEditDraft((current) => ({ ...current, ...patch }))}
                      onCancel={() => setEditingId(null)}
                      onSubmit={() => void saveEdit(note)}
                    />
                  ) : (
                    <>
                      <div className="flex flex-wrap items-start justify-between gap-2">
                        <div className="min-w-0 flex-1 max-md:w-full max-md:flex-none">
                          <h3 className="break-words text-[13.5px] font-semibold text-ink">{note.title}</h3>
                          <div className="mt-1 flex flex-wrap gap-1.5">
                            <span className="chip max-w-full break-all" data-tone="iris">{note.category}</span>
                            <span className="chip">updated {timeAgo(note.updated_at)}</span>
                          </div>
                        </div>
                        <div className="flex flex-wrap gap-1">
                          <button type="button" disabled={!live || patchBusy} aria-pressed={note.pinned} onClick={() => void patchNote(note, { pinned: !note.pinned })} className="chip-button px-2" data-tone={note.pinned ? 'accent' : undefined} aria-label={`${note.pinned ? 'Unpin' : 'Pin'} ${note.title}`}>
                            {note.pinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />} {note.pinned ? 'Unpin' : 'Pin'}
                          </button>
                          <button type="button" disabled={!live || patchBusy} aria-pressed={note.essential} onClick={() => void patchNote(note, { essential: !note.essential })} className="chip-button px-2" data-tone={note.essential ? 'good' : undefined} aria-label={`${note.essential ? 'Make not essential' : 'Make essential'} ${note.title}`}>
                            <Star className={cx('size-3.5', note.essential && 'fill-current')} /> Essential
                          </button>
                          <button
                            type="button"
                            disabled={!live}
                            onClick={() => {
                              setEditingId(note.id);
                              setEditDraft({ title: note.title, content: note.content, category: note.category, pinned: note.pinned, essential: note.essential });
                            }}
                            className="chip-button px-2"
                            aria-label={`Edit ${note.title}`}
                          >
                            <Pencil className="size-3.5" /> Edit
                          </button>
                        </div>
                      </div>
                      <p className="mt-2 text-[13px] leading-relaxed whitespace-pre-wrap break-words text-ink-2">{note.content}</p>
                      <div className="mt-3 flex flex-wrap justify-end gap-1.5 border-t border-line pt-2.5">
                        {confirmingDelete === note.id ? (
                          <>
                            <button type="button" disabled={!live || deleteBusy} onClick={() => void deleteNote(note)} className="danger-solid min-h-11 md:min-h-8">
                              {deleteBusy ? 'Forgetting…' : 'Confirm forget'}
                            </button>
                            <button type="button" onClick={() => setConfirmingDelete(null)} className="outline-button min-h-11 md:min-h-8">Keep</button>
                          </>
                        ) : (
                          <button type="button" disabled={!live} onClick={() => setConfirmingDelete(note.id)} className="outline-button min-h-11 md:min-h-8" data-tone="bad" aria-label={`Forget ${note.title}`}>
                            <Trash2 className="size-3.5" /> Forget note
                          </button>
                        )}
                      </div>
                    </>
                  )}
                </article>
              );
            })}
          </div>
          {loading && <p role="status" className="hint mt-2">Searching Git-backed memory…</p>}
          {!loading && visibleNotes.length === 0 && (!live || hasLoaded) && !error && (
            <EmptyState title="No memory notes found" mascot="calm" className="mt-2 shadow-none">
              {live ? 'Save durable lessons here, or loosen the search and category filters.' : demo ? 'This demo sample has no matching notes. Loosen the search or category filter.' : 'Connect to the daemon to load reviewed memory notes.'}
            </EmptyState>
          )}
        </div>

        <aside className="inset min-w-0 p-3">
          <h3 className="section-title flex items-center gap-2"><Plus className="size-4 text-accent" /> Add memory note</h3>
          {!live && <p className="mt-1 rounded-lg bg-sunken px-2 py-1 text-[12px] font-medium text-ink-3">Read-only in demo. Connect to save or edit notes.</p>}
          <p className="hint mt-1 flex items-start gap-1.5">
            <ShieldCheck className="mt-0.5 size-3.5 shrink-0 text-good" />
            <span>Do not paste credentials. Secret-shaped content is rejected by the Rust vault scanner before it reaches Git.</span>
          </p>
          <div className="mt-3">
            <MemoryEditor
              draft={newDraft}
              busy={busyKey === 'create'}
              disabled={!live}
              submitLabel="Save memory note"
              onChange={(patch) => setNewDraft((current) => ({ ...current, ...patch }))}
              onSubmit={() => void createNote()}
            />
          </div>
          {live && newDraft.title && newDraft.content && (
            <p className="hint mt-2 flex items-center gap-1"><Check className="size-3 text-good" /> Ready to save as a reviewed memory note.</p>
          )}
        </aside>
      </div>
    </section>
  );
}
