import { useEffect, useMemo, useRef, useState } from 'react';
import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock3,
  FileCode2,
  FileDiff,
  FolderGit2,
  GitBranch,
  GitCommitHorizontal,
  History,
  Layers,
  Search,
  Sparkles,
  Terminal,
  X,
  XCircle,
} from 'lucide-react';
import { triggerHaptic } from '../../lib/mobile';
import { handleHorizontalTabKeys } from '../../lib/tab-navigation';
import { cx, sentenceCase, timeAgo } from '../../lib/utils';
import { providerColor } from '../../lib/wire';
import type { AttentionItem, DelegatedTask, Thread, TurnCheckpoint } from '../../types/protocol';
import { EmptyState } from '../ui/EmptyState';
import {
  extractTouchedFiles,
  extractVerificationOutputs,
  selectActiveDiffSource,
  type DiffFileStatus,
  type DiffLineKind,
  type ParsedDiffFile,
  type ParsedDiffLine,
  type TouchedFileEntry,
} from './diff-parser';

export type WorkspaceInspectorTab = 'diff' | 'files' | 'checks';

/** Standard `Thread` extended with optional explicit git metadata fields when provided by callers. */
export type WorkspaceInspectorThread = Thread & {
  git_branch?: string | null;
  git_head_sha?: string | null;
};

export interface WorkspaceInspectorPaneProps {
  open: boolean;
  onClose: () => void;
  thread?: WorkspaceInspectorThread | null;
  checkpoints: TurnCheckpoint[];
  delegatedTasks: DelegatedTask[];
  attentionItems: AttentionItem[];
  onOpenPrGuide?: () => void;
  onApproveAttention?: (item: AttentionItem) => void;
  initialTab?: WorkspaceInspectorTab;
}

const TAB_ORDER: readonly WorkspaceInspectorTab[] = ['diff', 'files', 'checks'];

const FILE_STATUS_TONE: Record<DiffFileStatus, 'good' | 'bad' | 'iris' | 'accent'> = {
  added: 'good',
  deleted: 'bad',
  renamed: 'iris',
  modified: 'accent',
};

function diffLinePrefix(kind: DiffLineKind): string {
  if (kind === 'add') return '+';
  if (kind === 'remove') return '-';
  if (kind === 'context') return ' ';
  return '';
}

function diffLineClass(kind: DiffLineKind): string {
  if (kind === 'add') return 'bg-good-soft text-good';
  if (kind === 'remove') return 'bg-bad-soft text-bad';
  if (kind === 'meta') return 'text-ink-3 italic';
  return 'text-ink-2';
}

function workStateTone(state: DelegatedTask['work_state']): 'accent' | 'good' | 'bad' | 'warn' | undefined {
  if (state === 'rate_limit_waiting') return 'warn';
  if (state === 'working' || state === 'waiting_for_children' || state === 'compacting') return 'accent';
  if (state === 'result_available') return 'good';
  if (state === 'failed') return 'bad';
  return undefined;
}

function shortSha(sha: string | null | undefined): string {
  return sha ? sha.slice(0, 10) : 'Not reported';
}

function DiffLinesBlock({ file }: { file: ParsedDiffFile }) {
  if (file.hunks.length === 0) {
    return (
      <p className="border-t border-line px-3 py-2.5 text-xs text-ink-3">
        No inline hunk lines were included for this file.
      </p>
    );
  }
  return (
    <div className="border-t border-line bg-surface">
      {file.hunks.map((hunk) => (
        <div key={hunk.id} className="border-b border-line last:border-b-0">
          <div className="bg-iris-soft/60 px-2.5 py-1 font-mono text-[11px] break-all text-iris">
            {hunk.header}
          </div>
          <div className="max-h-72 overflow-auto">
            <pre className="m-0 min-w-max py-1 font-mono text-[11px] leading-5 whitespace-pre">
              {hunk.lines.map((line: ParsedDiffLine, idx: number) => (
                <span
                  key={`${hunk.id}:${idx}`}
                  data-diff-line={line.kind}
                  className={cx('block px-2.5 whitespace-pre', diffLineClass(line.kind))}
                >
                  {diffLinePrefix(line.kind)}{line.text}
                </span>
              ))}
            </pre>
          </div>
        </div>
      ))}
    </div>
  );
}

