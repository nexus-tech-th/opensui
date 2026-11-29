import { useEffect, useRef, useState } from 'react';
import { X } from 'lucide-react';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { slugify } from '../../lib/utils';
import { isAbsoluteWorkspacePath } from '../../lib/wire';
import type { CreateProjectRequest, ProjectStartConfirmationMode } from '../../types/protocol';
import { parseListInput } from './project-line';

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
  const [name, setName] = useState('');
  const [slug, setSlug] = useState('');
  const [slugTouched, setSlugTouched] = useState(false);
  const [description, setDescription] = useState('');
  const [repoPath, setRepoPath] = useState('');
  const [defaultBranch, setDefaultBranch] = useState('main');
  const [aliases, setAliases] = useState('');
  const [tags, setTags] = useState('');
  const [confirmationMode, setConfirmationMode] = useState<ProjectStartConfirmationMode>('always_confirm');
  const [validation, setValidation] = useState<string | null>(null);
  useDialogFocus(open, onClose, dialogRef, nameRef);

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
    setValidation(null);
  }, [open]);

  if (!open) return null;

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    const cleanName = name.trim();
    const cleanRepo = repoPath.trim();
    if (!cleanName) {
      setValidation('Give the project a warm, recognizable name.');
      return;
    }
    if (!isAbsoluteWorkspacePath(cleanRepo)) {
      setValidation('Repository path must be an absolute path, like /home/you/projects/app.');
      return;
    }
    setValidation(null);
    const created = await onCreate({
      name: cleanName,
      slug: slug.trim() || slugify(cleanName, 'project'),
      description: description.trim(),
      repo_path: cleanRepo,
      default_branch: defaultBranch.trim() || 'main',
      aliases: parseListInput(aliases),
      tags: parseListInput(tags),
      start_confirmation_mode: confirmationMode,
    });
    if (created) onClose();
  };

  return (
    <div className="fixed inset-0 z-[70] flex items-end justify-center bg-slate-950/35 backdrop-blur-[2px] md:items-center md:p-6" role="presentation" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <section ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="new-project-title" className="card max-h-[92vh] w-full overflow-y-auto rounded-b-none p-4 shadow-2xl md:max-w-xl md:rounded-[14px] md:p-5">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h2 id="new-project-title" className="section-title">New Team Project</h2>
            <p className="hint mt-1">Give a team of droplets one repository, routing aliases, and a clear start-confirmation policy.</p>
          </div>
          <button type="button" onClick={onClose} aria-label="Close new project form" className="ghost-button size-9 shrink-0"><X className="size-4" /></button>
        </div>
        <form className="mt-4 grid gap-3" onSubmit={(event) => void submit(event)}>
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="field-label">Project name
              <input ref={nameRef} value={name} onChange={(event) => {
                setName(event.target.value);
                if (!slugTouched) setSlug(slugify(event.target.value, 'project'));
              }} placeholder="ERP Checkout" className="field" />
            </label>
            <label className="field-label">Slug
              <input value={slug} onChange={(event) => {
                setSlug(event.target.value);
                setSlugTouched(true);
              }} placeholder="erp-checkout" className="field font-mono" />
            </label>
          </div>
          <label className="field-label">Description
            <textarea value={description} onChange={(event) => setDescription(event.target.value)} rows={2} placeholder="What should this team own?" className="field min-h-16" />
          </label>
          <div className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_130px]">
            <label className="field-label">Repository path
              <input value={repoPath} onChange={(event) => setRepoPath(event.target.value)} placeholder="/home/you/projects/erp" className="field font-mono" />
            </label>
            <label className="field-label">Default branch
              <input value={defaultBranch} onChange={(event) => setDefaultBranch(event.target.value)} className="field font-mono" />
            </label>
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="field-label">Routing aliases
              <input value={aliases} onChange={(event) => setAliases(event.target.value)} placeholder="@erp, checkout" className="field" />
            </label>
            <label className="field-label">Tags
              <input value={tags} onChange={(event) => setTags(event.target.value)} placeholder="erp, finance" className="field" />
            </label>
          </div>
          <label className="field-label">Start confirmation policy
            <select value={confirmationMode} onChange={(event) => setConfirmationMode(event.target.value as ProjectStartConfirmationMode)} className="field">
              <option value="always_confirm">Always confirm — safest default</option>
              <option value="confirm_when_unsure">Ask when unsure</option>
              <option value="auto_start">Auto-start</option>
            </select>
          </label>
          {validation && <p role="alert" className="rounded-xl bg-warn-soft px-3 py-2 text-[13px] font-medium text-warn">{validation}</p>}
          <div className="flex flex-wrap justify-end gap-2 pt-1">
            <button type="button" onClick={onClose} className="outline-button min-h-11">Cancel</button>
            <button type="submit" disabled={busy} className="cute-button min-h-11">{busy ? 'Creating…' : 'Create Project'}</button>
          </div>
        </form>
      </section>
    </div>
  );
}
