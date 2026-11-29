import { useEffect, useRef, useState, type FormEvent } from 'react';
import { ChevronDown, FolderKanban, Loader2, Plus, Settings2 } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { api } from '../../lib/api';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Agent, Thread, WorkState } from '../../types/protocol';
import { useProjectsList } from '../../features/projects/useProjectsList';
import { useProviderInstances } from '../../features/providers/useProviderInstances';

const EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];

export const ACTIVE_WORK_STATES: WorkState[] = ['working', 'waiting_for_children', 'compacting', 'rate_limit_waiting'];

export function isActiveWorkState(state: WorkState): boolean {
  return ACTIVE_WORK_STATES.includes(state);
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

export function NewThreadControl({ agent, compact = false }: { agent: Agent; compact?: boolean }) {
  const { state, createSideThread, notify } = useWorkspace();
  const [open, setOpen] = useState(false);
  const [title, setTitle] = useState('');
  const [projectId, setProjectId] = useState('');
  const [busy, setBusy] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const projects = useProjectsList(open);
  useDismissable(open, () => setOpen(false), panelRef, triggerRef);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const project = projects.projects.find((item) => item.id === projectId) ?? null;
    setBusy(true);
    try {
      const created = await createSideThread(title.trim() || undefined, project ? { projectId: project.id, repoPath: project.repo_path } : undefined);
      if (created) {
        setOpen(false);
        setTitle('');
        setProjectId('');
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="relative shrink-0">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((value) => !value)}
        disabled={Boolean(state.busy.fork)}
        className={compact ? 'icon-button size-11 border border-line' : 'ghost-button my-auto size-7 max-md:size-11'}
        aria-label="Create a new thread"
        title="Create a new thread, optionally inside a project"
        aria-expanded={open}
      >
        <Plus className="size-4" />
      </button>
      {open && (
        <div ref={panelRef} className="popover-panel absolute top-9 right-0 z-50 w-[min(19rem,calc(100vw-1.5rem))] p-3 max-md:fixed max-md:right-3 max-md:left-3 max-md:w-auto">
          <form onSubmit={(event) => void submit(event)} className="grid gap-2.5">
            <div>
              <div className="text-[13px] font-semibold text-ink">New thread for {agent.name}</div>
              <div className="hint mt-0.5">One-click stays quick; pick a project only when you want repository routing.</div>
            </div>
            <label className="field-label text-[11.5px]">Title <span className="font-normal text-ink-3">optional</span>
              <input value={title} onChange={(event) => setTitle(event.target.value)} placeholder="Side quest title" className="field h-9 text-xs" />
            </label>
            <label className="field-label text-[11.5px]">Project <span className="font-normal text-ink-3">optional</span>
              <select value={projectId} onChange={(event) => setProjectId(event.target.value)} className="field h-9 text-xs">
                <option value="">No project — branch here</option>
                {projects.projects.map((project) => <option key={project.id} value={project.id}>{project.name} · {project.repo_path}</option>)}
              </select>
            </label>
            {projects.unsupported && <p className="hint">This daemon does not expose team projects.</p>}
            <button type="submit" disabled={busy || Boolean(state.busy.fork)} className="cute-button h-9 px-3 text-xs max-md:h-11">
              {busy ? <Loader2 className="size-3.5 animate-spin" /> : <Plus className="size-3.5" />}
              {projectId ? 'Create project thread' : 'Create side thread'}
            </button>
          </form>
        </div>
      )}
    </div>
  );
}

export function ThreadExecutionSwitcher({ thread, agent }: { thread: Thread; agent: Agent }) {
  const { state, refreshWorkspace, notify } = useWorkspace();
  const [open, setOpen] = useState(false);
  const providers = useProviderInstances(open && state.connectionMode === 'live');
  const [instanceId, setInstanceId] = useState(thread.provider_instance_id ?? '');
  const [providerId, setProviderId] = useState(thread.provider);
  const [model, setModel] = useState(thread.model);
  const [effort, setEffort] = useState(thread.reasoning_effort || 'high');
  const [fresh, setFresh] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  useDismissable(open, () => setOpen(false), panelRef, triggerRef);

  useEffect(() => {
    setInstanceId(thread.provider_instance_id ?? '');
    setProviderId(thread.provider);
    setModel(thread.model);
    setEffort(thread.reasoning_effort || 'high');
    setFresh(false);
    setError(null);
  }, [thread.id, thread.provider, thread.provider_instance_id, thread.model, thread.reasoning_effort]);

  const instance = providers.instances.find((item) => item.id === instanceId) ?? null;
  const catalogEntry = providers.catalog.find((item) => item.provider_id === (instance?.provider_id ?? providerId)) ?? null;
  const legacy = state.providers.find((item) => item.provider_id === providerId) ?? null;
  const models = catalogEntry?.models.length ? catalogEntry.models : legacy?.models ?? [];
  const working = isActiveWorkState(thread.work_state);
  const label = `${instance?.display_name ?? providerId} · ${model} · ${effort}`;

  const chooseInstance = (nextId: string) => {
    setInstanceId(nextId);
    const next = providers.instances.find((item) => item.id === nextId);
    if (next) {
      setProviderId(next.provider_id);
      if (next.default_model) setModel(next.default_model);
      if (next.default_reasoning_effort) setEffort(next.default_reasoning_effort);
    }
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (working) return;
    setBusy(true);
    setError(null);
    try {
      if (state.connectionMode !== 'live') {
        notify('Demo preview: execution switching is saved when connected to a live daemon.', 'info');
        setOpen(false);
        return;
      }
      await api.updateThreadExecution(thread.id, {
        provider: providerId,
        provider_instance_id: instanceId || null,
        model: model.trim(),
        reasoning_effort: effort,
        start_fresh_session: fresh,
      });
      notify(`Thread execution switched to ${providerId} · ${model} · ${effort}.`, 'success');
      setOpen(false);
      await refreshWorkspace();
    } catch (switchError) {
      setError(errorMessage(switchError, 'Unable to switch this thread’s execution target.'));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="relative shrink-0">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((value) => !value)}
        className="chip-button max-w-[148px] truncate whitespace-nowrap sm:max-w-[210px]"
        data-tone="accent"
        aria-expanded={open}
        aria-label={`Thread execution: ${label}`}
        title={working ? 'Execution is locked while this thread is working' : 'Switch provider, model, and reasoning effort'}
      >
        <Settings2 className="size-3" />
        <span className="truncate">{label}</span>
        <ChevronDown className="size-3" />
      </button>
      {open && (
        <div ref={panelRef} className="popover-panel absolute top-8 right-0 z-50 w-[min(21rem,calc(100vw-1.5rem))] p-3 max-md:fixed max-md:right-3 max-md:left-3 max-md:w-auto">
          <form onSubmit={(event) => void submit(event)} className="grid gap-2.5">
            <div>
              <div className="text-[13px] font-semibold text-ink">Thread execution</div>
              <div className="hint mt-0.5">Applies to this thread only. Fresh session clears provider-side context, not visible history.</div>
            </div>
            {working && <div role="status" className="rounded-lg bg-warn-soft px-2.5 py-2 text-xs text-warn">This thread is working, so execution switching is temporarily locked. Queue or wait for the turn to finish.</div>}
            <label className="field-label text-[11.5px]">Provider / instance
              <select value={instanceId} onChange={(event) => chooseInstance(event.target.value)} disabled={working} className="field h-9 text-xs">
                <option value="">Legacy provider CLI</option>
                {instanceId && !instance && <option value={instanceId}>{providers.loading ? 'Loading provider account…' : 'Missing provider account'} · current</option>}
                {providers.instances.filter((item) => item.enabled || item.id === instanceId).map((item) => (
                  <option key={item.id} value={item.id} disabled={!item.enabled}>{item.display_name} · {item.provider_id}{item.account_label ? ` · ${item.account_label}` : ''}{item.enabled ? '' : ' · disabled'}</option>
                ))}
              </select>
            </label>
            {!instance && (
              <label className="field-label text-[11.5px]">Provider
                <select value={providerId} onChange={(event) => {
                  setProviderId(event.target.value);
                  setInstanceId('');
                }} disabled={working} className="field h-9 text-xs">
                  {state.providers.filter((provider) => provider.provider_id !== 'mock').map((provider) => <option key={provider.provider_id} value={provider.provider_id}>{provider.display_name}</option>)}
                  {!state.providers.some((provider) => provider.provider_id === providerId) && <option value={providerId}>{providerId} (current)</option>}
                </select>
              </label>
            )}
            <label className="field-label text-[11.5px]">Model
              {models.length ? (
                <select value={model} onChange={(event) => setModel(event.target.value)} disabled={working} className="field h-9 text-xs">
                  {model && !models.includes(model) && <option value={model}>{model} (current)</option>}
                  {models.map((item) => <option key={item} value={item}>{item}</option>)}
                </select>
              ) : (
                <input value={model} onChange={(event) => setModel(event.target.value)} disabled={working} spellCheck={false} className="field h-9 font-mono text-xs" />
              )}
            </label>
            <label className="field-label text-[11.5px]">Reasoning effort
              <select value={effort} onChange={(event) => setEffort(event.target.value)} disabled={working} className="field h-9 text-xs">
                {EFFORTS.map((item) => <option key={item} value={item}>{item}</option>)}
              </select>
            </label>
            <label className="flex min-h-9 items-center gap-2 text-xs font-medium text-ink-2">
              <input type="checkbox" checked={fresh} onChange={(event) => setFresh(event.target.checked)} disabled={working} className="size-4 accent-[var(--accent-bright)]" />
              Start fresh provider session
            </label>
            {error && <div role="alert" className="rounded-lg bg-bad-soft px-2.5 py-2 text-xs text-bad">{error}</div>}
            <button type="submit" disabled={working || busy || !model.trim()} className="cute-button h-9 px-3 text-xs max-md:h-11">
              {busy ? 'Switching…' : 'Apply execution target'}
            </button>
          </form>
        </div>
      )}
    </div>
  );
}

export function ProjectBadge({ projectId }: { projectId?: string | null }) {
  const projects = useProjectsList(Boolean(projectId));
  if (!projectId) return null;
  const project = projects.projects.find((item) => item.id === projectId);
  return (
    <span className="chip max-w-36 truncate whitespace-nowrap max-sm:hidden" data-tone="iris" title={project ? `${project.name} · ${project.repo_path}` : projectId}>
      <FolderKanban className="size-3" /> {project?.name ?? 'Project'}
    </span>
  );
}