function DiffFileCard({
  file,
  expanded,
  onToggle,
}: {
  file: ParsedDiffFile;
  expanded: boolean;
  onToggle: () => void;
}) {
  return (
    <section
      className="inset overflow-hidden bg-surface/90 shadow-card"
      data-inspector-diff-file={file.path}
    >
      <button
        type="button"
        aria-expanded={expanded}
        onClick={onToggle}
        className="flex min-h-10 w-full min-w-0 items-center gap-2 px-3 py-2 text-left transition-colors hover:bg-hover/70"
      >
        {expanded
          ? <ChevronDown className="size-3.5 shrink-0 text-ink-3" aria-hidden />
          : <ChevronRight className="size-3.5 shrink-0 text-ink-3" aria-hidden />}
        <FileDiff className="size-3.5 shrink-0 text-accent" aria-hidden />
        <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] font-medium text-ink" title={file.path}>
          {file.path}
        </span>
        <span className="chip shrink-0" data-tone={FILE_STATUS_TONE[file.status]}>
          {file.status}
        </span>
        <span className="shrink-0 font-mono text-[11px] font-semibold tabular-nums">
          <span className="text-good">+{file.additions}</span>
          <span className="mx-0.5 text-ink-3">/</span>
          <span className="text-bad">-{file.deletions}</span>
        </span>
      </button>
      {file.oldPath && file.status === 'renamed' && (
        <div className="border-t border-line bg-sunken/60 px-3 py-1 font-mono text-[10.5px] text-ink-3">
          renamed from {file.oldPath}
        </div>
      )}
      {expanded && <DiffLinesBlock file={file} />}
    </section>
  );
}

function MetadataRow({ label, value, mono = true }: { label: string; value: string; mono?: boolean }) {
  return (
    <div className="min-w-0">
      <dt className="text-[11px] font-medium text-ink-3">{label}</dt>
      <dd
        className={cx(
          'mt-0.5 text-[11.5px] text-ink [overflow-wrap:anywhere]',
          mono && 'font-mono',
        )}
      >
        {value}
      </dd>
    </div>
  );
}

