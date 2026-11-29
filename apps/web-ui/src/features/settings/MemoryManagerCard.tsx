import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Brain, Check, Pencil, Pin, PinOff, Plus, RefreshCw, Search, ShieldCheck, Star, Trash2 } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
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
  submitLabel,
  onChange,
  onCancel,
  onSubmit,
}: {
  draft: MemoryDraft;
  busy: boolean;
  submitLabel: string;
  onChange: (patch: Partial<MemoryDraft>) => void;
  onCancel?: () => void;
  onSubmit: () => void;
}) {
  return (
    <form
      className="grid gap-2.5"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit();
      }}
    >
      <label className="field-label">Title
        <input value={draft.title} onChange={(event) => onChange({ title: event.target.value })} required className="field" />
      </label>
      <label className="field-label">Content
        <textarea value={draft.content} onChange={(event) => onChange({ content: event.target.value })} required rows={4} className="field" />
      </label>
      <label className="field-label">Category
        <input value={draft.category} onChange={(event) => onChange({ category: event.target.value })} placeholder="general" className="field" />
      </label>
      <div className="flex flex-wrap gap-2">
        <label className="chip cursor-pointer gap-1.5 px-2 py-1">
          <input type="checkbox" checked={draft.pinned} onChange={(event) => onChange({ pinned: event.target.checked })} className="size-3.5 accent-current" />
          Pinned
        </label>
        <label className="chip cursor-pointer gap-1.5 px-2 py-1">
          <input type="checkbox" checked={draft.essential} onChange={(event) => onChange({ essential: event.target.checked })} className="size-3.5 accent-current" />
          Essential
        </label>
      </div>
      <div className="flex flex-wrap gap-2">
        <button type="submit" disabled={busy || !draft.title.trim() || !draft.content.trim()} className="cute-button">
          {busy ? 'Saving…' : submitLabel}
        </button>
        {onCancel && <button type="button" onClick={onCancel} className="outline-button">Cancel</button>}
      </div>
    </form>
  );
}

