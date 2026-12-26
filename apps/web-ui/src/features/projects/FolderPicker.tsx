import { useCallback, useEffect, useRef, useState } from 'react';
import { ArrowLeft, ArrowUp, ChevronRight, CornerLeftUp, Folder, FolderPlus, GitBranch, Home, Link2, Loader2, RefreshCw, Search, X } from 'lucide-react';
import { cx } from '../../lib/utils';
import type { BrowseDirResponse, DirEntryInfo, ProjectCandidate } from '../../types/protocol';
import { describeFsError, useFsOperations } from './fs-operations';

export interface PickedFolder {
  path: string;
  displayPath: string;
  name: string;
  isGitRepo: boolean;
  gitBranch: string | null;
  home: string | null;
  hostLabel: string;
}

function folderName(path: string): string {
  return path.split(/[\\/]+/).filter(Boolean).pop() ?? path;
}

function pathSeparator(path: string): '/' | '\\' {
  return /^[A-Za-z]:\\|^\\\\/.test(path) ? '\\' : '/';
}

function joinDisplay(displayPath: string, name: string): string {
  const separator = displayPath.includes('\\') && !displayPath.includes('/') ? '\\' : '/';
  return `${displayPath.replace(/[\\/]+$/, '')}${separator}${name}`;
}

function entryToPick(entry: DirEntryInfo, current: BrowseDirResponse): PickedFolder {
  return {
    path: entry.path,
    displayPath: joinDisplay(current.display_path, entry.name),
    name: entry.name,
    isGitRepo: entry.is_git_repo,
    gitBranch: entry.git_branch,
    home: current.home,
    hostLabel: current.host_label,
  };
}

function currentToPick(current: BrowseDirResponse): PickedFolder {
  const name = folderName(current.path);
  return {
    path: current.path,
    displayPath: current.display_path,
    name,
    isGitRepo: current.is_git_repo,
    gitBranch: current.git_branch,
    home: current.home,
    hostLabel: current.host_label,
  };
}

interface Crumb {
  name: string;
  path: string;
  label?: string;
}

/**
 * Breadcrumb segments for the folder being shown. Folders inside the daemon user's home start at
 * "~" so real paths stay short; other folders start at the filesystem (or drive) root.
 */
export function breadcrumbs(path: string, home: string | null = null): Crumb[] {
  const separator = pathSeparator(path);
  const trim = (value: string) => (value.length <= 1 || /^[A-Za-z]:\\$/.test(value) ? value : value.replace(/[\\/]+$/, ''));
  const cleanPath = trim(path);
  const cleanHome = home ? trim(home) : null;
  const sameText = (a: string, b: string) => (separator === '\\' ? a.toLowerCase() === b.toLowerCase() : a === b);
  if (cleanHome && cleanHome.length > 1) {
    const prefix = cleanHome + separator;
    if (sameText(cleanPath, cleanHome) || sameText(cleanPath.slice(0, prefix.length), prefix)) {
      const rest = cleanPath.slice(cleanHome.length).split(/[\\/]+/).filter(Boolean);
      return [
        { name: '~', path: cleanHome, label: 'Home folder' },
        ...rest.map((name, index) => ({ name, path: [cleanHome, ...rest.slice(0, index + 1)].join(separator) })),
      ];
    }
  }
  if (separator === '\\') {
    const root = /^([A-Za-z]:\\|\\\\[^\\]+\\[^\\]+\\?)/.exec(cleanPath)?.[1] ?? '';
    const rootPath = root && !root.endsWith('\\') ? `${root}\\` : root;
    const parts = cleanPath.slice(root.length).split('\\').filter(Boolean);
    return [
      { name: rootPath || '\\', path: rootPath || '\\', label: 'Drive root' },
      ...parts.map((name, index) => ({ name, path: `${rootPath}${parts.slice(0, index + 1).join('\\')}` })),
    ];
  }
  const parts = cleanPath.split('/').filter(Boolean);
  return [
    { name: '/', path: '/', label: 'Filesystem root' },
    ...parts.map((name, index) => ({ name, path: `/${parts.slice(0, index + 1).join('/')}` })),
  ];
}

function permissionHint(path: string, error: string): string | null {
  if (!/permission denied/i.test(error)) return null;
  return /\/(Documents|Desktop|Downloads)(\/|$)/.test(path)
    ? 'On macOS, the terminal or daemon app may need Files and Folders access in System Settings.'
    : null;
}

