import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react';
import { Archive, ArrowDown, ArrowUp, Copy, FolderKanban, Loader2, Plus, RotateCcw, Save, ShieldCheck, Trash2, X } from 'lucide-react';
import { DropletView } from '../../components/sui-droplet-3d';
import { EyePair } from '../../components/sui-droplet-3d/CssDroplet';
import { EYE_STYLES } from '../../components/sui-droplet-3d/eyes';
import { silhouettePath } from '../../components/sui-droplet-3d/profiles';
import { PanelError } from '../../components/ui/PanelError';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { api } from '../../lib/api';
import { defaultDroplet } from '../../lib/demo-data';
import { cx, isActiveStatus, mixHex, statusLabel } from '../../lib/utils';
import { ACCESS_POLICIES, ACCESS_POLICY_LABELS, firstAvailableProvider, isAbsoluteWorkspacePath } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import {
  AGENT_STATUSES,
  RESTING_EXPRESSIONS,
  type AccessPolicy,
  type Agent,
  type AgentStatus,
  type DropletEyewear,
  type DropletHeadgear,
  type DropletMaterial,
  type DropletParticles,
  type DropletShape,
  type ExecutionRole,
  type ModelTarget,
  type RestingExpression,
  type ProviderCapability,
  type SuiDropletConfig,
  type UpdateAgentRequest,
} from '../../types/protocol';
import { AcpRegistryPicker } from './AcpRegistryPicker';
import { useProjectsList } from '../projects/useProjectsList';
import { useProviderInstances } from '../providers/useProviderInstances';

const shapes: Array<{ key: DropletShape; label: string; hint: string }> = [
  { key: 'classic_tear', label: 'Classic Tear', hint: 'soft timeless droplet' },
  { key: 'chubby_mochi', label: 'Chubby Mochi', hint: 'round and squishy' },
  { key: 'aqua_jellyfish', label: 'Aqua Jellyfish', hint: 'dreamy scalloped skirt' },
  { key: 'rain_spirit', label: 'Rain Spirit', hint: 'slender gentle spirit' },
  { key: 'sui_dragon_chibi', label: 'Sui Dragon Chibi', hint: 'tiny guardian dragon' },
];

const materials: Array<{ key: DropletMaterial; label: string; hint: string }> = [
  { key: 'aqua_glass', label: 'Aqua Glass', hint: 'clear water, glowing heart' },
  { key: 'jelly_slime', label: 'Jelly Slime', hint: 'glossy, extra bounce' },
  { key: 'plush_felt', label: 'Plush Felt', hint: 'soft matte velvet' },
  { key: 'cyber_mercury', label: 'Cyber Mercury', hint: 'liquid chrome' },
];

const EXPRESSION_HINTS: Record<RestingExpression, string> = {
  cheerful: 'bright ovals',
  attentive: 'tall and alert',
  curious: 'one eye wider, a head tilt',
  proud: 'lifted, a little bounce',
  calm_zen: 'peacefully closed',
  excited: 'happy arcs',
  shy: 'small, with a soft blush',
  cool: 'level and narrow',
};

function swatch(material: DropletMaterial, color: string): string {
  const deep = mixHex(color, '#0a2a52', 0.4);
  const light = mixHex(color, '#ffffff', 0.7);
  switch (material) {
    case 'jelly_slime':
      return `radial-gradient(circle at 36% 30%, ${light}, ${color} 46%, ${mixHex(color, '#0a2a52', 0.18)})`;
    case 'plush_felt':
      return `radial-gradient(circle at 36% 30%, ${mixHex(color, '#ffffff', 0.25)}, ${color} 70%, ${mixHex(color, '#0a2a52', 0.14)})`;
    case 'cyber_mercury':
      return `linear-gradient(150deg, ${light} 0%, ${color} 34%, ${deep} 60%, ${color} 78%, ${light} 100%)`;
    default:
      return `radial-gradient(circle at 34% 28%, #ffffff 0%, ${light} 14%, ${color} 52%, ${deep})`;
  }
}

function ShapeGlyph({ shape, color }: { shape: DropletShape; color: string }) {
  return (
    <svg viewBox="0 0 40 40" className="size-9 shrink-0" aria-hidden>
      <path d={silhouettePath(shape, 20, 20, 14.2)} fill={color} />
      <ellipse cx="15.5" cy="25" rx="1.7" ry="2.6" fill="#090d14" />
      <ellipse cx="24.5" cy="25" rx="1.7" ry="2.6" fill="#090d14" />
    </svg>
  );
}

function ExpressionGlyph({ expression, color }: { expression: RestingExpression; color: string }) {
  return (
    <svg viewBox="0 0 48 28" className="h-7 w-12 shrink-0 rounded-lg" style={{ background: mixHex(color, '#ffffff', 0.5) }} aria-hidden>
      <EyePair style={EYE_STYLES[expression]} cx={24} cy={14} unit={46} />
    </svg>
  );
}

const headgear: DropletHeadgear[] = ['none', 'lotus_leaf', 'dev_headphones', 'builder_helmet', 'ice_crown', 'bot_antenna'];
const eyewear: DropletEyewear[] = ['none', 'nerd_glasses', 'pixel_shades', 'cyber_visor'];
const particles: DropletParticles[] = ['none', 'bubbles', 'sparkles', 'orbit_drops'];

const ROLES: Array<{ key: ExecutionRole; label: string; hint: string }> = [
  { key: 'ORCHESTRATOR', label: 'Orchestrator', hint: 'Plans work and delegates to others' },
  { key: 'SPECIALIST', label: 'Specialist', hint: 'Focuses on doing one kind of work' },
];