export function MemoryManagerCard() {
  const { state, notify } = useWorkspace();
  const live = state.connectionMode === 'live';
  const [notes, setNotes] = useState<MemoryNoteDto[]>([]);
  const [knownCategories, setKnownCategories] = useState<string[]>([]);
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState('all');
  const [loading, setLoading] = useState(false);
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
      return true;
    } catch (loadError) {
      if (request !== requestNumber.current) return false;
      setError(errorMessage(loadError, 'Unable to load memory notes.'));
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
    setBusyKey(`delete:${note.id}`);
    setActionError(null);
    try {
      await api.deleteMemoryNote(note.id);
      setNotes((current) => current.filter((item) => item.id !== note.id));
      setConfirmingDelete(null);
      notify(`Memory note “${note.title}” forgotten.`, 'success');
    } catch (deleteError) {
      setActionError(errorMessage(deleteError, 'Unable to forget this memory note.'));
    } finally {
      setBusyKey(null);
    }
  };

  const visibleNotes = useMemo(() => sortedNotes(notes.filter((note) => noteMatchesFilter(note, filter))), [filter, notes]);
  const categoryChips = useMemo(() => knownCategories.filter(Boolean), [knownCategories]);

  return (
    <section className="card p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 className="section-title flex items-center gap-2"><Brain className="size-4 text-iris" /> Git-backed Memory</h2>
          <div className="hint mt-0.5">Human-reviewed memory lives in Git; essential notes are always included in agent context.</div>
        </div>
        <span className="chip tabular-nums" data-tone="iris">{visibleNotes.length} shown</span>
      </div>

      <div className="mt-3 grid gap-2.5 md:grid-cols-[minmax(0,1fr)_auto]">
        <label className="field-label">Search memory
          <span className="relative block">
            <Search className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-ink-3" />
            <input value={query} onChange={(event) => setQuery(event.target.value)} placeholder="Search titles, content, and categories" className="field pl-8" />
          </span>
        </label>
        <div className="flex items-end">
          <button type="button" onClick={() => void loadNotes(query, filter)} disabled={!live || loading} className="outline-button h-9">
            <RefreshCw className={cx('size-3.5', loading && 'animate-spin')} /> Refresh
          </button>
        </div>
      </div>
      <div className="mt-2 flex flex-wrap gap-1.5" aria-label="Memory category filters">
        {['all', 'pinned', 'essential', ...categoryChips.map((category) => `category:${category}`)].map((item) => {
          const label = item === 'all' ? 'All' : item === 'pinned' ? 'Pinned' : item === 'essential' ? 'Essential' : categoryFromFilter(item);
          return (
            <button key={item} type="button" onClick={() => setFilter(item)} className="chip" data-tone={filter === item ? 'iris' : undefined} aria-pressed={filter === item}>
              {label}
            </button>
          );
        })}
      </div>
      {!live && <p className="hint mt-2">Memory notes load after the daemon connection is live.</p>}
      {error && (
        <div className="inset mt-3 flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-[13px] text-bad">
          <span>{error}</span>
          <button type="button" onClick={() => void loadNotes(query, filter)} className="ghost-button h-7 px-2">Retry</button>
        </div>
      )}
      {actionError && <div className="inset mt-3 px-3 py-2 text-[13px] text-bad">{actionError}</div>}

      <div className="mt-4 grid items-start gap-4 xl:grid-cols-[minmax(0,1fr)_330px]">
        <div className="min-w-0">
          <div className="eyebrow">Notes</div>
          <div className="mt-2 flex flex-col gap-2.5">
            {visibleNotes.map((note) => {
              const editing = editingId === note.id;
              const patchBusy = busyKey === `patch:${note.id}`;
              const deleteBusy = busyKey === `delete:${note.id}`;
              return (
                <article key={note.id} className="rounded-xl border border-line bg-surface p-3">
                  {editing ? (
                    <MemoryEditor
                      draft={editDraft}
                      busy={patchBusy}
                      submitLabel="Save memory"
                      onChange={(patch) => setEditDraft((current) => ({ ...current, ...patch }))}
                      onCancel={() => setEditingId(null)}
                      onSubmit={() => void saveEdit(note)}
                    />
                  ) : (
                    <>
                      <div className="flex flex-wrap items-start justify-between gap-2">
                        <div className="min-w-0">
                          <h3 className="text-[13.5px] font-semibold text-ink">{note.title}</h3>
                          <div className="mt-1 flex flex-wrap gap-1.5">
                            <span className="chip" data-tone="iris">{note.category}</span>
                            {note.pinned && <span className="chip" data-tone="accent"><Pin className="size-3" /> pinned</span>}
                            {note.essential && <span className="chip" data-tone="good"><Star className="size-3" /> essential</span>}
                            <span className="chip">updated {timeAgo(note.updated_at)}</span>
                          </div>
                        </div>
                        <div className="flex flex-wrap gap-1">
                          <button type="button" disabled={patchBusy} onClick={() => void patchNote(note, { pinned: !note.pinned })} className="ghost-button h-8 px-2" aria-label={`${note.pinned ? 'Unpin' : 'Pin'} ${note.title}`}>
                            {note.pinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />} {note.pinned ? 'Unpin' : 'Pin'}
                          </button>
                          <button type="button" disabled={patchBusy} onClick={() => void patchNote(note, { essential: !note.essential })} className="ghost-button h-8 px-2" aria-label={`${note.essential ? 'Make not essential' : 'Make essential'} ${note.title}`}>
                            <Star className={cx('size-3.5', note.essential && 'fill-current text-good')} /> {note.essential ? 'Essential' : 'Make essential'}
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setEditingId(note.id);
                              setEditDraft({ title: note.title, content: note.content, category: note.category, pinned: note.pinned, essential: note.essential });
                            }}
                            className="ghost-button h-8 px-2"
                            aria-label={`Edit ${note.title}`}
                          >
                            <Pencil className="size-3.5" /> Edit
                          </button>
                        </div>
                      </div>
                      <p className="mt-2 text-[13px] leading-relaxed whitespace-pre-wrap text-ink-2">{note.content}</p>
                      <div className="mt-3 flex justify-end gap-1.5 border-t border-line pt-2.5">
                        {confirmingDelete === note.id ? (
                          <>
                            <button type="button" disabled={deleteBusy} onClick={() => void deleteNote(note)} className="danger-solid">
                              {deleteBusy ? 'Forgetting…' : 'Confirm forget'}
                            </button>
                            <button type="button" onClick={() => setConfirmingDelete(null)} className="outline-button">Keep</button>
                          </>
                        ) : (
                          <button type="button" onClick={() => setConfirmingDelete(note.id)} className="outline-button" data-tone="bad">
                            <Trash2 className="size-3.5" /> Forget / Delete
                          </button>
                        )}
                      </div>
                    </>
                  )}
                </article>
              );
            })}
          </div>
          {loading && <p className="hint mt-2">Searching Git-backed memory…</p>}
          {!loading && visibleNotes.length === 0 && live && !error && (
            <EmptyState title="No memory notes found" mascot="calm" className="mt-2 shadow-none">
              Save durable lessons here, or loosen the search and category filters.
            </EmptyState>
          )}
        </div>

        <aside className="rounded-xl border border-line bg-sunken p-3">
          <h3 className="section-title flex items-center gap-2"><Plus className="size-4 text-accent" /> Add New Memory Note</h3>
          <p className="hint mt-1 flex items-start gap-1.5">
            <ShieldCheck className="mt-0.5 size-3.5 shrink-0 text-good" />
            <span>Do not paste credentials. Secret-shaped content is rejected by the Rust vault scanner before it reaches Git.</span>
          </p>
          <div className="mt-3">
            <MemoryEditor
              draft={newDraft}
              busy={busyKey === 'create'}
              submitLabel="Save memory note"
              onChange={(patch) => setNewDraft((current) => ({ ...current, ...patch }))}
              onSubmit={() => void createNote()}
            />
          </div>
          {newDraft.title && newDraft.content && (
            <p className="hint mt-2 flex items-center gap-1"><Check className="size-3 text-good" /> Ready to save as a reviewed memory note.</p>
          )}
        </aside>
      </div>
    </section>
  );
}
