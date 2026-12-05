import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { AlertTriangle, ArrowLeft, Bot, CheckCircle2, ChevronDown, Folder, FolderOpen, GitBranch, Loader2, Plus, RefreshCw, Search, X } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { useDropletOccluder } from '../../components/sui-droplet-3d';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { api, ApiError } from '../../lib/api';
import { slugify, timeAgo, cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { DiscoverProjectsResponse, ProjectCandidate, ProjectStartConfirmationMode, ProjectSummary } from '../../types/protocol';
import { FolderPicker, type PickedFolder } from './FolderPicker';
import { describeFsError, isFolderBrowsingUnsupported, useFsOperations } from './fs-operations';
import { parseListInput } from './project-line';

type Step = 'choose' | 'browse' | 'details' | 'done';

function looksLikePath(value: string): boolean {
  return /^(\/|~|\\|[A-Za-z]:[\\/])/.test(value.trim());
}

function trimTrailingSeparators(path: string): string {
  if (/^[A-Za-z]:[\\/]*$/.test(path)) return `${path.slice(0, 2)}\\`;
  return path.replace(/[\\/]+$/, '') || path;
}

function samePath(left: string, right: string): boolean {
  return trimTrailingSeparators(left.trim()) === trimTrailingSeparators(right.trim());
}

function uniqueSlug(base: string, projects: ProjectSummary[]): string {
  const root = slugify(base, 'project');
  const used = new Set(projects.map((project) => project.slug));
  if (!used.has(root)) return root;
  for (let index = 2; index < 500; index += 1) {
    const candidate = `${root}-${index}`;
    if (!used.has(candidate)) return candidate;
  }
  return `${root}-${Date.now().toString(36)}`;
}

function nextFreeSlugAfterConflict(takenSlug: string, projects: ProjectSummary[]): string {
  const taken = slugify(takenSlug, 'project');
  const used = new Set(projects.map((project) => project.slug));
  used.add(taken);
  const suffixed = /^(.*)-(\d+)$/.exec(taken);
  const stem = suffixed?.[1] || taken;
  let index = suffixed ? Number(suffixed[2]) + 1 : 2;
  while (used.has(`${stem}-${index}`) && index < 500) index += 1;
  return `${stem}-${index}`;
}

function folderFromPathPreview(path: string, displayPath: string, gitBranch: string | null, isGitRepo: boolean, hostLabel: string, home: string | null = null): PickedFolder {
  const clean = trimTrailingSeparators(path);
  return {
    path: clean,
    displayPath,
    name: clean.split(/[\\/]+/).filter(Boolean).pop() ?? clean,
    isGitRepo,
    gitBranch,
    home,
    hostLabel,
  };
}

function SkeletonRows({ label }: { label: string }) {
  return <div role="status" aria-label={label} className="grid gap-2">{[0, 1, 2].map((item) => <div key={item} className="h-14 animate-pulse rounded-xl bg-sunken" />)}</div>;
}

function ProjectFoundRow({ candidate, active, onOpen, onMove }: { candidate: ProjectCandidate; active: boolean; onOpen: () => void; onMove: (delta: 1 | -1) => void }) {
  return (
    <button
      type="button"
      role="option"
      aria-selected={active}
      onClick={onOpen}
      onKeyDown={(event) => {
        if (event.key === 'ArrowDown') {
          event.preventDefault();
          onMove(1);
        } else if (event.key === 'ArrowUp') {
          event.preventDefault();
          onMove(-1);
        }
      }}
      data-candidate-row
      className={cx('flex min-h-14 w-full items-center gap-3 rounded-xl border px-3 py-2 text-left transition-colors focus-visible:outline-2 focus-visible:outline-accent', active ? 'border-accent-line bg-accent-soft' : 'border-line bg-surface hover:border-line-strong hover:bg-hover')}
    >
      <span className="grid size-9 shrink-0 place-items-center rounded-xl bg-accent-soft text-accent"><FolderOpen className="size-4" /></span>
      <span className="min-w-0 flex-1">
        <span className="flex min-w-0 flex-wrap items-center gap-1.5">
          <span className="truncate text-[13.5px] font-semibold text-ink">{candidate.name}</span>
          {candidate.git_branch && <span className="inline-flex items-center gap-1 rounded-full bg-sunken px-2 py-0.5 text-[10.5px] text-ink-2"><GitBranch className="size-3" />{candidate.git_branch}</span>}
          {candidate.existing_project_id && <span className="rounded-full bg-good-soft px-2 py-0.5 text-[10.5px] font-semibold text-good">Added</span>}
        </span>
        <span className="mt-0.5 flex min-w-0 items-center gap-2 text-[11.5px] text-ink-3">
          <span className="truncate font-mono" title={candidate.display_path}>{candidate.display_path}</span>
          <span className="shrink-0">{timeAgo(candidate.last_activity_at)}</span>
        </span>
      </span>
    </button>
  );
}

export function AddProjectDialog() {
  const workspace = useWorkspace();
  const { state, closeAddProject, createProject, openProjectDetail, openStudio, selectAgent, createSideThread, setActiveView, retryPanel, notify } = workspace;
  const open = state.addProjectOpen;
  const fs = useFsOperations();
  const dialogRef = useRef<HTMLElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const slugRef = useRef<HTMLInputElement>(null);
  useDialogFocus(open, closeAddProject, dialogRef, searchRef);
  useDropletOccluder(dialogRef, open);

  const [step, setStep] = useState<Step>('choose');
  const [query, setQuery] = useState('');
  const [discovery, setDiscovery] = useState<DiscoverProjectsResponse | null>(null);
  const [discoveryLoading, setDiscoveryLoading] = useState(false);
  const [discoveryError, setDiscoveryError] = useState<string | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [pathStatus, setPathStatus] = useState<{ state: 'idle' | 'loading' | 'valid' | 'error'; text: string; folder?: PickedFolder }>({ state: 'idle', text: '' });
  const [activeCandidate, setActiveCandidate] = useState(0);
  const [folder, setFolder] = useState<PickedFolder | null>(null);
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [slug, setSlug] = useState('');
  const [slugTouched, setSlugTouched] = useState(false);
  const [slugError, setSlugError] = useState<string | null>(null);
  const [defaultBranch, setDefaultBranch] = useState('main');
  const [aliases, setAliases] = useState('');
  const [tags, setTags] = useState('');
  const [confirmationMode, setConfirmationMode] = useState<ProjectStartConfirmationMode>('always_confirm');
  const [moreOpen, setMoreOpen] = useState(false);
  const [folderError, setFolderError] = useState<string | null>(null);
  const [takenProjectId, setTakenProjectId] = useState<string | null>(null);
  const [homeConfirmed, setHomeConfirmed] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [createdProject, setCreatedProject] = useState<ProjectSummary | null>(null);
  const [existingDropletId, setExistingDropletId] = useState('');
  const candidateRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const discoveryGenerationRef = useRef(0);

  const reset = useCallback(() => {
    setStep('choose');
    setQuery('');
    setDiscovery(null);
    setDiscoveryLoading(false);
    setDiscoveryError(null);
    setUnsupported(false);
    setPathStatus({ state: 'idle', text: '' });
    setActiveCandidate(0);
    setFolder(null);
    setName('');
    setDescription('');
    setSlug('');
    setSlugTouched(false);
    setSlugError(null);
    setDefaultBranch('main');
    setAliases('');
    setTags('');
    setConfirmationMode('always_confirm');
    setMoreOpen(false);
    setFolderError(null);
    setTakenProjectId(null);
    setHomeConfirmed(false);
    setSubmitting(false);
    setCreatedProject(null);
    setExistingDropletId('');
  }, []);

  const scan = useCallback(async () => {
    const generation = ++discoveryGenerationRef.current;
    setDiscoveryLoading(true);
    setDiscoveryError(null);
    try {
      const result = await fs.discoverProjects();
      if (generation !== discoveryGenerationRef.current) return;
      setDiscovery(result);
      setUnsupported(false);
    } catch (error) {
      if (generation !== discoveryGenerationRef.current) return;
      if (isFolderBrowsingUnsupported(error)) {
        setUnsupported(true);
        setDiscovery(null);
      } else {
        setDiscoveryError(describeFsError(error));
      }
    } finally {
      if (generation === discoveryGenerationRef.current) setDiscoveryLoading(false);
    }
  }, [fs]);

  const scanRef = useRef(scan);
  scanRef.current = scan;
  useEffect(() => {
    if (!open) discoveryGenerationRef.current += 1;
  }, [open]);

  useEffect(() => {
    if (!open) return;
    reset();
    void scanRef.current();
    // Opening resets once. Later project-list updates (including the project just added) must not
    // recreate the filesystem seam and wipe the Details or Done step mid-flow.
  }, [open, reset]);

  const filteredCandidates = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const candidates = discovery?.candidates ?? [];
    if (!needle || looksLikePath(needle)) return candidates;
    return candidates.filter((candidate) => candidate.name.toLowerCase().includes(needle) || candidate.display_path.toLowerCase().includes(needle) || candidate.path.toLowerCase().includes(needle));
  }, [discovery, query]);

  useEffect(() => {
    setActiveCandidate(0);
  }, [filteredCandidates.length, query]);

  useEffect(() => {
    if (!open || step !== 'choose') return;
    const value = query.trim();
    if (!looksLikePath(value)) {
      setPathStatus({ state: 'idle', text: '' });
      return;
    }
    let cancelled = false;
    setPathStatus({ state: 'loading', text: 'Checking that folder…' });
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          if (!unsupported) {
            const result = await fs.browseDir({ path: value, show_hidden: true });
            if (cancelled) return;
            const picked = folderFromPathPreview(result.path, result.display_path, result.git_branch, result.is_git_repo, result.host_label, result.home);
            setPathStatus({ state: 'valid', text: result.is_git_repo ? `Git repo · ${result.git_branch ?? 'detached'}` : 'Folder', folder: picked });
          } else {
            const result = await api.validateDir(value);
            if (cancelled) return;
            if (!result.valid || !result.exists || !result.is_dir) throw new ApiError(result.message || "That folder doesn't exist on this computer.", 400);
            setPathStatus({ state: 'valid', text: result.is_git_repo ? `Git repo · ${result.git_branch ?? 'detached'}` : 'Folder', folder: folderFromPathPreview(result.canonical_path ?? value, result.canonical_path ?? value, result.git_branch, result.is_git_repo, "the daemon's computer") });
          }
        } catch (error) {
          if (!cancelled) {
            if (isFolderBrowsingUnsupported(error)) {
              setUnsupported(true);
              setPathStatus({ state: 'error', text: 'Folder browsing needs a newer daemon.' });
            } else setPathStatus({ state: 'error', text: describeFsError(error) });
          }
        }
      })();
    }, 250);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [fs, open, query, step, unsupported]);

  const chooseFolder = useCallback((picked: PickedFolder) => {
    setFolder(picked);
    setName(picked.name === '/' ? 'Project' : picked.name);
    setSlug(uniqueSlug(picked.name, state.projects));
    setSlugTouched(false);
    setSlugError(null);
    setDefaultBranch(picked.gitBranch || 'main');
    setFolderError(null);
    setTakenProjectId(null);
    setHomeConfirmed(false);
    setMoreOpen(false);
    setStep('details');
    window.setTimeout(() => nameRef.current?.focus(), 0);
  }, [state.projects]);

  const chooseCandidate = useCallback(async (candidate: ProjectCandidate) => {
    if (candidate.existing_project_id) {
      closeAddProject();
      openProjectDetail(candidate.existing_project_id);
      return;
    }
    try {
      const result = await fs.browseDir({ path: candidate.path, show_hidden: true });
      chooseFolder({
        path: result.path,
        displayPath: result.display_path,
        name: candidate.name,
        isGitRepo: result.is_git_repo,
        gitBranch: result.git_branch,
        home: result.home,
        hostLabel: result.host_label,
      });
    } catch {
      chooseFolder(folderFromPathPreview(candidate.path, candidate.display_path, candidate.git_branch, true, discovery?.host_label ?? "the daemon's computer"));
    }
  }, [chooseFolder, closeAddProject, discovery, fs, openProjectDetail]);

  const hostLabel = discovery?.host_label || folder?.hostLabel || "the daemon's computer";
  const existingProject = useMemo(() => {
    if (!folder) return null;
    if (takenProjectId) {
      const conflict = state.projects.find((project) => project.id === takenProjectId && !project.archived_at);
      if (conflict) return conflict;
    }
    return state.projects.find((project) => !project.archived_at && project.repo_path.trim() && samePath(project.repo_path, folder.path)) ?? null;
  }, [folder, state.projects, takenProjectId]);

  useEffect(() => {
    if (existingProject) setFolderError(null);
  }, [existingProject]);
  const isHomeFolder = Boolean(folder?.home && samePath(folder.path, folder.home));
  const activeDroplets = state.agents.filter((agent) => !agent.hidden_at && agent.status !== 'PAUSED');

  const moveCandidateFocus = (delta: 1 | -1) => {
    if (!filteredCandidates.length) return;
    const next = (activeCandidate + delta + filteredCandidates.length) % filteredCandidates.length;
    setActiveCandidate(next);
    window.setTimeout(() => candidateRefs.current[next]?.focus(), 0);
  };

  const submit = async () => {
    if (!folder) return;
    if (existingProject) {
      closeAddProject();
      openProjectDetail(existingProject.id);
      return;
    }
    if (!name.trim()) {
      setFolderError('Give the project a warm, recognizable name.');
      nameRef.current?.focus();
      return;
    }
    const cleanSlug = slug.trim() || uniqueSlug(name, state.projects);
    if (!/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(cleanSlug)) {
      setSlugError('Use lowercase letters, numbers, and single hyphens.');
      setMoreOpen(true);
      window.setTimeout(() => slugRef.current?.focus(), 0);
      return;
    }
    if (isHomeFolder && !homeConfirmed) {
      setHomeConfirmed(true);
      return;
    }
    setSubmitting(true);
    setFolderError(null);
    setSlugError(null);
    try {
      const project = await createProject({
        name: name.trim(),
        slug: cleanSlug,
        description: description.trim(),
        repo_path: folder.path,
        default_branch: defaultBranch.trim() || 'main',
        aliases: parseListInput(aliases),
        tags: parseListInput(tags),
        start_confirmation_mode: confirmationMode,
      });
      setCreatedProject(project);
      setStep('done');
    } catch (error) {
      if (error instanceof ApiError && error.status === 409 && error.code === 'project_path_taken') {
        void retryPanel('projects');
        setTakenProjectId(error.projectId);
        setFolderError(error.message || 'A project already uses this folder.');
      } else if (error instanceof ApiError && error.status === 409 && error.code === 'slug_taken') {
        const conflictSlug = error.slug || cleanSlug;
        setSlug(nextFreeSlugAfterConflict(conflictSlug, state.projects));
        setSlugTouched(true);
        setSlugError(error.message || 'That slug is already used by another project.');
        setMoreOpen(true);
        window.setTimeout(() => slugRef.current?.focus(), 0);
      } else {
        setFolderError(describeFsError(error));
      }
    } finally {
      setSubmitting(false);
    }
  };

  const summonHere = () => {
    if (!createdProject) return;
    closeAddProject();
    openStudio(null, { workspacePath: createdProject.repo_path, projectId: createdProject.id });
  };

  const openCreatedProject = () => {
    if (!createdProject) return;
    closeAddProject();
    openProjectDetail(createdProject.id);
  };

  const workWithExisting = async () => {
    const agent = state.agents.find((item) => item.id === existingDropletId);
    if (!agent || !createdProject) return;
    closeAddProject();
    selectAgent(agent.id);
    setActiveView('home');
    const thread = await createSideThread(`📁 ${createdProject.name}`, { projectId: createdProject.id, repoPath: createdProject.repo_path, agentId: agent.id });
    if (thread) notify(`${agent.name} is working in ${createdProject.name}.`, 'success');
  };

  if (!open) return null;

  const title = step === 'details' ? 'Project details' : step === 'done' ? 'Project added' : 'Add a project';

  return createPortal(
    <div className="fixed inset-0 z-[58] flex items-end justify-center bg-slate-950/38 backdrop-blur-[2px] md:items-center md:p-6" role="presentation" onMouseDown={(event) => event.target === event.currentTarget && closeAddProject()}>
      <section ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="add-project-title" className="card studio-dialog flex max-h-[92dvh] w-full min-h-0 flex-col overflow-hidden rounded-t-[20px] shadow-2xl md:max-w-2xl md:rounded-[14px]">
        <div className="flex shrink-0 items-start justify-between gap-3 border-b border-line px-4 py-3 md:px-5">
          <div className="min-w-0">
            <h2 id="add-project-title" className="section-title">{title}</h2>
            {step === 'choose' && <p className="hint mt-1">Pick a folder you already work in on <strong className="inline-block max-w-full truncate align-bottom whitespace-nowrap" title={hostLabel}>{hostLabel}</strong>. Your files stay where they are.</p>}
            {step === 'browse' && <p className="hint mt-1">Browse folders on <strong className="inline-block max-w-full truncate align-bottom whitespace-nowrap" title={hostLabel}>{hostLabel}</strong>. Nothing is moved or copied.</p>}
          </div>
          <button type="button" onClick={closeAddProject} aria-label="Close add project" className="ghost-button size-11 shrink-0 md:size-9"><X className="size-4" /></button>
        </div>

        <div className="chat-scroll min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-5">
          {step === 'choose' && (
            <div className="grid content-start gap-4">
              <label className="field-label">
                <span>Search found projects or paste a path</span>
                <span className="relative">
                  <Search className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-ink-3" />
                  <input
                    ref={searchRef}
                    value={query}
                    onChange={(event) => setQuery(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === 'ArrowDown') {
                        event.preventDefault();
                        moveCandidateFocus(1);
                      } else if (event.key === 'ArrowUp') {
                        event.preventDefault();
                        moveCandidateFocus(-1);
                      } else if (event.key === 'Enter') {
                        event.preventDefault();
                        if (pathStatus.state === 'valid' && pathStatus.folder) chooseFolder(pathStatus.folder);
                        else if (!looksLikePath(query) && filteredCandidates[activeCandidate]) void chooseCandidate(filteredCandidates[activeCandidate]);
                      }
                    }}
                    placeholder="Search found projects or paste a path"
                    spellCheck={false}
                    className="field h-11 pl-9"
                  />
                </span>
              </label>
              {pathStatus.state !== 'idle' && (
                <p role={pathStatus.state === 'error' ? 'alert' : 'status'} className={cx('flex items-center gap-2 rounded-xl px-3 py-2 text-sm', pathStatus.state === 'valid' ? 'bg-good-soft text-good' : pathStatus.state === 'error' ? 'bg-bad-soft text-bad' : 'bg-sunken text-ink-2')}>
                  {pathStatus.state === 'loading' && <Loader2 className="size-4 animate-spin" />}
                  {pathStatus.state === 'valid' && <CheckCircle2 className="size-4" />}
                  {pathStatus.state === 'error' && <AlertTriangle className="size-4" />}
                  <span className="min-w-0 break-words">{pathStatus.text}{pathStatus.state === 'valid' ? ' — press Enter to use it.' : ''}</span>
                </p>
              )}

              {unsupported ? (
                <div className="rounded-xl border border-warn-line bg-warn-soft px-4 py-3 text-sm text-warn">
                  <p className="font-semibold">Folder browsing needs a newer daemon.</p>
                  <p className="mt-1 text-ink-2">Paste an absolute path above. OpenSUI will still check it before the project is added.</p>
                </div>
              ) : (
                <section className="grid gap-2" aria-label={`Found on ${hostLabel}`}>
                  <div className="flex items-center justify-between gap-2">
                    <h3 className="text-[13px] font-semibold text-ink">Found on {hostLabel}</h3>
                    <button type="button" onClick={() => void scan()} disabled={discoveryLoading} className="ghost-button h-8 px-2 text-xs max-md:min-h-11"><RefreshCw className={cx('size-3.5', discoveryLoading && 'animate-spin')} /> Rescan</button>
                  </div>
                  {discoveryLoading && <SkeletonRows label="Looking for git projects" />}
                  {!discoveryLoading && discoveryError && <p role="alert" className="rounded-xl bg-bad-soft px-3 py-2 text-sm text-bad">{discoveryError}</p>}
                  {!discoveryLoading && !discoveryError && filteredCandidates.length === 0 && (
                    <div className="rounded-xl border border-dashed border-line px-4 py-6 text-center">
                      <p className="text-sm font-medium text-ink">No git projects in your usual folders. Browse to yours.</p>
                      <p className="hint mt-1">OpenSUI looks only at folder names and git metadata, never file contents.</p>
                    </div>
                  )}
                  {!discoveryLoading && !discoveryError && filteredCandidates.length > 0 && (
                    <div role="listbox" aria-label="Found projects" className="grid gap-1.5">
                      {filteredCandidates.map((candidate, index) => (
                        <div key={candidate.path} ref={(element) => { candidateRefs.current[index] = element?.querySelector('button') ?? null; }}>
                          <ProjectFoundRow candidate={candidate} active={index === activeCandidate} onOpen={() => void chooseCandidate(candidate)} onMove={moveCandidateFocus} />
                        </div>
                      ))}
                    </div>
                  )}
                  {discovery?.truncated && <p className="text-xs text-warn">The scan stopped early, so some projects may not appear yet.</p>}
                  <button type="button" onClick={() => setStep('browse')} className="outline-button h-11 justify-center px-4 text-sm"><Folder className="size-4" /> Browse folders…</button>
                </section>
              )}
            </div>
          )}

          {step === 'browse' && (
            <FolderPicker
              initialPath={query && looksLikePath(query) ? query : undefined}
              onCancel={() => setStep('choose')}
              onPick={chooseFolder}
            />
          )}

          {step === 'details' && folder && (
            <div className="grid content-start gap-4">
              <div className="rounded-2xl border border-line bg-sunken/70 p-3.5">
                <div className="flex items-start justify-between gap-3">
                  <div className="flex min-w-0 items-start gap-3">
                    <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-accent-soft text-accent"><Folder className="size-5" /></span>
                    <div className="min-w-0">
                      <h3 className="truncate text-sm font-semibold text-ink">{folder.name}</h3>
                      <p className="mt-0.5 truncate font-mono text-xs text-ink-3" title={folder.displayPath}>{folder.displayPath}</p>
                      {folder.isGitRepo ? (
                        <p className="mt-1.5 inline-flex items-center gap-1 rounded-full bg-good-soft px-2 py-0.5 text-xs text-good"><GitBranch className="size-3" /> Git repo · {folder.gitBranch ?? 'detached'}</p>
                      ) : (
                        <p className="mt-1.5 rounded-lg bg-warn-soft px-2 py-1 text-xs text-warn">Not a git repository. Droplets can still work here; checkpoints and parallel branches need git.</p>
                      )}
                      {isHomeFolder && <p role="alert" className="mt-2 rounded-lg bg-warn-soft px-2 py-1.5 text-xs text-warn"><AlertTriangle className="mr-1 inline size-3.5" /> That's your whole home folder; droplets working here could see everything in it.</p>}
                      {folderError && <p role="alert" className="mt-2 rounded-lg bg-bad-soft px-2 py-1.5 text-xs text-bad">{folderError}</p>}
                    </div>
                  </div>
                  <button type="button" onClick={() => setStep('choose')} className="outline-button h-9 px-2.5 text-xs max-md:min-h-11">Change</button>
                </div>
              </div>

              {existingProject ? (
                <div className="rounded-2xl border border-good-line bg-good-soft p-4 text-sm text-good">
                  <p className="font-semibold">Already added as <strong>{existingProject.name}</strong></p>
                  <p className="mt-1 text-ink-2">Open it instead of adding the same folder twice.</p>
                  <button type="button" onClick={() => { closeAddProject(); openProjectDetail(existingProject.id); }} className="cute-button mt-3 h-10 px-4 text-sm max-md:min-h-11">Open project</button>
                </div>
              ) : (
                <form className="grid gap-3" onSubmit={(event) => { event.preventDefault(); void submit(); }}>
                  <label className="field-label">Project name
                    <input ref={nameRef} value={name} onChange={(event) => { setName(event.target.value); if (!slugTouched) setSlug(uniqueSlug(event.target.value, state.projects)); }} className="field h-11" />
                  </label>
                  <label className="field-label">Description <span className="font-normal text-ink-3">optional</span>
                    <textarea value={description} onChange={(event) => setDescription(event.target.value)} rows={2} placeholder="What should this team own?" className="field min-h-16" />
                  </label>

                  <div className="rounded-xl border border-line">
                    <button type="button" onClick={() => setMoreOpen((openNow) => !openNow)} aria-expanded={moreOpen} className="flex min-h-11 w-full items-center justify-between px-3 text-sm font-medium text-ink">
                      More settings <ChevronDown className={cx('size-4 transition-transform', moreOpen && 'rotate-180')} />
                    </button>
                    {moreOpen && (
                      <div className="grid gap-3 border-t border-line p-3">
                        <div className="grid gap-3 sm:grid-cols-2">
                          <div className="grid content-start gap-1.5">
                            <label className="field-label">Slug
                              <input ref={slugRef} value={slug} onChange={(event) => { setSlug(event.target.value); setSlugTouched(true); setSlugError(null); }} aria-invalid={Boolean(slugError)} aria-describedby={slugError ? 'add-project-slug-error' : undefined} className="field h-11 font-mono" />
                            </label>
                            {slugError && <span id="add-project-slug-error" className="text-[12px] font-medium text-bad">{slugError}</span>}
                          </div>
                          <label className="field-label">Default branch
                            <input value={defaultBranch} onChange={(event) => setDefaultBranch(event.target.value)} className="field h-11 font-mono" />
                          </label>
                        </div>
                        <div className="grid gap-3 sm:grid-cols-2">
                          <label className="field-label">Routing aliases
                            <input value={aliases} onChange={(event) => setAliases(event.target.value)} placeholder="@shop, storefront" className="field h-11" />
                          </label>
                          <label className="field-label">Tags
                            <input value={tags} onChange={(event) => setTags(event.target.value)} placeholder="web, finance" className="field h-11" />
                          </label>
                        </div>
                        <label className="field-label">Start confirmation policy
                          <select value={confirmationMode} onChange={(event) => setConfirmationMode(event.target.value as ProjectStartConfirmationMode)} className="field h-11">
                            <option value="always_confirm">Always confirm — safest default</option>
                            <option value="confirm_when_unsure">Ask when unsure</option>
                            <option value="auto_start">Auto-start</option>
                          </select>
                        </label>
                      </div>
                    )}
                  </div>

                  <div className="flex flex-wrap justify-end gap-2 pt-1">
                    <button type="button" onClick={() => setStep('choose')} className="ghost-button h-10 px-3 text-sm max-md:min-h-11"><ArrowLeft className="size-4" /> Back</button>
                    <button type="submit" disabled={submitting} className="cute-button h-10 px-4 text-sm max-md:min-h-11">
                      {submitting && <Loader2 className="size-4 animate-spin" />}
                      {isHomeFolder && !homeConfirmed ? 'I understand — continue' : 'Add project'}
                    </button>
                  </div>
                </form>
              )}
            </div>
          )}

          {step === 'done' && createdProject && (
            <div className="grid gap-4">
              <EmptyState title={`${createdProject.name} is ready`} mascot="calm" mood="IDLE">
                <span className="block truncate font-mono text-xs" title={createdProject.repo_path}>{folder && samePath(folder.path, createdProject.repo_path) ? folder.displayPath : createdProject.repo_path}</span>
                Your files stayed exactly where they were.
              </EmptyState>
              <div className="grid gap-2">
                <button type="button" onClick={summonHere} className="cute-button h-11 justify-center px-4"><Plus className="size-4" /> Summon a droplet here</button>
                {activeDroplets.length > 0 && (
                  <div className="grid gap-2 rounded-xl border border-line p-3">
                    <p className="text-sm font-medium text-ink">Work here with an existing droplet</p>
                    <div className="grid gap-2 sm:grid-cols-[minmax(0,1fr)_auto]">
                      <label className="sr-only" htmlFor="existing-droplet-project">Choose an existing droplet</label>
                      <select id="existing-droplet-project" value={existingDropletId} onChange={(event) => setExistingDropletId(event.target.value)} className="field h-11">
                        <option value="">Choose a droplet…</option>
                        {activeDroplets.map((agent) => <option key={agent.id} value={agent.id}>{agent.name} · {agent.role_title}</option>)}
                      </select>
                      <button type="button" disabled={!existingDropletId} onClick={() => void workWithExisting()} className="outline-button h-11 px-4 text-sm"><Bot className="size-4" /> Start project thread</button>
                    </div>
                  </div>
                )}
                <div className="flex flex-wrap justify-end gap-2">
                  <button type="button" onClick={openCreatedProject} className="outline-button h-10 px-4 text-sm max-md:min-h-11">Open project</button>
                  <button type="button" onClick={closeAddProject} className="ghost-button h-10 px-4 text-sm max-md:min-h-11">Done</button>
                </div>
              </div>
            </div>
          )}
        </div>
      </section>
    </div>,
    document.body,
  );
}