/** Daemon-side (or linked-machine) folder browser used by Add project and Droplet Studio. */
export function FolderPicker({
  initialPath,
  onPick,
  onCancel,
  compact = false,
  environmentId = null,
  environmentLabel = null,
}: {
  initialPath?: string | null;
  onPick: (folder: PickedFolder) => void;
  onCancel?: () => void;
  compact?: boolean;
  environmentId?: string | null;
  environmentLabel?: string | null;
}) {
  const remoteEnvId = environmentId?.trim() || null;
  const fs = useFsOperations(remoteEnvId);
  const [current, setCurrent] = useState<BrowseDirResponse | null>(null);
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [showHidden, setShowHidden] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [typedPath, setTypedPath] = useState(initialPath ?? '');
  // Mirrors the path field so a finishing browse can tell whether the person typed meanwhile.
  const typedPathRef = useRef(typedPath);
  typedPathRef.current = typedPath;
  const [mkdirOpen, setMkdirOpen] = useState(false);
  const [mkdirName, setMkdirName] = useState('');
  const [mkdirError, setMkdirError] = useState<string | null>(null);
  const [mkdirBusy, setMkdirBusy] = useState(false);
  const [pickBusy, setPickBusy] = useState(false);
  const [focusIndex, setFocusIndex] = useState(-1);
  const [detectedRepos, setDetectedRepos] = useState<ProjectCandidate[]>([]);
  const [detectedHost, setDetectedHost] = useState('');
  const requestRef = useRef(0);
  // Bumped when the picker starts navigating or unmounts, so a pick resolving late is dropped.
  const pickGenerationRef = useRef(0);
  const discoverRef = useRef(0);
  const listRef = useRef<HTMLDivElement>(null);
  const crumbsRef = useRef<HTMLDivElement>(null);

  const browse = useCallback(async (path?: string | null, hidden = showHidden) => {
    const request = ++requestRef.current;
    pickGenerationRef.current += 1;
    setPickBusy(false);
    const typedAtStart = typedPathRef.current;
    setLoading(true);
    setError(null);
    try {
      const result = await fs.browseDir({ path: path ?? undefined, show_hidden: hidden });
      if (request !== requestRef.current) return;
      setCurrent(result);
      // Show where we landed, unless the person started typing another path meanwhile.
      setTypedPath((typed) => (typed === typedAtStart ? result.display_path : typed));
      setSelectedPath(null);
      setFocusIndex(-1);
      setMkdirError(null);
    } catch (browseError) {
      if (request !== requestRef.current) return;
      setError(describeFsError(browseError));
    } finally {
      if (request === requestRef.current) setLoading(false);
    }
  }, [fs, showHidden]);

  useEffect(() => {
    setCurrent(null);
    setSelectedPath(null);
    setFocusIndex(-1);
    typedPathRef.current = initialPath ?? '';
    setTypedPath(initialPath ?? '');
    setShowHidden(false);
    setDetectedRepos([]);
    setDetectedHost('');
    setMkdirOpen(false);
    setMkdirError(null);
    void browse(initialPath ?? undefined, false);
    // Reset cleanly when remoteEnvId changes; later typed paths navigate explicitly.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [remoteEnvId]);

  useEffect(() => {
    const generation = ++discoverRef.current;
    void fs
      .discoverProjects()
      .then((result) => {
        if (generation !== discoverRef.current) return;
        setDetectedRepos(result.candidates.slice(0, 8));
        setDetectedHost(result.host_label);
      })
      .catch(() => {
        if (generation !== discoverRef.current) return;
        setDetectedRepos([]);
        setDetectedHost('');
      });
    return () => {
      discoverRef.current += 1;
    };
  }, [fs]);

  useEffect(() => {
    // Long paths scroll inside the bar; keep the folder being shown in view.
    const bar = crumbsRef.current;
    if (bar) bar.scrollLeft = bar.scrollWidth;
  }, [current?.path]);

  const entries = current?.entries ?? [];
  const selectedEntry = entries.find((entry) => entry.path === selectedPath) ?? null;
  const selectedPick = current ? (selectedEntry ? entryToPick(selectedEntry, current) : currentToPick(current)) : null;
  const pathHint = permissionHint(typedPath || current?.path || '', error ?? '');

  const openEntry = useCallback((entry: DirEntryInfo) => {
    setMkdirOpen(false);
    void browse(entry.path);
  }, [browse]);

  useEffect(() => () => { pickGenerationRef.current += 1; }, []);

  const pickSelected = useCallback(async () => {
    if (!selectedPick) return;
    if (!selectedEntry) {
      onPick(selectedPick);
      return;
    }
    const generation = ++pickGenerationRef.current;
    setPickBusy(true);
    try {
      // Entries carry the path as displayed in their parent. Browsing the entry first lets the
      // daemon resolve symlinks and normalize separators so projects always store canonical paths.
      const result = await fs.browseDir({ path: selectedEntry.path });
      if (generation !== pickGenerationRef.current) return;
      onPick(currentToPick(result));
    } catch (pickError) {
      if (generation !== pickGenerationRef.current) return;
      setError(describeFsError(pickError));
    } finally {
      if (generation === pickGenerationRef.current) setPickBusy(false);
    }
  }, [fs, onPick, selectedEntry, selectedPick]);

  const toggleHidden = useCallback(() => {
    const next = !showHidden;
    setShowHidden(next);
    if (current) void browse(current.path, next);
  }, [browse, current, showHidden]);

  const createFolder = useCallback(async () => {
    if (!current || !mkdirName.trim()) return;
    setMkdirBusy(true);
    setMkdirError(null);
    try {
      const made = await fs.makeDirectory({ parent: current.path, name: mkdirName.trim() });
      await browse(current.path);
      setSelectedPath(made.path);
      setMkdirName('');
      setMkdirOpen(false);
    } catch (mkdirFailure) {
      setMkdirError(describeFsError(mkdirFailure));
    } finally {
      setMkdirBusy(false);
    }
  }, [browse, current, fs, mkdirName]);

  const moveFocus = useCallback((delta: 1 | -1) => {
    if (!entries.length) return;
    setFocusIndex((index) => {
      const next = index < 0 ? (delta === 1 ? 0 : entries.length - 1) : (index + delta + entries.length) % entries.length;
      window.setTimeout(() => listRef.current?.querySelector<HTMLElement>(`[data-folder-index="${next}"]`)?.focus(), 0);
      return next;
    });
  }, [entries.length]);

  const onListKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      moveFocus(1);
    } else if (event.key === 'ArrowUp' && event.altKey) {
      event.preventDefault();
      if (current?.parent) void browse(current.parent);
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      moveFocus(-1);
    } else if (event.key === 'Backspace' || event.key === 'ArrowLeft') {
      if ((event.target as HTMLElement).tagName !== 'INPUT') {
        event.preventDefault();
        if (current?.parent) void browse(current.parent);
      }
    }
  };

  const submitTyped = () => {
    if (!typedPath.trim()) return;
    void browse(typedPath.trim());
  };

  return (
    <div className="grid min-h-0 min-w-0 grid-cols-[minmax(0,1fr)] gap-3" onKeyDown={onListKeyDown}>
      {remoteEnvId && (
        <div className="flex items-center gap-1.5 rounded-lg bg-accent-soft px-2.5 py-1.5 text-xs font-medium text-accent" data-testid="folder-picker-remote-badge">
          <Link2 className="size-3.5 shrink-0" aria-hidden />
          <span>Browsing {environmentLabel || remoteEnvId}</span>
        </div>
      )}
      <div className="flex min-w-0 flex-wrap items-center gap-1.5">
        {onCancel && <button type="button" onClick={onCancel} className="ghost-button h-9 px-2 text-xs max-md:min-h-11"><ArrowLeft className="size-4" /> Back</button>}
        <button type="button" onClick={() => current?.parent && void browse(current.parent)} disabled={!current?.parent || loading} className="outline-button h-9 px-2.5 text-xs max-md:min-h-11" aria-label="Go up one folder"><ArrowUp className="size-4" /> Up</button>
        <button type="button" onClick={() => void browse(current?.home ?? undefined)} disabled={loading} className="outline-button h-9 px-2.5 text-xs max-md:min-h-11" aria-label="Go to home folder"><Home className="size-4" /> Home</button>
        <div ref={crumbsRef} className="min-w-0 flex-1 basis-48 overflow-x-auto rounded-lg border border-line bg-sunken px-2 py-1.5" aria-label="Current folder path">
          <div className="flex min-w-max items-center gap-1 text-xs">
            {current && breadcrumbs(current.path, current.home).map((part, index, all) => (
              <span key={part.path} className="flex items-center gap-1">
                {index > 0 && <ChevronRight className="size-3 shrink-0 text-ink-3" aria-hidden />}
                <button type="button" onClick={() => void browse(part.path)} aria-label={part.label} className={cx('inline-flex shrink-0 items-center justify-center rounded px-1 py-0.5 font-mono hover:bg-hover focus-visible:outline-2 focus-visible:outline-accent max-md:min-h-11 max-md:min-w-11 max-md:px-2', index === all.length - 1 ? 'font-semibold text-ink' : 'text-ink-2')} aria-current={index === all.length - 1 ? 'location' : undefined}>{part.name}</button>
              </span>
            ))}
          </div>
        </div>
      </div>

      <label className="field-label">
        <span>Type or paste a path</span>
        <span className="flex gap-1.5">
          <input value={typedPath} onChange={(event) => setTypedPath(event.target.value)} onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); submitTyped(); } }} placeholder="~/projects/my-app" spellCheck={false} className="field h-10 min-w-0 flex-1 font-mono" aria-label="Type or paste a folder path" />
          <button type="button" onClick={submitTyped} disabled={loading || !typedPath.trim()} className="outline-button h-10 shrink-0 px-3 text-xs max-md:min-h-11"><Search className="size-3.5" /> Open</button>
        </span>
      </label>

      {detectedRepos.length > 0 && (
        <div className="min-w-0" aria-label="Detected repositories">
          <p className="mb-1.5 text-[11px] font-medium text-ink-3">Detected repos{detectedHost ? ` on ${detectedHost}` : ''}</p>
          <div className="flex flex-wrap gap-1.5">
            {detectedRepos.map((repo) => (
              <button
                key={repo.path}
                type="button"
                onClick={() => onPick({
                  path: repo.path,
                  displayPath: repo.display_path,
                  name: repo.name,
                  isGitRepo: true,
                  gitBranch: repo.git_branch,
                  home: current?.home ?? null,
                  hostLabel: detectedHost || current?.host_label || '',
                })}
                title={repo.display_path}
                className="inline-flex min-h-9 max-w-full items-center gap-1.5 rounded-full border border-line bg-surface px-2.5 py-1 text-xs font-medium text-ink transition-colors hover:border-accent-line hover:bg-accent-soft hover:text-accent focus-visible:outline-2 focus-visible:outline-accent max-md:min-h-11"
              >
                <GitBranch className="size-3 shrink-0 text-accent" aria-hidden />
                <span className="truncate">{repo.name}</span>
                {repo.git_branch && (
                  <span className="shrink-0 rounded-full bg-sunken px-1.5 py-0.5 font-mono text-[10px] text-ink-3">
                    {repo.git_branch}
                  </span>
                )}
              </button>
            ))}
          </div>
        </div>
      )}

      {current?.truncated && <p className="text-xs text-warn">Only the first 2,000 folders are shown.</p>}
      <div className="flex flex-nowrap items-center gap-1.5">
        <label className="flex min-h-9 min-w-0 flex-1 items-center gap-1.5 rounded-lg border border-line bg-surface px-2 text-xs whitespace-nowrap text-ink-2 max-md:min-h-11">
          <input type="checkbox" checked={showHidden} onChange={toggleHidden} className="size-4 shrink-0 accent-accent" />
          <span className="truncate">Show hidden folders</span>
        </label>
        <button type="button" onClick={() => current && void browse(current.path)} disabled={loading || !current} className="ghost-button h-9 shrink-0 px-2 text-xs whitespace-nowrap max-md:min-h-11"><RefreshCw className={cx('size-3.5', loading && 'animate-spin')} /> Refresh</button>
        <button type="button" onClick={() => { setMkdirOpen((open) => !open); setMkdirError(null); }} disabled={!current || Boolean(remoteEnvId)} title={remoteEnvId ? 'Creating folders on linked remote machines is disabled.' : undefined} aria-expanded={mkdirOpen} className="outline-button h-9 shrink-0 px-2 text-xs whitespace-nowrap max-md:min-h-11"><FolderPlus className="size-3.5" /> New folder</button>
      </div>

      {mkdirOpen && (
        <form className="rounded-xl border border-accent-line bg-accent-soft/45 p-3" onSubmit={(event) => { event.preventDefault(); void createFolder(); }}>
          <label className="field-label text-xs">New folder inside {current?.display_path}
            <input autoFocus value={mkdirName} onChange={(event) => setMkdirName(event.target.value)} placeholder="my-new-project" className="field mt-1 h-10" aria-label="New folder name" />
          </label>
          {mkdirError && <p role="alert" className="mt-1.5 text-xs text-bad">{mkdirError}</p>}
          <div className="mt-2 flex justify-end gap-1.5">
            <button type="button" onClick={() => setMkdirOpen(false)} className="ghost-button h-9 px-2.5 text-xs max-md:min-h-11"><X className="size-3.5" /> Cancel</button>
            <button type="submit" disabled={mkdirBusy || !mkdirName.trim()} className="cute-button h-9 px-3 text-xs max-md:min-h-11">{mkdirBusy ? <Loader2 className="size-3.5 animate-spin" /> : <FolderPlus className="size-3.5" />} Create folder</button>
          </div>
        </form>
      )}

      <div className={cx('chat-scroll min-h-36 overflow-y-auto rounded-xl border border-line bg-surface p-1.5', compact ? 'max-h-64' : 'max-h-[38dvh] md:max-h-80')}>
        <div className={cx(!loading && !error && entries.length > 0 ? 'grid grid-cols-[minmax(0,1fr)_auto] gap-1' : 'grid content-start gap-1')}>
          <div ref={listRef} role="listbox" aria-label="Folders" aria-busy={loading} className="grid min-w-0 content-start gap-1">
            {loading && Array.from({ length: 5 }, (_, index) => <div key={index} className="h-[3.25rem] animate-pulse rounded-lg bg-sunken" />)}
            {!loading && error && (
              <div role="alert" className="grid justify-items-center gap-1 px-4 py-7 text-center">
                <p className="text-sm font-medium text-bad">{error}</p>
                {pathHint && <p className="max-w-md text-xs text-ink-2">{pathHint}</p>}
                <button type="button" onClick={() => void browse(current?.path ?? initialPath ?? undefined)} className="outline-button mt-1 h-9 px-3 text-xs max-md:min-h-11">Try again</button>
              </div>
            )}
            {!loading && !error && entries.length === 0 && <p className="px-4 py-7 text-center text-sm text-ink-2">This folder has no visible sub-folders. You can use it as it is.</p>}
            {!loading && !error && entries.map((entry, index) => {
              const selected = selectedPath === entry.path;
              return (
                <button
                  key={entry.path}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  data-folder-index={index}
                  onClick={() => { setSelectedPath(entry.path); setFocusIndex(index); }}
                  onDoubleClick={() => openEntry(entry)}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter' || event.key === 'ArrowRight') {
                      event.preventDefault();
                      event.stopPropagation();
                      openEntry(entry);
                    }
                  }}
                  className={cx('flex h-[3.25rem] min-w-0 items-center gap-2.5 rounded-lg px-2.5 py-2 text-left transition-colors focus-visible:outline-2 focus-visible:outline-accent', selected ? 'bg-accent-soft ring-1 ring-accent-line ring-inset' : 'hover:bg-hover')}
                >
                  <Folder className={cx('size-4 shrink-0', selected ? 'text-accent' : 'text-ink-3')} />
                  <span className="min-w-0 flex-1">
                    <span className="flex min-w-0 items-center gap-1.5">
                      <span className="truncate text-[13px] font-medium text-ink">{entry.name}</span>
                      {entry.hidden && <span className="rounded-full bg-sunken px-1.5 py-0.5 text-[9.5px] text-ink-3">hidden</span>}
                      {entry.is_symlink && <span title="Symbolic link"><Link2 className="size-3.5 text-ink-3" /></span>}
                    </span>
                    {entry.is_git_repo ? (
                      <span className="mt-0.5 flex items-center gap-1 truncate text-[11px] text-ink-3"><GitBranch className="size-3 shrink-0" /> Git repo · {entry.git_branch ?? 'detached'}</span>
                    ) : <span className="mt-0.5 block truncate text-[11px] text-ink-3">Folder</span>}
                  </span>
                  {selected && <CornerLeftUp className="size-3.5 shrink-0 rotate-45 text-accent" />}
                </button>
              );
            })}
          </div>
          {!loading && !error && entries.length > 0 && (
            <div role="group" aria-label="Open subfolder actions" className="grid content-start gap-1">
              {entries.map((entry) => (
                <button
                  key={entry.path}
                  type="button"
                  onClick={() => openEntry(entry)}
                  aria-label={`Open ${entry.name}`}
                  title={`Open ${entry.name}`}
                  className="ghost-button grid h-[3.25rem] w-11 shrink-0 place-items-center rounded-lg text-ink-2 hover:bg-hover hover:text-ink focus-visible:outline-2 focus-visible:outline-accent"
                >
                  <ChevronRight className="size-4" />
                </button>
              ))}
            </div>
          )}
        </div>
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
        <p className="min-w-0 flex-1 truncate text-xs text-ink-2" title={selectedPick?.displayPath}>
          {selectedEntry ? `Selected ${selectedEntry.name}` : current ? `Use current folder ${current.display_path}` : 'Choose a folder'}
        </p>
        <button type="button" disabled={!selectedPick || loading || pickBusy || Boolean(error)} onClick={() => void pickSelected()} className="cute-button h-10 px-4 text-sm max-md:min-h-11">
          {pickBusy && <Loader2 className="size-4 animate-spin" />}
          Use “{selectedPick?.name ?? 'folder'}”
        </button>
      </div>
    </div>
  );
}