function DiffTabPanel({
  diffSource,
  onOpenPrGuide,
  onApproveAttention,
}: {
  diffSource: ReturnType<typeof selectActiveDiffSource>;
  onOpenPrGuide?: () => void;
  onApproveAttention?: (item: AttentionItem) => void;
}) {
  const [filter, setFilter] = useState('');
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});

  const visibleFiles = useMemo(() => {
    if (!diffSource) return [];
    const query = filter.trim().toLowerCase();
    if (!query) return diffSource.files;
    return diffSource.files.filter((file) => file.path.toLowerCase().includes(query));
  }, [diffSource, filter]);

  if (!diffSource || diffSource.files.length === 0) {
    return (
      <div className="space-y-3 p-3">
        {onOpenPrGuide && (
          <button
            type="button"
            onClick={onOpenPrGuide}
            className="outline-button min-h-9 w-full justify-center text-xs"
          >
            <Sparkles className="size-3.5 text-accent" aria-hidden />
            Open 60s PR Review Guide
          </button>
        )}
        <EmptyState title="No diff captured yet" mascot="calm" mood="IDLE">
          When a turn checkpoint or diff approval arrives, Sui will lay out every changed file neatly right here.
        </EmptyState>
      </div>
    );
  }

  const allCollapsed = visibleFiles.length > 0 && visibleFiles.every((file) => collapsed[file.path]);
  const toggleAll = () => {
    const next: Record<string, boolean> = {};
    for (const file of visibleFiles) {
      next[file.path] = !allCollapsed;
    }
    setCollapsed((prev) => ({ ...prev, ...next }));
  };

  const toggleFile = (path: string) => {
    setCollapsed((prev) => ({ ...prev, [path]: !prev[path] }));
  };

  const pendingApproval = diffSource.attentionItem;

  return (
    <div className="space-y-3 p-3">
      <div className="card space-y-2.5 bg-surface/90 p-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="chip" data-tone="accent">{diffSource.label}</span>
              <span className="chip font-mono tabular-nums">
                {diffSource.files.length} file{diffSource.files.length === 1 ? '' : 's'}
              </span>
              <span className="chip font-mono tabular-nums" data-tone="good">
                +{diffSource.totalAdditions}
              </span>
              <span className="chip font-mono tabular-nums" data-tone="bad">
                -{diffSource.totalDeletions}
              </span>
            </div>
          </div>
          {onOpenPrGuide && (
            <button
              type="button"
              onClick={onOpenPrGuide}
              className="cute-button h-8 px-2.5 text-xs"
            >
              <Sparkles className="size-3.5" aria-hidden />
              60s PR Guide
            </button>
          )}
        </div>

        {pendingApproval && onApproveAttention && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-accent-line/60 bg-accent-soft/60 px-2.5 py-2">
            <span className="min-w-0 flex-1 text-xs font-medium text-ink">
              {pendingApproval.title}
            </span>
            <button
              type="button"
              onClick={() => onApproveAttention(pendingApproval)}
              className="cute-button h-8 px-2.5 text-xs"
            >
              Approve diff
            </button>
          </div>
        )}

        <div className="flex items-center gap-2">
          <label className="relative min-w-0 flex-1">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-ink-3" aria-hidden />
            <input
              type="search"
              value={filter}
              onChange={(event) => setFilter(event.target.value)}
              placeholder="Filter diff files…"
              aria-label="Filter diff files"
              className="field h-8 pl-8 text-xs"
            />
          </label>
          <button
            type="button"
            onClick={toggleAll}
            className="outline-button h-8 shrink-0 px-2.5 text-xs"
          >
            {allCollapsed ? 'Expand all' : 'Collapse all'}
          </button>
        </div>
      </div>

      {visibleFiles.length === 0 ? (
        <div className="inset px-3 py-4 text-center text-xs text-ink-3">
          No diff files match “{filter.trim()}”.
        </div>
      ) : (
        <div className="space-y-2">
          {visibleFiles.map((file) => (
            <DiffFileCard
              key={file.path}
              file={file}
              expanded={!collapsed[file.path]}
              onToggle={() => toggleFile(file.path)}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function FilesTabPanel({
  thread,
  latestCheckpoint,
  touchedFiles,
}: {
  thread?: WorkspaceInspectorThread | null;
  latestCheckpoint: TurnCheckpoint | null;
  touchedFiles: TouchedFileEntry[];
}) {
  const [query, setQuery] = useState('');
  const [selectedPath, setSelectedPath] = useState<string | null>(null);

  const filtered = useMemo(() => {
    const term = query.trim().toLowerCase();
    if (!term) return touchedFiles;
    return touchedFiles.filter((entry) => entry.path.toLowerCase().includes(term));
  }, [query, touchedFiles]);

  const activeEntry = useMemo(() => {
    if (filtered.length === 0) return null;
    return filtered.find((entry) => entry.path === selectedPath) ?? filtered[0];
  }, [filtered, selectedPath]);

  const branch = thread?.git_branch ?? thread?.worktree_branch ?? 'Not reported';
  const headSha = thread?.git_head_sha ?? latestCheckpoint?.tree_sha ?? latestCheckpoint?.base_sha ?? null;
  const headLabel = thread?.git_head_sha
    ? 'git_head_sha'
    : latestCheckpoint?.tree_sha
      ? 'Latest checkpoint tree'
      : latestCheckpoint?.base_sha
        ? 'Latest checkpoint base'
        : 'Head SHA';

  return (
    <div className="space-y-3 p-3">
      <section className="card bg-surface/90 p-3" aria-label="Workspace metadata">
        <div className="mb-2 flex items-center gap-1.5 text-xs font-semibold text-ink">
          <FolderGit2 className="size-3.5 text-accent" aria-hidden />
          Workspace context
        </div>
        <dl className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <MetadataRow label="Repo path" value={thread?.repo_path || 'Not reported'} />
          <MetadataRow label="Worktree path" value={thread?.worktree_path || 'Shared workspace'} />
          <MetadataRow label="Branch" value={branch} />
          <MetadataRow label={headLabel} value={shortSha(headSha)} />
        </dl>
      </section>

      {touchedFiles.length === 0 ? (
        <EmptyState title="No touched files yet" mascot="curious" mood="IDLE">
          Touched files from checkpoints, diffs, and delegated worker target paths will appear here automatically.
        </EmptyState>
      ) : (
        <>
          <label className="relative block">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-ink-3" aria-hidden />
            <input
              type="search"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder="Search touched files…"
              aria-label="Search touched files"
              className="field h-9 pl-8 text-xs"
            />
          </label>

          {filtered.length === 0 ? (
            <div className="inset px-3 py-4 text-center text-xs text-ink-3">
              No files match “{query.trim()}”.
            </div>
          ) : (
            <div className="space-y-2.5">
              <ul className="inset divide-y divide-line overflow-hidden bg-surface/90" aria-label="Touched files">
                {filtered.map((entry) => {
                  const selected = activeEntry?.path === entry.path;
                  return (
                    <li key={entry.path}>
                      <button
                        type="button"
                        aria-pressed={selected}
                        onClick={() => setSelectedPath(entry.path)}
                        className={cx(
                          'flex min-h-10 w-full min-w-0 items-center gap-2 px-3 py-2 text-left text-xs transition-colors',
                          selected ? 'bg-accent-soft/80 text-ink' : 'hover:bg-hover/70 text-ink-2',
                        )}
                      >
                        <FileCode2 className={cx('size-3.5 shrink-0', selected ? 'text-accent' : 'text-ink-3')} aria-hidden />
                        <span className="min-w-0 flex-1 truncate font-mono text-[11.5px]" title={entry.path}>
                          {entry.path}
                        </span>
                        <span className="flex shrink-0 items-center gap-1">
                          {entry.sources.map((source) => (
                            <span key={source} className="chip text-[10px]">
                              {source}
                            </span>
                          ))}
                          {entry.additions !== null && entry.deletions !== null && (
                            <span className="font-mono text-[10.5px] font-semibold tabular-nums">
                              <span className="text-good">+{entry.additions}</span>
                              <span className="mx-0.5 text-ink-3">/</span>
                              <span className="text-bad">-{entry.deletions}</span>
                            </span>
                          )}
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>

              {activeEntry && (
                <section className="card overflow-hidden bg-surface/90" aria-label="Selected file excerpt">
                  <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line bg-sunken/70 px-3 py-2">
                    <span className="min-w-0 truncate font-mono text-[11.5px] font-semibold text-ink" title={activeEntry.path}>
                      {activeEntry.path}
                    </span>
                    {activeEntry.status && (
                      <span className="chip" data-tone={FILE_STATUS_TONE[activeEntry.status]}>
                        {activeEntry.status}
                      </span>
                    )}
                  </div>
                  {activeEntry.diffFile ? (
                    <DiffLinesBlock file={activeEntry.diffFile} />
                  ) : (
                    <p className="px-3 py-3 text-xs text-ink-3">
                      Tracked via {activeEntry.sources.join(', ')}, with no inline diff excerpt captured yet.
                    </p>
                  )}
                </section>
              )}
            </div>
          )}
        </>
      )}
    </div>
  );
}

function ChecksTabPanel({
  checkpoints,
  delegatedTasks,
  attentionItems,
  onApproveAttention,
}: {
  checkpoints: TurnCheckpoint[];
  delegatedTasks: DelegatedTask[];
  attentionItems: AttentionItem[];
  onApproveAttention?: (item: AttentionItem) => void;
}) {
  const openAttention = useMemo(
    () => attentionItems.filter((item) => !item.resolved_at),
    [attentionItems],
  );
  const orderedCheckpoints = useMemo(
    () => [...checkpoints].sort((a, b) => b.turn_seq - a.turn_seq || Date.parse(b.created_at) - Date.parse(a.created_at)),
    [checkpoints],
  );
  const verificationOutputs = useMemo(
    () => extractVerificationOutputs(delegatedTasks, attentionItems),
    [delegatedTasks, attentionItems],
  );

  if (
    openAttention.length === 0
    && delegatedTasks.length === 0
    && orderedCheckpoints.length === 0
    && verificationOutputs.length === 0
  ) {
    return (
      <div className="p-3">
        <EmptyState title="All quiet on the water" mascot="cozy" mood="IDLE">
          Delegated workers, turn checkpoints, and verification command logs will bubble up here as work begins.
        </EmptyState>
      </div>
    );
  }

  return (
    <div className="space-y-4 p-3">
      {openAttention.length > 0 && (
        <section className="space-y-2" aria-label="Pending approvals">
          <h3 className="eyebrow">Needs your tap ({openAttention.length})</h3>
          <div className="space-y-2">
            {openAttention.map((item) => (
              <article key={item.id} className="card space-y-2 bg-surface/90 p-3">
                <div className="flex flex-wrap items-start justify-between gap-2">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="chip" data-tone="warn">{sentenceCase(item.kind)}</span>
                      <span className="text-[12.5px] font-semibold text-ink">{item.title}</span>
                    </div>
                    <p className="mt-1 text-xs leading-relaxed text-ink-2 break-words">{item.summary}</p>
                  </div>
                  {onApproveAttention && (item.kind === 'DIFF_APPROVAL' || item.kind === 'COMMAND_APPROVAL') && (
                    <button
                      type="button"
                      onClick={() => onApproveAttention(item)}
                      className="cute-button h-8 shrink-0 px-2.5 text-xs"
                    >
                      Approve
                    </button>
                  )}
                </div>
              </article>
            ))}
          </div>
        </section>
      )}

      <section className="space-y-2" aria-label="Delegated tasks">
        <div className="flex items-center justify-between gap-2">
          <h3 className="eyebrow">Delegated workers</h3>
          <span className="chip tabular-nums">{delegatedTasks.length}</span>
        </div>
        {delegatedTasks.length === 0 ? (
          <p className="inset px-3 py-3 text-xs text-ink-3">No delegated workers for this thread yet.</p>
        ) : (
          <div className="space-y-2">
            {delegatedTasks.map((task) => {
              const color = providerColor(task.provider);
              return (
                <article key={task.id} className="card space-y-2 bg-surface/90 p-3">
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span
                          className="size-2 shrink-0 rounded-full"
                          style={{ background: color }}
                          aria-hidden
                        />
                        <span className="text-[12.5px] font-semibold text-ink break-words">{task.title}</span>
                      </div>
                      <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[11px] text-ink-3">
                        <span>{task.provider ?? 'Provider not reported'}</span>
                        {task.model && <code className="delegation-model">{task.model}</code>}
                        <span>{sentenceCase(task.role)}</span>
                        <span>{sentenceCase(task.isolation)}</span>
                      </div>
                    </div>
                    <span className="chip shrink-0" data-tone={workStateTone(task.work_state)}>
                      {sentenceCase(task.work_state)}
                    </span>
                  </div>

                  {task.target_paths.length > 0 && (
                    <div className="flex flex-wrap gap-1">
                      {task.target_paths.map((path) => (
                        <code key={path} className="delegation-path">{path}</code>
                      ))}
                    </div>
                  )}

                  {task.summary && (
                    <p className="rounded-lg bg-good-soft/80 px-2.5 py-2 text-xs leading-relaxed text-ink break-words">
                      {task.summary}
                    </p>
                  )}
                </article>
              );
            })}
          </div>
        )}
      </section>

      <section className="space-y-2" aria-label="Checkpoints timeline">
        <div className="flex items-center justify-between gap-2">
          <h3 className="eyebrow flex items-center gap-1.5">
            <History className="size-3.5 text-accent" aria-hidden />
            Checkpoints
          </h3>
          <span className="chip tabular-nums">{orderedCheckpoints.length}</span>
        </div>
        {orderedCheckpoints.length === 0 ? (
          <p className="inset px-3 py-3 text-xs text-ink-3">No checkpoints recorded yet.</p>
        ) : (
          <ol className="space-y-2">
            {orderedCheckpoints.map((checkpoint) => (
              <li key={checkpoint.id} className="inset bg-surface/90 p-2.5">
                <div className="flex flex-wrap items-center justify-between gap-1.5">
                  <span className="flex items-center gap-1.5 text-xs font-semibold text-ink tabular-nums">
                    <GitCommitHorizontal className="size-3.5 text-accent" aria-hidden />
                    Turn {checkpoint.turn_seq}
                  </span>
                  {checkpoint.verify_passed === true && (
                    <span className="chip" data-tone="good">
                      <CheckCircle2 className="size-3" aria-hidden /> verified
                    </span>
                  )}
                  {checkpoint.verify_passed === false && (
                    <span className="chip" data-tone="bad">
                      <XCircle className="size-3" aria-hidden /> failed
                    </span>
                  )}
                  {checkpoint.verify_passed === null && (
                    <span className="chip">
                      <Clock3 className="size-3" aria-hidden /> unverified
                    </span>
                  )}
                </div>
                <div className="mt-1 flex flex-wrap gap-x-2.5 gap-y-1 text-[11px] text-ink-3 tabular-nums">
                  <span>{checkpoint.changed_files.length} changed file{checkpoint.changed_files.length === 1 ? '' : 's'}</span>
                  <span>{timeAgo(checkpoint.created_at)}</span>
                  {checkpoint.base_sha && <span className="font-mono">base {shortSha(checkpoint.base_sha)}</span>}
                  {checkpoint.tree_sha && <span className="font-mono">tree {shortSha(checkpoint.tree_sha)}</span>}
                </div>
                {checkpoint.git_checkpoint_ref && (
                  <code className="mt-1.5 block rounded-md bg-sunken px-2 py-1 font-mono text-[10.5px] text-ink-3 [overflow-wrap:anywhere]">
                    {checkpoint.git_checkpoint_ref}
                  </code>
                )}
              </li>
            ))}
          </ol>
        )}
      </section>

      {verificationOutputs.length > 0 && (
        <section className="space-y-2" aria-label="Verification output">
          <h3 className="eyebrow flex items-center gap-1.5">
            <Terminal className="size-3.5 text-accent" aria-hidden />
            Verification output
          </h3>
          <div className="space-y-2">
            {verificationOutputs.map((entry) => (
              <div key={entry.id} className="terminal">
                <div className="terminal-bar">
                  <span className="min-w-0 flex-1 truncate">{entry.label}</span>
                  {entry.status && <span className="shrink-0 opacity-80">{sentenceCase(entry.status)}</span>}
                </div>
                <pre className="terminal-body">{entry.output}</pre>
              </div>
            ))}
          </div>
        </section>
      )}
    </div>
  );
}

/**
 * Right split Workspace Inspector panel inspired by T3 Code and crafted in OpenSUI's
 * warm frosted water-glass tactile aesthetic.
 * Docked as a right column on desktop and presented as a slide-over drawer on mobile.
 */
export function WorkspaceInspectorPane({
  open,
  onClose,
  thread,
  checkpoints,
  delegatedTasks,
  attentionItems,
  onOpenPrGuide,
  onApproveAttention,
  initialTab = 'diff',
}: WorkspaceInspectorPaneProps) {
  const [activeTab, setActiveTab] = useState<WorkspaceInspectorTab>(initialTab);
  const tabRefs = useRef<Partial<Record<WorkspaceInspectorTab, HTMLButtonElement | null>>>({});
  const focusTimerRef = useRef<number | null>(null);

  useEffect(() => {
    setActiveTab(initialTab);
  }, [initialTab]);

  useEffect(() => {
    return () => {
      if (focusTimerRef.current !== null) {
        window.clearTimeout(focusTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.key !== 'Escape') return;
      event.preventDefault();
      onClose();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [open, onClose]);

  const diffSource = useMemo(
    () => selectActiveDiffSource(checkpoints, attentionItems),
    [checkpoints, attentionItems],
  );

  const touchedFiles = useMemo(
    () => extractTouchedFiles(diffSource?.files ?? [], checkpoints, delegatedTasks),
    [diffSource, checkpoints, delegatedTasks],
  );

  const latestCheckpoint = useMemo(() => {
    if (checkpoints.length === 0) return null;
    return [...checkpoints].sort(
      (a, b) => b.turn_seq - a.turn_seq || Date.parse(b.created_at) - Date.parse(a.created_at),
    )[0];
  }, [checkpoints]);

  if (!open) return null;

  const selectTab = (next: WorkspaceInspectorTab, focus = false) => {
    setActiveTab(next);
    void triggerHaptic('light');
    if (focus) {
      if (focusTimerRef.current !== null) {
        window.clearTimeout(focusTimerRef.current);
      }
      focusTimerRef.current = window.setTimeout(() => {
        focusTimerRef.current = null;
        tabRefs.current[next]?.focus();
      }, 0);
    }
  };

  const activeBranch = thread?.git_branch ?? thread?.worktree_branch ?? null;
  const openAttentionCount = attentionItems.filter((item) => !item.resolved_at).length;

  const tabMeta: Array<{ id: WorkspaceInspectorTab; label: string; count: number }> = [
    { id: 'diff', label: 'Diff', count: diffSource?.files.length ?? 0 },
    { id: 'files', label: 'Files', count: touchedFiles.length },
    { id: 'checks', label: 'Checks', count: delegatedTasks.length + checkpoints.length + openAttentionCount },
  ];

  return (
    <>
      <button
        type="button"
        aria-label="Close workspace inspector backdrop"
        onClick={onClose}
        className="fixed inset-0 z-40 border-0 bg-slate-950/35 p-0 backdrop-blur-[2px] md:hidden"
      />
      <aside
        aria-label="Workspace inspector"
        className={cx(
          'fixed inset-y-0 right-0 z-50 flex w-full max-w-[420px] flex-col border-l border-line',
          'pt-[env(safe-area-inset-top)] pr-[env(safe-area-inset-right)] pb-[env(safe-area-inset-bottom)]',
          'bg-surface/92 text-ink shadow-pop backdrop-blur-md',
          'md:static md:z-auto md:h-full md:w-[400px] md:max-w-none md:shrink-0 md:p-0 md:shadow-none lg:w-[460px]',
        )}
      >
        <header className="flex flex-col gap-2 border-b border-line bg-surface/75 px-3 py-2.5 backdrop-blur-sm">
          <div className="flex items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-2">
              <span className="grid size-7 shrink-0 place-items-center rounded-lg bg-accent-soft text-accent">
                <Layers className="size-4" aria-hidden />
              </span>
              <div className="min-w-0">
                <h2 className="truncate text-[13.5px] font-semibold tracking-[-0.01em] text-ink">
                  Workspace Inspector
                </h2>
                {activeBranch && (
                  <div className="flex items-center gap-1 font-mono text-[10.5px] text-ink-3">
                    <GitBranch className="size-3 shrink-0" aria-hidden />
                    <span className="truncate" title={activeBranch}>{activeBranch}</span>
                  </div>
                )}
              </div>
            </div>
            <button
              type="button"
              onClick={onClose}
              aria-label="Close workspace inspector"
              className="ghost-button size-8 shrink-0 max-md:size-10"
            >
              <X className="size-4" aria-hidden />
            </button>
          </div>

          <div
            role="tablist"
            aria-label="Workspace inspector views"
            className="segmented w-full"
          >
            {tabMeta.map((tab) => {
              const selected = activeTab === tab.id;
              return (
                <button
                  key={tab.id}
                  ref={(node) => {
                    tabRefs.current[tab.id] = node;
                  }}
                  id={`inspector-tab-${tab.id}`}
                  role="tab"
                  type="button"
                  aria-selected={selected}
                  aria-controls={`inspector-panel-${tab.id}`}
                  tabIndex={selected ? 0 : -1}
                  onClick={() => selectTab(tab.id)}
                  onKeyDown={(event) => {
                    handleHorizontalTabKeys(event, TAB_ORDER, activeTab, (next) => selectTab(next, true));
                  }}
                  className="flex-1"
                >
                  <span>{tab.label}</span>
                  {tab.count > 0 && (
                    <span className="rounded-full bg-sunken px-1.5 py-0.5 font-mono text-[10px] leading-none text-ink-2 tabular-nums">
                      {tab.count}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        </header>

        <div className="chat-scroll min-h-0 flex-1 overflow-y-auto">
          <div
            id="inspector-panel-diff"
            role="tabpanel"
            aria-labelledby="inspector-tab-diff"
            hidden={activeTab !== 'diff'}
          >
            {activeTab === 'diff' && (
              <DiffTabPanel
                diffSource={diffSource}
                onOpenPrGuide={onOpenPrGuide}
                onApproveAttention={onApproveAttention}
              />
            )}
          </div>

          <div
            id="inspector-panel-files"
            role="tabpanel"
            aria-labelledby="inspector-tab-files"
            hidden={activeTab !== 'files'}
          >
            {activeTab === 'files' && (
              <FilesTabPanel
                thread={thread}
                latestCheckpoint={latestCheckpoint}
                touchedFiles={touchedFiles}
              />
            )}
          </div>

          <div
            id="inspector-panel-checks"
            role="tabpanel"
            aria-labelledby="inspector-tab-checks"
            hidden={activeTab !== 'checks'}
          >
            {activeTab === 'checks' && (
              <ChecksTabPanel
                checkpoints={checkpoints}
                delegatedTasks={delegatedTasks}
                attentionItems={attentionItems}
                onApproveAttention={onApproveAttention}
              />
            )}
          </div>
        </div>
      </aside>
    </>
  );
}
