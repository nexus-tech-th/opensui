import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { X } from 'lucide-react';
import { useDropletOccluder } from '../../components/sui-droplet-3d';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { slugify } from '../../lib/utils';
import { isAbsoluteWorkspacePath } from '../../lib/wire';
import type { CreateProjectRequest, ProjectStartConfirmationMode } from '../../types/protocol';
import { parseListInput } from './project-line';

type ProjectFormField = 'name' | 'slug' | 'repoPath';
type ProjectFormErrors = Partial<Record<ProjectFormField, string>>;

export function ProjectFormDialog({
  open,
  busy,
  onClose,
  onCreate,
}: {
  open: boolean;
  busy: boolean;
  onClose: () => void;
  onCreate: (input: CreateProjectRequest) => Promise<unknown>;
}) {
  const dialogRef = useRef<HTMLElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const slugRef = useRef<HTMLInputElement>(null);
  const repoPathRef = useRef<HTMLInputElement>(null);
  const [name, setName] = useState('');
  const [slug, setSlug] = useState('');
  const [slugTouched, setSlugTouched] = useState(false);
  const [description, setDescription] = useState('');
  const [repoPath, setRepoPath] = useState('');
  const [defaultBranch, setDefaultBranch] = useState('main');
  const [aliases, setAliases] = useState('');
  const [tags, setTags] = useState('');
  const [confirmationMode, setConfirmationMode] = useState<ProjectStartConfirmationMode>('always_confirm');
  const [errors, setErrors] = useState<ProjectFormErrors>({});
  useDialogFocus(open, onClose, dialogRef, nameRef);
  useDropletOccluder(dialogRef, open);

  useEffect(() => {
    if (!open) return;
    setName('');
    setSlug('');
    setSlugTouched(false);
    setDescription('');
    setRepoPath('');
    setDefaultBranch('main');
    setAliases('');
    setTags('');
    setConfirmationMode('always_confirm');
    setErrors({});
  }, [open]);

  if (!open) return null;

  const clearError = (field: ProjectFormField) => {
    setErrors((current) => {
      if (!current[field]) return current;
      const next = { ...current };
      delete next[field];
      return next;
    });
  };

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    const cleanName = name.trim();
    const cleanSlug = slug.trim() || slugify(cleanName, 'project');
    const cleanRepo = repoPath.trim();
    const nextErrors: ProjectFormErrors = {};
    if (!cleanName) nextErrors.name = 'Give the project a warm, recognizable name.';
    if (!/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(cleanSlug)) nextErrors.slug = 'Use lowercase letters, numbers, and single hyphens.';
    if (!isAbsoluteWorkspacePath(cleanRepo)) nextErrors.repoPath = 'Use an absolute repository path, like /home/you/projects/app.';
    setErrors(nextErrors);
    const firstError = (['name', 'slug', 'repoPath'] as ProjectFormField[]).find((field) => nextErrors[field]);
    if (firstError) {
      const input = firstError === 'name' ? nameRef.current : firstError === 'slug' ? slugRef.current : repoPathRef.current;
      input?.focus();
      input?.select();
      return;
    }

    const created = await onCreate({
      name: cleanName,
      slug: cleanSlug,
      description: description.trim(),
      repo_path: cleanRepo,
      default_branch: defaultBranch.trim() || 'main',
      aliases: parseListInput(aliases),
      tags: parseListInput(tags),
      start_confirmation_mode: confirmationMode,
    });
    if (created) onClose();
  };

  return createPortal(
    <div className="fixed inset-0 z-[80] flex items-end justify-center bg-slate-950/38 backdrop-blur-[2px] md:items-center md:p-6" role="presentation" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <section ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="new-project-title" className="card studio-dialog flex max-h-[92dvh] w-full min-h-0 flex-col overflow-hidden rounded-t-[20px] shadow-2xl md:max-w-xl md:rounded-[14px]">
        <div className="flex shrink-0 items-start justify-between gap-3 border-b border-line px-4 py-3 md:px-5">
          <div>
            <h2 id="new-project-title" className="section-title">New team project</h2>
            <p className="hint mt-1">Give one droplet team a repository, routing aliases, and a start-confirmation policy.</p>
          </div>
          <button type="button" onClick={onClose} aria-label="Close new project form" className="ghost-button size-11 shrink-0 md:size-9"><X className="size-4" /></button>
        </div>

        <form className="flex min-h-0 flex-1 flex-col" noValidate onSubmit={(event) => void submit(event)}>
          <div className="chat-scroll grid min-h-0 flex-1 content-start gap-3 overflow-y-auto px-4 py-4 md:px-5">
            <div className="grid gap-3 sm:grid-cols-2">
              <div className="grid content-start gap-1.5">
                <label className="field-label">Project name
                  <input
                    ref={nameRef}
                    required
                    value={name}
                    onChange={(event) => {
                      setName(event.target.value);
                      clearError('name');
                      if (!slugTouched) {
                        setSlug(slugify(event.target.value, 'project'));
                        clearError('slug');
                      }
                    }}
                    aria-invalid={Boolean(errors.name)}
                    aria-describedby={errors.name ? 'new-project-name-error' : undefined}
                    placeholder="ERP checkout"
                    className="field h-11"
                  />
                </label>
                {errors.name && <span id="new-project-name-error" className="text-[12px] font-medium text-bad">{errors.name}</span>}
              </div>
              <div className="grid content-start gap-1.5">
                <label className="field-label">Slug
                  <input
                    ref={slugRef}
                    value={slug}
                    onChange={(event) => {
                      setSlug(event.target.value);
                      setSlugTouched(true);
                      clearError('slug');
                    }}
                    aria-invalid={Boolean(errors.slug)}
                    aria-describedby={errors.slug ? 'new-project-slug-error' : undefined}
                    placeholder="erp-checkout"
                    className="field h-11 font-mono"
                  />
                </label>
                {errors.slug && <span id="new-project-slug-error" className="text-[12px] font-medium text-bad">{errors.slug}</span>}
              </div>
            </div>
            <label className="field-label">Description
              <textarea value={description} onChange={(event) => setDescription(event.target.value)} rows={2} placeholder="What should this team own?" className="field min-h-16" />
            </label>
            <div className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_130px]">
              <div className="grid content-start gap-1.5">
                <label className="field-label">Repository path
                  <input
                    ref={repoPathRef}
                    required
                    value={repoPath}
                    onChange={(event) => {
                      setRepoPath(event.target.value);
                      clearError('repoPath');
                    }}
                    aria-invalid={Boolean(errors.repoPath)}
                    aria-describedby={errors.repoPath ? 'new-project-path-error' : undefined}
                    placeholder="/home/you/projects/erp"
                    className="field h-11 font-mono"
                  />
                </label>
                {errors.repoPath && <span id="new-project-path-error" className="text-[12px] font-medium text-bad">{errors.repoPath}</span>}
              </div>
              <label className="field-label">Default branch
                <input value={defaultBranch} onChange={(event) => setDefaultBranch(event.target.value)} className="field h-11 font-mono" />
              </label>
            </div>
            <div className="grid gap-3 sm:grid-cols-2">
              <div className="grid content-start gap-1.5">
                <label className="field-label">Routing aliases
                  <input value={aliases} onChange={(event) => setAliases(event.target.value)} placeholder="@erp, checkout" className="field h-11" aria-describedby="new-project-aliases-help" />
                </label>
                <span id="new-project-aliases-help" className="hint">Separate aliases with commas or new lines.</span>
              </div>
              <label className="field-label">Tags
                <input value={tags} onChange={(event) => setTags(event.target.value)} placeholder="erp, finance" className="field h-11" />
              </label>
            </div>
            <div className="grid content-start gap-1.5">
              <label className="field-label">Start confirmation policy
                <select value={confirmationMode} onChange={(event) => setConfirmationMode(event.target.value as ProjectStartConfirmationMode)} className="field h-11" aria-describedby="new-project-mode-help">
                  <option value="always_confirm">Always confirm — safest default</option>
                  <option value="confirm_when_unsure">Ask when unsure</option>
                  <option value="auto_start">Auto-start</option>
                </select>
              </label>
              <span id="new-project-mode-help" className="hint">You can change this policy later for each project.</span>
            </div>
          </div>
          <div className="flex shrink-0 flex-wrap justify-end gap-2 border-t border-line px-4 py-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] md:px-5">
            <button type="button" onClick={onClose} className="outline-button min-h-11 flex-1 sm:flex-none">Cancel</button>
            <button type="submit" disabled={busy} className="cute-button min-h-11 flex-1 sm:flex-none">{busy ? 'Creating…' : 'Create project'}</button>
          </div>
        </form>
      </section>
    </div>,
    document.body,
  );
}