const CUSTOM_MODEL = '__custom__';
const REASONING_EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];

function sameModelTargets(a: ModelTarget[], b: ModelTarget[]): boolean {
  return a.length === b.length && a.every((item, index) => item.provider === b[index]?.provider && item.model === b[index]?.model && item.reasoning_effort === b[index]?.reasoning_effort);
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function label(value: string): string {
  return value.replaceAll('_', ' ').replace(/\b\w/g, (letter) => letter.toUpperCase());
}

/** The first installed provider. The test-only `mock` adapter is never a default. */
export function defaultProvider(providers: ProviderCapability[]): ProviderCapability | null {
  return firstAvailableProvider(providers.filter((provider) => provider.provider_id !== 'mock'));
}

export function buildAgentPatch(
  agent: Agent,
  next: {
    name: string;
    roleTitle: string;
    config: SuiDropletConfig;
    provider: string;
    model: string;
    access: AccessPolicy;
    workspacePath?: string;
    instructions?: string;
    effort?: string;
    backupModels?: ModelTarget[];
    providerInstanceId?: string | null;
  },
): UpdateAgentRequest {
  const patch: UpdateAgentRequest = {};
  if (next.name.trim() !== agent.name) patch.name = next.name.trim();
  if (next.roleTitle.trim() !== agent.role_title) patch.role_title = next.roleTitle.trim();
  if (next.workspacePath != null && next.workspacePath.trim() !== agent.workspace_path) patch.workspace_path = next.workspacePath.trim();
  if (next.instructions != null && next.instructions.trim() !== agent.standing_instructions) patch.standing_instructions = next.instructions.trim();
  const keys = Object.keys(next.config) as Array<keyof SuiDropletConfig>;
  if (keys.some((key) => next.config[key] !== agent.droplet_config[key])) patch.droplet_config = next.config;
  if (next.provider !== agent.primary_provider) patch.primary_provider = next.provider;
  if (next.providerInstanceId !== undefined && next.providerInstanceId !== (agent.primary_provider_instance_id ?? null)) patch.primary_provider_instance_id = next.providerInstanceId;
  if (next.model.trim() !== agent.primary_model) patch.primary_model = next.model.trim();
  if (next.effort && next.effort !== agent.reasoning_effort) patch.reasoning_effort = next.effort;
  if (next.backupModels && !sameModelTargets(next.backupModels, agent.backup_models ?? [])) patch.backup_models = next.backupModels;
  if (next.access !== agent.access_policy) patch.access_policy = next.access;
  return patch;
}

function OptionButton({ selected, children, onClick, hint, className }: { selected: boolean; children: ReactNode; onClick: () => void; hint?: string; className?: string }) {
  return (
    <button
      type="button"
      onClick={onClick}
      title={hint}
      aria-pressed={selected}
      className={cx(
        'min-w-0 rounded-[10px] border text-left text-[12.5px] font-semibold transition-colors',
        selected ? 'border-accent-bright bg-accent-soft text-ink shadow-[0_0_0_1px_var(--accent-bright)]' : 'border-line bg-surface text-ink-2 hover:border-line-strong hover:text-ink',
        className,
      )}
    >
      {children}
    </button>
  );
}

function Step({ number, title, children }: { number: number; title: string; children: ReactNode }) {
  return (
    <section>
      <h3 className="section-title mb-2.5 flex items-center gap-2">
        <span className="grid size-5 place-items-center rounded-full bg-sunken font-mono text-[10.5px] font-medium text-ink-3 ring-1 ring-line">{number}</span> {title}
      </h3>
      {children}
    </section>
  );
}

type StudioTab = 'core' | 'look' | 'advanced' | 'policy';

const STUDIO_TABS: Array<{ key: StudioTab; label: string }> = [
  { key: 'core', label: 'Core Setup' },
  { key: 'look', label: 'Look' },
  { key: 'advanced', label: 'Advanced' },
  { key: 'policy', label: 'Policy & Instructions' },
];

function StudioTabPanel({ tab, activeTab, children }: { tab: StudioTab; activeTab: StudioTab; children: ReactNode }) {
  const active = tab === activeTab;
  return (
    <div
      role="tabpanel"
      id={`studio-panel-${tab}`}
      aria-labelledby={`studio-tab-${tab}`}
      inert={!active}
      className={cx('grid gap-5', !active && 'max-h-0 overflow-hidden opacity-0 pointer-events-none')}
    >
      {children}
    </div>
  );
}

const optional = 'font-normal text-ink-3';

function ArchivedDropletsSection() {
  const { state, refreshWorkspace, notify } = useWorkspace();
  const [open, setOpen] = useState(false);
  const [archived, setArchived] = useState<Agent[]>([]);
  const [loading, setLoading] = useState(false);
  const [restoring, setRestoring] = useState<string | null>(null);
  const live = state.connectionMode === 'live';

  const load = async () => {
    if (!live) return;
    setLoading(true);
    try {
      const agents = await api.listAgents(true);
      setArchived(agents.filter((agent) => agent.hidden_at));
    } catch {
      setArchived([]);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (open) void load();
  }, [open, live]);

  const restore = async (agent: Agent) => {
    setRestoring(agent.id);
    try {
      await api.restoreAgent(agent.id);
      notify(`${agent.name} splashed back into the workspace.`, 'success');
      await refreshWorkspace();
      await load();
    } catch (error) {
      notify(errorMessage(error, `Unable to restore ${agent.name}`), 'error');
    } finally {
      setRestoring(null);
    }
  };

  return (
    <section className="mt-4 rounded-xl border border-line bg-surface" aria-labelledby="archived-droplets-title">
      <button type="button" onClick={() => setOpen((value) => !value)} aria-expanded={open} className="flex min-h-11 w-full items-center justify-between gap-2 px-3 py-2 text-left">
        <span>
          <span id="archived-droplets-title" className="block text-[13px] font-semibold text-ink">Archived droplets</span>
          <span className="block text-[11.5px] text-ink-3">Restore dormant teammates without losing their workspace history.</span>
        </span>
        <span className="chip">{open ? 'Hide' : 'Show'}</span>
      </button>
      {open && (
        <div className="border-t border-line p-3">
          {!live && <p className="hint">Archived droplets are available when connected to a live daemon.</p>}
          {live && loading && <p className="hint">Loading archived droplets…</p>}
          {live && !loading && archived.length === 0 && <p className="inset p-3 text-center text-xs text-ink-3">No archived droplets right now.</p>}
          <ul className="grid gap-2">
            {archived.map((agent) => (
              <li key={agent.id} className="inset flex flex-wrap items-center gap-2 p-2.5">
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-[13px] font-semibold text-ink">{agent.name}</span>
                  <span className="block truncate text-[11.5px] text-ink-3">{agent.role_title} · archived {agent.hidden_at ? new Date(agent.hidden_at).toLocaleDateString() : 'recently'}</span>
                </span>
                <button type="button" onClick={() => void restore(agent)} disabled={restoring !== null} className="outline-button h-8 px-2.5 text-xs">
                  {restoring === agent.id ? <Loader2 className="size-3.5 animate-spin" /> : <RotateCcw className="size-3.5" />}
                  {restoring === agent.id ? 'Restoring…' : 'Restore'}
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}

function StudioDialog() {
  const { state, closeStudio, openStudio, summonDroplet, updateAgent, refreshWorkspace, notify } = useWorkspace();
  const editing = state.agents.find((agent) => agent.id === state.studioAgentId) ?? null;
  const preferred = defaultProvider(state.providers);

  const [config, setConfig] = useState<SuiDropletConfig>(editing?.droplet_config ?? defaultDroplet);
  const [previewStatus, setPreviewStatus] = useState<AgentStatus>(editing?.status ?? 'IDLE');
  const [name, setName] = useState(editing?.name ?? '');
  const [roleTitle, setRoleTitle] = useState(editing?.role_title ?? '');
  const [prompt, setPrompt] = useState(editing?.standing_instructions ?? '');
  const [executionRole, setExecutionRole] = useState<ExecutionRole>(editing?.execution_role ?? 'SPECIALIST');
  const [workspacePath, setWorkspacePath] = useState(editing?.workspace_path ?? '');
  const [accessPolicy, setAccessPolicy] = useState<AccessPolicy>(editing?.access_policy ?? 'ASK_FIRST');
  // `null` means "follow the daemon's default" until the viewer picks something.
  const [chosenProvider, setChosenProvider] = useState<string | null>(editing?.primary_provider ?? null);
  const [chosenModel, setChosenModel] = useState<string | null>(editing?.primary_model ?? null);
  const [customModel, setCustomModel] = useState(false);
  const [effort, setEffort] = useState(editing?.reasoning_effort ?? 'high');
  const [backupModels, setBackupModels] = useState<ModelTarget[]>(editing?.backup_models ?? []);
  const [providerInstanceId, setProviderInstanceId] = useState<string | null>(editing?.primary_provider_instance_id ?? null);
  const [validation, setValidation] = useState<{ tone: 'good' | 'warn' | 'bad'; text: string } | null>(null);
  const [validatingPath, setValidatingPath] = useState(false);
  const [confirmArchive, setConfirmArchive] = useState(false);
  const [archiveBusy, setArchiveBusy] = useState(false);
  const [studioTab, setStudioTab] = useState<StudioTab>('core');

  const dialogRef = useRef<HTMLDivElement>(null);
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const closeRef = useRef<HTMLButtonElement>(null);
  const pressStartedOnBackdrop = useRef(false);
  useDialogFocus(true, closeStudio, dialogRef, closeRef);
  const projects = useProjectsList(true);
  const providerInstances = useProviderInstances(state.connectionMode === 'live');

  const provider = chosenProvider ?? preferred?.provider_id ?? '';
  const capability = state.providers.find((item) => item.provider_id === provider);
  const models = capability?.models ?? [];
  const model = chosenModel ?? models[0] ?? '';
  const typingModel = customModel || models.length === 0;
  const knownPaths = Array.from(new Set(state.agents.map((agent) => agent.workspace_path).filter(Boolean)));
  const pathError = workspacePath.trim() && !isAbsoluteWorkspacePath(workspacePath) ? 'Use an absolute path, like /home/you/projects/app.' : null;
  const live = state.connectionMode === 'live';
  const busy = Boolean(state.busy.summon) || Boolean(editing && state.busy[`agent:${editing.id}`]);

  useEffect(() => {
    setValidation(null);
  }, [workspacePath]);

  const coreMissing = [
    !name.trim() && 'a name',
    !roleTitle.trim() && 'a role title',
    !provider && 'a provider',
    !model.trim() && 'a model',
    !isAbsoluteWorkspacePath(workspacePath) && 'a workspace path',
  ].filter((item): item is string => Boolean(item));
  const policyMissing = [!prompt.trim() && 'standing instructions'].filter((item): item is string => Boolean(item));
  const missing = [...coreMissing, ...policyMissing];
  const firstMissingTab: StudioTab | null = coreMissing.length > 0 ? 'core' : policyMissing.length > 0 ? 'policy' : null;
  const tabMissingCount: Record<StudioTab, number> = {
    core: coreMissing.length,
    look: 0,
    advanced: 0,
    policy: policyMissing.length,
  };

  const update = <K extends keyof SuiDropletConfig>(key: K, value: SuiDropletConfig[K]) => {
    setConfig((current) => ({ ...current, [key]: value }));
  };

  const useAcpProvider = (providerId: string) => {
    setChosenProvider(providerId);
    setChosenModel('default');
    setCustomModel(false);
    setProviderInstanceId(null);
  };

  const validateWorkspacePath = async () => {
    const path = workspacePath.trim();
    if (!isAbsoluteWorkspacePath(path)) {
      setValidation({ tone: 'bad', text: 'Use an absolute path before validating.' });
      return;
    }
    if (state.connectionMode !== 'live') {
      setValidation({ tone: 'warn', text: 'Demo mode cannot inspect the daemon filesystem.' });
      return;
    }
    setValidatingPath(true);
    try {
      const result = await api.validateDir(path);
      setValidation({
        tone: result.valid ? 'good' : 'bad',
        text: result.valid
          ? result.is_git_repo
            ? `Git repo (${result.git_branch ?? 'unknown branch'}) · ${result.canonical_path ?? path}`
            : `Valid directory · ${result.canonical_path ?? path}`
          : result.message || 'Path is not a usable directory.',
      });
    } catch (error) {
      setValidation({ tone: 'bad', text: errorMessage(error, 'Path validation failed.') });
    } finally {
      setValidatingPath(false);
    }
  };

  const updateBackup = (index: number, patch: Partial<ModelTarget>) => {
    setBackupModels((current) => current.map((item, itemIndex) => (itemIndex === index ? { ...item, ...patch } : item)));
  };

  const moveBackup = (index: number, direction: -1 | 1) => {
    setBackupModels((current) => {
      const target = index + direction;
      if (target < 0 || target >= current.length) return current;
      const next = [...current];
      [next[index], next[target]] = [next[target], next[index]];
      return next;
    });
  };

  const addBackup = () => {
    setBackupModels((current) => [...current, { provider, model: model.trim() || 'default', reasoning_effort: effort }]);
  };

  const archiveEditing = async () => {
    if (!editing) return;
    if (isActiveStatus(editing.status)) {
      notify(`${editing.name} is mid-turn. Queue or wait for the active turn before archiving.`, 'error');
      return;
    }
    if (!confirmArchive) {
      setConfirmArchive(true);
      return;
    }
    setArchiveBusy(true);
    try {
      if (state.connectionMode !== 'live') {
        notify('Demo preview: connect to a live daemon to archive droplets.', 'info');
        return;
      }
      await api.archiveAgent(editing.id);
      notify(`${editing.name} archived. Their threads and memory stay recoverable.`, 'success');
      await refreshWorkspace();
      closeStudio();
    } catch (error) {
      notify(errorMessage(error, `Unable to archive ${editing.name}`), 'error');
    } finally {
      setArchiveBusy(false);
      setConfirmArchive(false);
    }
  };

  const submit = async () => {
    if (missing.length > 0) return;
    if (editing) {
      const patch = buildAgentPatch(editing, { name, roleTitle, config, provider, model, access: accessPolicy, workspacePath, instructions: prompt, effort, backupModels, providerInstanceId });
      if (Object.keys(patch).length === 0 || (await updateAgent(editing.id, patch))) closeStudio();
      return;
    }
    await summonDroplet({
      name: name.trim(),
      roleTitle: roleTitle.trim(),
      prompt: prompt.trim(),
      config,
      provider,
      model: model.trim(),
      executionRole,
      workspacePath: workspacePath.trim(),
      accessPolicy,
      reasoningEffort: effort,
      backupModels,
      primaryProviderInstanceId: providerInstanceId,
    });
  };

  const title = editing ? `Editing ${editing.name}` : 'Summon a new droplet';

  const selectStudioTab = (next: StudioTab, focus = false) => {
    setStudioTab(next);
    if (focus) {
      const index = STUDIO_TABS.findIndex((item) => item.key === next);
      tabRefs.current[index]?.focus();
    }
  };

  const onStudioTabListKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const keys = ['ArrowLeft', 'ArrowRight', 'Home', 'End'];
    if (!keys.includes(event.key)) return;
    event.preventDefault();
    const currentIndex = STUDIO_TABS.findIndex((item) => item.key === studioTab);
    const nextIndex = event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? STUDIO_TABS.length - 1
        : (currentIndex + (event.key === 'ArrowRight' ? 1 : -1) + STUDIO_TABS.length) % STUDIO_TABS.length;
    selectStudioTab(STUDIO_TABS[nextIndex].key, true);
  };

  return (
    <div
      className="fixed inset-0 z-[55] flex items-center justify-center bg-slate-950/45 backdrop-blur-[3px] md:p-6"
      onMouseDown={(event) => {
        pressStartedOnBackdrop.current = event.target === event.currentTarget;
      }}
      onClick={(event) => {
        // Only a press that began on the backdrop closes, so a drag out of a field does not.
        if (event.target === event.currentTarget && pressStartedOnBackdrop.current) closeStudio();
      }}
      data-testid="studio-backdrop"
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="studio-title"
        tabIndex={-1}
        className="studio-dialog flex h-full w-full max-w-[1080px] flex-col overflow-hidden bg-surface text-ink shadow-pop md:h-auto md:max-h-[86vh] md:rounded-2xl md:border md:border-line-strong"
      >
        <div className="flex shrink-0 items-center justify-between gap-3 border-b border-line py-2.5 pr-2.5 pl-4 md:pl-5">
          <div className="min-w-0">
            <h2 id="studio-title" className="text-base leading-tight font-semibold tracking-[-0.02em]">3D Droplet Studio</h2>
            <div className="mt-0.5 truncate text-xs text-ink-3">{title} · Core Setup → Look → Advanced → Policy</div>
          </div>
          <button ref={closeRef} type="button" onClick={closeStudio} className="ghost-button size-9 shrink-0 max-md:size-11" aria-label="Close droplet studio">
            <X className="size-5" />
          </button>
        </div>
        <form
          className="flex min-h-0 flex-1 flex-col"
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          <div className="chat-scroll min-h-0 flex-1 overflow-y-auto md:grid md:grid-cols-[300px_minmax(0,1fr)] md:grid-rows-[minmax(0,1fr)] md:overflow-hidden lg:grid-cols-[400px_minmax(0,1fr)]">
            <section className="chat-scroll flex flex-col gap-3 border-b border-line p-4 md:min-h-0 md:overflow-y-auto md:border-r md:border-b-0" aria-label="Live preview">
              <div className="studio-stage relative h-28 min-h-28 shrink-0 overflow-hidden rounded-xl border border-line md:h-[min(340px,36vh)] md:min-h-56">
                <div className="droplet-floor" />
                <DropletView size="hero" config={config} status={previewStatus} spin scale={0.9} className="absolute inset-0" label="Live swaying droplet preview" modal />
                <div className="chip absolute bottom-2.5 left-2.5 bg-surface!">{statusLabel(previewStatus)}</div>
              </div>
              <div>
                <div className="mb-1.5 flex items-baseline justify-between gap-2">
                  <span className="eyebrow">Preview all 15 poses</span>
                  <span className="text-[11px] text-ink-3">doesn’t change the agent</span>
                </div>
                <div className="grid grid-cols-3 gap-1 md:max-lg:grid-cols-2">
                  {AGENT_STATUSES.map((status) => (
                    <button
                      key={status}
                      type="button"
                      onClick={() => setPreviewStatus(status)}
                      aria-pressed={previewStatus === status}
                      title={statusLabel(status)}
                      className={cx(
                        'h-7 truncate rounded-[7px] border px-1.5 text-[11px] transition-colors max-md:h-9',
                        previewStatus === status ? 'border-transparent bg-primary font-semibold text-on-primary' : 'border-line bg-surface font-medium text-ink-2 hover:border-line-strong hover:text-ink',
                      )}
                    >
                      {statusLabel(status)}
                    </button>
                  ))}
                </div>
              </div>
            </section>

            <div className="chat-scroll flex flex-col gap-5 p-4 md:min-h-0 md:overflow-y-auto md:p-5">
              <div className="sticky top-0 z-10 -mx-1 overflow-x-auto bg-surface px-1 pb-2" role="tablist" aria-label="Droplet studio sections" onKeyDown={onStudioTabListKeyDown}>
                <div className="flex min-w-max gap-1 rounded-xl bg-sunken p-1">
                  {STUDIO_TABS.map((item, index) => {
                    const selected = studioTab === item.key;
                    const missingCount = tabMissingCount[item.key];
                    return (
                      <button
                        key={item.key}
                        ref={(node) => { tabRefs.current[index] = node; }}
                        type="button"
                        role="tab"
                        id={`studio-tab-${item.key}`}
                        aria-selected={selected}
                        aria-controls={`studio-panel-${item.key}`}
                        tabIndex={selected ? 0 : -1}
                        onClick={() => selectStudioTab(item.key)}
                        className={cx(
                          'inline-flex min-h-11 items-center gap-1.5 rounded-[10px] px-3.5 text-[13px] font-semibold whitespace-nowrap transition-colors md:min-h-10',
                          selected ? 'bg-surface text-ink shadow-sm' : 'text-ink-3 hover:bg-hover hover:text-ink',
                        )}
                      >
                        {item.label}
                        {missingCount > 0 && (
                          <span
                            aria-hidden="true"
                            className="inline-flex size-4 items-center justify-center rounded-full bg-warn-soft text-[10px] font-bold text-warn"
                            title={`${missingCount} required field${missingCount === 1 ? '' : 's'} remaining`}
                          >
                            {missingCount}
                          </span>
                        )}
                      </button>
                    );
                  })}
                </div>
              </div>

              <StudioTabPanel tab="core" activeTab={studioTab}>
                <section>
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <h3 className="section-title">Core setup</h3>
                    {editing && (
                      <button type="button" onClick={() => openStudio(null)} className="ghost-button h-9 px-2 text-xs max-md:min-h-11">
                        <Copy className="size-3.5" /> Summon another
                      </button>
                    )}
                  </div>
                  <div className="mt-3 grid gap-3 sm:grid-cols-2">
                    <label className="field-label">Name
                      <input value={name} onChange={(event) => setName(event.target.value)} placeholder="Nami" className="field" />
                    </label>
                    <label className="field-label">Role title
                      <input value={roleTitle} onChange={(event) => setRoleTitle(event.target.value)} placeholder="Mobile QA Specialist" className="field" />
                    </label>
                  </div>

                  <fieldset className="mt-3" disabled={Boolean(editing)}>
                    <legend className="text-xs font-medium text-ink-2">Execution role</legend>
                    <div className="mt-1.5 grid grid-cols-2 gap-1.5">
                      {ROLES.map((role) => (
                        <label key={role.key} className={cx('role-option cursor-pointer rounded-[10px] border p-2.5 transition-colors', executionRole === role.key ? 'border-accent-bright bg-accent-soft' : 'border-line bg-surface hover:border-line-strong', editing && 'cursor-not-allowed opacity-60')}>
                          <input type="radio" name="execution-role" value={role.key} checked={executionRole === role.key} onChange={() => setExecutionRole(role.key)} className="sr-only" />
                          <span className="block text-[12.5px] font-semibold text-ink">{role.label}</span>
                          <span className="block text-[11.5px] text-ink-3">{role.hint}</span>
                        </label>
                      ))}
                    </div>
                  </fieldset>

                  <div className="mt-3 grid gap-2 sm:grid-cols-[minmax(0,1fr)_auto] sm:items-end">
                    <label className="field-label">
                      <span>Project quick-fill <span className={optional}>optional</span></span>
                      <select
                        value=""
                        onChange={(event) => {
                          const project = projects.projects.find((item) => item.id === event.target.value);
                          if (project) setWorkspacePath(project.repo_path);
                        }}
                        className="field"
                      >
                        <option value="">Choose a project repository…</option>
                        {projects.projects.map((project) => <option key={project.id} value={project.id}>{project.name} · {project.repo_path}</option>)}
                      </select>
                    </label>
                    <div className="hint flex items-center gap-1 pb-2"><FolderKanban className="size-3.5 text-accent" /> fills workspace path</div>
                  </div>
                  <div className="mt-2 grid gap-2 sm:grid-cols-[minmax(0,1fr)_auto] sm:items-end">
                    <label className="field-label">
                      <span>Workspace path <span className={optional}>on the daemon host</span></span>
                      <input
                        value={workspacePath}
                        onChange={(event) => setWorkspacePath(event.target.value)}
                        list="studio-workspace-paths"
                        placeholder="/home/you/projects/my-repo"
                        spellCheck={false}
                        aria-invalid={Boolean(pathError)}
                        className="field font-mono md:text-[12.5px]!"
                      />
                    </label>
                    <button type="button" onClick={() => void validateWorkspacePath()} disabled={validatingPath || !workspacePath.trim()} className="outline-button h-10 px-3 text-xs max-md:min-h-11">
                      {validatingPath ? <Loader2 className="size-3.5 animate-spin" /> : <ShieldCheck className="size-3.5" />}
                      {validatingPath ? 'Validating…' : 'Validate Path'}
                    </button>
                  </div>
                  <datalist id="studio-workspace-paths">
                    {knownPaths.map((path) => <option key={path} value={path} />)}
                  </datalist>
                  {pathError && <p className="mt-1 text-xs text-bad">{pathError}</p>}
                  {validation && <p role="status" className={cx('mt-1 rounded-lg px-2.5 py-1.5 text-xs', validation.tone === 'good' && 'bg-good-soft text-good', validation.tone === 'warn' && 'bg-warn-soft text-warn', validation.tone === 'bad' && 'bg-bad-soft text-bad')}>{validation.text}</p>}

                  <PanelError panel="providers" className="mt-3" />
                  <div className="mt-3 grid gap-3 sm:grid-cols-2">
                    <label className="field-label">Provider
                      <select
                        value={provider}
                        onChange={(event) => {
                          setChosenProvider(event.target.value);
                          setChosenModel(null);
                          setCustomModel(false);
                          setProviderInstanceId(null);
                        }}
                        className="field"
                      >
                        {!provider && <option value="">No installed provider</option>}
                        {provider && !capability && <option value={provider}>{provider} (current)</option>}
                        {state.providers.filter((item) => item.provider_id !== 'mock' || item.provider_id === provider).map((item) => (
                          <option key={item.provider_id} value={item.provider_id} disabled={!item.binary_available && item.provider_id !== provider}>
                            {item.display_name}{item.binary_available ? '' : ' — CLI not found'}
                          </option>
                        ))}
                      </select>
                    </label>
                    <label className="field-label">Model
                      {!typingModel ? (
                        <select
                          value={model}
                          onChange={(event) => {
                            if (event.target.value === CUSTOM_MODEL) {
                              setCustomModel(true);
                              setChosenModel('');
                            } else setChosenModel(event.target.value);
                          }}
                          className="field"
                        >
                          {model && !models.includes(model) && <option value={model}>{model} (current)</option>}
                          {models.map((item) => <option key={item} value={item}>{item}</option>)}
                          <option value={CUSTOM_MODEL}>Type a model id…</option>
                        </select>
                      ) : (
                        <input value={model} onChange={(event) => setChosenModel(event.target.value)} placeholder="model id" spellCheck={false} className="field" />
                      )}
                    </label>
                  </div>
                  {live && !preferred && !state.panelErrors.providers && (
                    <p role="alert" className="mt-2 rounded-lg bg-warn-soft px-3 py-2 text-xs text-warn">
                      No provider CLI was detected on the daemon host. Install one (for example Claude Code or Codex), then refresh.
                    </p>
                  )}
                </section>
              </StudioTabPanel>

              <StudioTabPanel tab="look" activeTab={studioTab}>
                <Step number={1} title="Shape">
                  <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-3 xl:grid-cols-5">
                    {shapes.map((shape) => (
                      <OptionButton key={shape.key} selected={config.shape === shape.key} hint={shape.hint} onClick={() => update('shape', shape.key)} className="flex flex-col items-center gap-1 px-1.5 py-2 text-center">
                        <ShapeGlyph shape={shape.key} color={config.primary_color} />
                        <span className="text-xs leading-tight">{shape.label}</span>
                      </OptionButton>
                    ))}
                  </div>
                </Step>
                <Step number={2} title="Material">
                  <div className="grid grid-cols-2 gap-1.5">
                    {materials.map((material) => (
                      <OptionButton key={material.key} selected={config.material === material.key} onClick={() => update('material', material.key)} className="flex items-center gap-2.5 p-2">
                        <span className="size-8 shrink-0 rounded-full shadow-sm" style={{ background: swatch(material.key, config.primary_color) }} aria-hidden />
                        <span className="min-w-0">
                          <span className="block leading-tight">{material.label}</span>
                          <span className="block truncate text-[11px] leading-snug font-normal text-ink-3">{material.hint}</span>
                        </span>
                      </OptionButton>
                    ))}
                  </div>
                </Step>
                <Step number={3} title="Color & Core Glow">
                  <div className="grid grid-cols-3 gap-1.5">
                    {([
                      ['primary_color', 'Body'],
                      ['core_glow_color', 'Core Glow'],
                      ['accent_color', 'Accent'],
                    ] as const).map(([key, text]) => (
                      <label key={key} className="flex min-w-0 cursor-pointer items-center gap-2 rounded-[10px] border border-line p-1.5 text-xs font-semibold text-ink hover:border-line-strong">
                        <input type="color" value={config[key]} onChange={(event) => update(key, event.target.value)} className="size-8 shrink-0 cursor-pointer rounded-lg border-0 bg-transparent p-0" />
                        <span className="min-w-0">
                          <span className="block truncate leading-tight">{text}</span>
                          <span className="block truncate font-mono text-[10.5px] font-normal text-ink-3 uppercase">{config[key]}</span>
                        </span>
                      </label>
                    ))}
                  </div>
                </Step>
                <Step number={4} title="Eye Expression & Props">
                  <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
                    {RESTING_EXPRESSIONS.map((expression) => (
                      <OptionButton key={expression} selected={config.resting_expression === expression} hint={EXPRESSION_HINTS[expression]} onClick={() => update('resting_expression', expression)} className="flex flex-col items-center gap-1.5 px-1.5 py-2">
                        <ExpressionGlyph expression={expression} color={config.primary_color} />
                        <span className="text-xs leading-tight">{label(expression)}</span>
                      </OptionButton>
                    ))}
                  </div>
                  <div className="mt-3 grid gap-2.5 sm:grid-cols-3">
                    <label className="field-label">Headgear
                      <select value={config.headgear} onChange={(event) => update('headgear', event.target.value as DropletHeadgear)} className="field">
                        {headgear.map((item) => <option key={item} value={item}>{label(item)}</option>)}
                      </select>
                    </label>
                    <label className="field-label">Eyewear
                      <select value={config.eyewear} onChange={(event) => update('eyewear', event.target.value as DropletEyewear)} className="field">
                        {eyewear.map((item) => <option key={item} value={item}>{label(item)}</option>)}
                      </select>
                    </label>
                    <label className="field-label">Particles
                      <select value={config.particles} onChange={(event) => update('particles', event.target.value as DropletParticles)} className="field">
                        {particles.map((item) => <option key={item} value={item}>{label(item)}</option>)}
                      </select>
                    </label>
                  </div>
                </Step>
                <div className="flex justify-end border-t border-line pt-3">
                  <button type="button" onClick={() => setConfig(defaultDroplet)} className="outline-button h-9 px-3 max-md:min-h-11" title="Reset the droplet’s look to the default">
                    <RotateCcw className="size-3.5" /> Reset look
                  </button>
                </div>
              </StudioTabPanel>

              <StudioTabPanel tab="advanced" activeTab={studioTab}>
                <section>
                  <h3 className="section-title mb-3">Advanced routing</h3>
                  <div className="grid gap-3 sm:grid-cols-2">
                    <label className="field-label">Primary provider instance
                      <select value={providerInstanceId ?? ''} onChange={(event) => {
                        const nextId = event.target.value || null;
                        setProviderInstanceId(nextId);
                        const next = providerInstances.instances.find((item) => item.id === nextId);
                        if (next) {
                          setChosenProvider(next.provider_id);
                          if (next.default_model) setChosenModel(next.default_model);
                          if (next.default_reasoning_effort) setEffort(next.default_reasoning_effort);
                        }
                      }} className="field">
                        <option value="">Legacy provider CLI</option>
                        {providerInstances.instances.filter((item) => item.enabled).map((item) => (
                          <option key={item.id} value={item.id}>{item.display_name} · {item.provider_id}{item.account_label ? ` · ${item.account_label}` : ''}</option>
                        ))}
                        {providerInstanceId && !providerInstances.instances.some((item) => item.id === providerInstanceId) && <option value={providerInstanceId}>Current provider instance</option>}
                      </select>
                    </label>
                    <label className="field-label">Reasoning effort
                      <select value={effort} onChange={(event) => setEffort(event.target.value)} className="field">
                        {REASONING_EFFORTS.map((item) => <option key={item} value={item}>{item}</option>)}
                      </select>
                    </label>
                  </div>
                </section>

                <section className="rounded-xl border border-line bg-surface p-3" aria-labelledby="backup-models-title">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <h4 id="backup-models-title" className="text-[13px] font-semibold text-ink">Backup failover models</h4>
                      <p className="hint mt-0.5">Tried in order when the primary provider is exhausted or unavailable.</p>
                    </div>
                    <button type="button" onClick={addBackup} className="outline-button h-8 px-2.5 text-xs"><Plus className="size-3.5" /> Add backup</button>
                  </div>
                  {backupModels.length === 0 && <p className="inset mt-2 p-2.5 text-xs text-ink-3">No failover chain yet — the primary model is the only target.</p>}
                  <div className="mt-2 grid gap-2">
                    {backupModels.map((target, index) => (
                      <div key={index} className="grid gap-2 rounded-lg bg-sunken p-2 md:grid-cols-[1fr_1fr_0.7fr_auto] md:items-end">
                        <label className="field-label text-[11px]">Provider
                          <input value={target.provider} onChange={(event) => updateBackup(index, { provider: event.target.value })} spellCheck={false} className="field h-9 font-mono text-xs" />
                        </label>
                        <label className="field-label text-[11px]">Model
                          <input value={target.model} onChange={(event) => updateBackup(index, { model: event.target.value })} spellCheck={false} className="field h-9 font-mono text-xs" />
                        </label>
                        <label className="field-label text-[11px]">Effort
                          <select value={target.reasoning_effort} onChange={(event) => updateBackup(index, { reasoning_effort: event.target.value })} className="field h-9 text-xs">
                            {REASONING_EFFORTS.map((item) => <option key={item} value={item}>{item}</option>)}
                          </select>
                        </label>
                        <div className="flex gap-1 max-md:min-h-11">
                          <button type="button" onClick={() => moveBackup(index, -1)} disabled={index === 0} className="ghost-button size-9" aria-label={`Move backup ${index + 1} up`}><ArrowUp className="size-3.5" /></button>
                          <button type="button" onClick={() => moveBackup(index, 1)} disabled={index === backupModels.length - 1} className="ghost-button size-9" aria-label={`Move backup ${index + 1} down`}><ArrowDown className="size-3.5" /></button>
                          <button type="button" onClick={() => setBackupModels((current) => current.filter((_, itemIndex) => itemIndex !== index))} className="ghost-button size-9 text-bad" aria-label={`Remove backup ${index + 1}`}><Trash2 className="size-3.5" /></button>
                        </div>
                      </div>
                    ))}
                  </div>
                </section>

                <AcpRegistryPicker currentProvider={provider} onUseAgent={useAcpProvider} />
              </StudioTabPanel>

              <StudioTabPanel tab="policy" activeTab={studioTab}>
                <section>
                  <h3 className="section-title mb-3">Policy & instructions</h3>
                  <label className="field-label">Access policy
                    <select value={accessPolicy} onChange={(event) => setAccessPolicy(event.target.value as AccessPolicy)} className="field">
                      {ACCESS_POLICIES.map((item) => <option key={item} value={item}>{ACCESS_POLICY_LABELS[item].label}</option>)}
                    </select>
                  </label>
                  <p className={cx('mt-1 text-xs', accessPolicy === 'FULL_AUTO_MERGE' ? 'text-warn' : 'text-ink-3')}>{ACCESS_POLICY_LABELS[accessPolicy].hint}</p>

                  <label className="field-label mt-4">Standing instructions
                    <textarea
                      value={prompt}
                      onChange={(event) => setPrompt(event.target.value)}
                      placeholder="Verify mobile UI parity with browser and emulator evidence before asking me."
                      rows={4}
                      className="field resize-none"
                    />
                  </label>
                  {editing && <p className="hint mt-2">Workspace, instructions, provider account, effort, and failover chain can be changed safely; execution role remains a summon-time security boundary.</p>}
                </section>
              </StudioTabPanel>

              <ArchivedDropletsSection />
            </div>
          </div>

          {/* Outside every scroll container, so the way out and the way forward never leave the screen. */}
          <footer className="flex shrink-0 flex-wrap items-center gap-x-2 gap-y-1.5 border-t border-line bg-surface px-3 py-2.5 pb-[max(0.625rem,env(safe-area-inset-bottom))] md:px-5 md:py-3">
            {editing && (
              <button type="button" onClick={() => void archiveEditing()} disabled={archiveBusy} className={cx('danger-solid h-9 px-3 max-md:h-11', confirmArchive && 'ring-2 ring-warn')} title="Archive this droplet without deleting its history">
                {archiveBusy ? <Loader2 className="size-3.5 animate-spin" /> : <Archive className="size-3.5" />}
                {archiveBusy ? 'Archiving…' : confirmArchive ? 'Confirm archive' : 'Archive droplet'}
              </button>
            )}
            <span className="flex min-w-0 items-center gap-2 text-xs text-ink-3 max-md:order-first max-md:w-full md:ml-2 md:flex-1" title={missing.length > 0 ? `Still needs ${missing.join(', ')}.` : undefined}>
              {missing.length > 0 && (
                <>
                  <span className="min-w-0 truncate">Still needs {missing.join(', ')}.</span>
                  {firstMissingTab && studioTab !== firstMissingTab && (
                    <button
                      type="button"
                      onClick={() => selectStudioTab(firstMissingTab, true)}
                      className="shrink-0 font-semibold text-accent underline underline-offset-2 hover:text-ink"
                    >
                      Go to {firstMissingTab === 'core' ? 'Core Setup' : 'Policy & Instructions'}
                    </button>
                  )}
                </>
              )}
            </span>
            <div className="ml-auto flex items-center gap-2">
              <button type="button" onClick={closeStudio} className="outline-button h-9 px-3.5 max-md:h-11">
                Cancel
              </button>
              <button type="submit" disabled={busy || missing.length > 0} className="cute-button h-9 px-4 max-md:h-11">
                {editing ? <Save className="size-4" /> : <Plus className="size-4" />}
                {busy ? 'Working…' : editing ? 'Save Changes' : 'Summon Droplet'}
              </button>
            </div>
          </footer>
        </form>
      </div>
    </div>
  );
}

export function DropletStudio() {
  const { state } = useWorkspace();
  if (!state.studioOpen) return null;
  // Closing unmounts the dialog and the key changes with the subject, so the form always starts fresh.
  return <StudioDialog key={state.studioAgentId ?? 'new'} />;
}
