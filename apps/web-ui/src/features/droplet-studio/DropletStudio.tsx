import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { Archive, ArrowDown, ArrowUp, CheckCircle2, Copy, Download, FolderKanban, FolderOpen, Loader2, LogIn, Plus, RefreshCw, RotateCcw, Save, ShieldCheck, Trash2, X } from 'lucide-react';
import { DropletView } from '../../components/sui-droplet-3d';
import { CssDroplet } from '../../components/sui-droplet-3d/CssDroplet';
import { PanelError } from '../../components/ui/PanelError';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { useSelectedInView } from '../../hooks/useSelectedInView';
import { api } from '../../lib/api';
import { defaultDroplet } from '../../lib/demo-data';
import { handleHorizontalTabKeys } from '../../lib/tab-navigation';
import { cx, isActiveStatus } from '../../lib/utils';
import {
  ACCESS_POLICIES,
  ACCESS_POLICY_LABELS,
  DEFAULT_MAX_CHILD_SUMMARY_CHARS,
  DELEGATION_STRATEGIES,
  DELEGATION_STRATEGY_LABELS,
  MAX_MAX_CHILD_SUMMARY_CHARS,
  MIN_MAX_CHILD_SUMMARY_CHARS,
  clampMaxChildSummaryChars,
  firstAvailableProvider,
  isAbsoluteWorkspacePath,
  normalizeDelegationStrategy,
} from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import {
  AGENT_STATUSES,
  RESTING_EXPRESSIONS,
  type AccessPolicy,
  type Agent,
  type AgentStatus,
  type DelegationStrategy,
  type DropletEyewear,
  type DropletHeadgear,
  type DropletMaterial,
  type DropletParticles,
  type DropletShape,
  type ExecutionRole,
  type LinkedEnvironmentSummaryDto,
  type ModelTarget,
  type ProbeProviderModelsResponse,
  type ProjectCandidate,
  type RestingExpression,
  type ProviderCapability,
  type ProviderInstance,
  type SuiDropletConfig,
  type UpdateAgentRequest,
} from '../../types/protocol';
import { AcpRegistryPicker } from './AcpRegistryPicker';
import { useProjectsList } from '../projects/useProjectsList';
import { FolderPicker, type PickedFolder } from '../projects/FolderPicker';
import { demoBrowseDir } from '../projects/demo-fs';
import { useFsOperations } from '../projects/fs-operations';
import { useProviderInstances } from '../providers/useProviderInstances';
import { ProviderLoginModal } from '../settings/ProviderLoginModal';

const shapes: Array<{ key: DropletShape; label: string; hint: string }> = [
  { key: 'classic_tear', label: 'Classic tear', hint: 'Soft timeless droplet' },
  { key: 'chubby_mochi', label: 'Chubby mochi', hint: 'Round and squishy' },
  { key: 'aqua_jellyfish', label: 'Aqua jellyfish', hint: 'Dreamy scalloped skirt' },
  { key: 'rain_spirit', label: 'Rain spirit', hint: 'Slender gentle spirit' },
  { key: 'sui_dragon_chibi', label: 'Sui dragon chibi', hint: 'Tiny guardian dragon' },
];

const materials: Array<{ key: DropletMaterial; label: string; hint: string }> = [
  { key: 'aqua_glass', label: 'Aqua glass', hint: 'Clear water, glowing heart' },
  { key: 'jelly_slime', label: 'Jelly slime', hint: 'Glossy, extra bounce' },
  { key: 'plush_felt', label: 'Plush felt', hint: 'Soft matte velvet' },
  { key: 'cyber_mercury', label: 'Cyber mercury', hint: 'Liquid chrome' },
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

function MiniDropletPreview({ config, className, live = false }: { config: SuiDropletConfig; className?: string; live?: boolean }) {
  return (
    <span className={cx('relative block size-12 shrink-0 overflow-visible', className)} aria-hidden="true">
      {live ? (
        <DropletView size="sm" config={config} status="IDLE" scale={0.9} modal className="absolute inset-0" label="" />
      ) : (
        <CssDroplet config={config} status="IDLE" compact scale={0.9} />
      )}
    </span>
  );
}

const headgear: Array<{ key: DropletHeadgear; label: string }> = [
  { key: 'none', label: 'None' },
  { key: 'lotus_leaf', label: 'Lily pad' },
  { key: 'dev_headphones', label: 'Headphones' },
  { key: 'builder_helmet', label: 'Builder helmet' },
  { key: 'ice_crown', label: 'Ice crown' },
  { key: 'bot_antenna', label: 'Bot antenna' },
];
const eyewear: Array<{ key: DropletEyewear; label: string }> = [
  { key: 'none', label: 'None' },
  { key: 'nerd_glasses', label: 'Glasses' },
  { key: 'pixel_shades', label: 'Pixel shades' },
  { key: 'cyber_visor', label: 'Cyber visor' },
];
const particles: Array<{ key: DropletParticles; label: string }> = [
  { key: 'none', label: 'None' },
  { key: 'bubbles', label: 'Bubbles' },
  { key: 'sparkles', label: 'Sparkles' },
  { key: 'orbit_drops', label: 'Orbiting drops' },
];

const ROLES: Array<{ key: ExecutionRole; label: string; hint: string }> = [
  { key: 'ORCHESTRATOR', label: 'Orchestrator', hint: 'Plans work and delegates to others' },
  { key: 'SPECIALIST', label: 'Specialist', hint: 'Focuses on doing one kind of work' },
];

const CUSTOM_MODEL = '__custom__';
const REASONING_EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];
const INTERACTIVE_AUTH_PROVIDERS = new Set([
  'acp:antigravity-acp',
  'acp:claude-acp',
  'acp:codex-acp',
  'acp:opencode',
  'acp:gemini',
  'claude-code',
  'codex',
  'opencode',
]);

function isHashlessInstallError(error: unknown): boolean {
  return /does not declare sha256|hashless|allow_unverified_hashless/i.test(errorMessage(error, ''));
}

function isAuthRequiredWarning(warning: string | null | undefined): boolean {
  return Boolean(
    warning
      && /not signed in|sign in to|not authenticated|unauthenticated|authentication required|login required/i.test(warning),
  );
}

function sameModelTargets(a: ModelTarget[], b: ModelTarget[]): boolean {
  return a.length === b.length && a.every((item, index) => item.provider === b[index]?.provider && item.model === b[index]?.model && item.reasoning_effort === b[index]?.reasoning_effort);
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function normalizeRepoPath(path: string): string {
  const trimmed = path.trim().replace(/[\\/]+$/, '');
  return trimmed || path.trim();
}

function label(value: string): string {
  const words = value.toLowerCase().replaceAll('_', ' ');
  return words.charAt(0).toUpperCase() + words.slice(1);
}

function poseLabel(status: AgentStatus): string {
  return status === 'NEEDS_YOU' ? 'Needs You' : label(status);
}

function RequiredTag() {
  return <span className="rounded-md bg-accent-soft px-1.5 py-0.5 text-[10px] font-semibold text-accent">required</span>;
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
    delegationStrategy?: DelegationStrategy;
    maxChildSummaryChars?: number;
    workspacePath?: string;
    instructions?: string;
    effort?: string;
    backupModels?: ModelTarget[];
    providerInstanceId?: string | null;
    targetEnvironmentId?: string | null;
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
  if (next.targetEnvironmentId !== undefined && (next.targetEnvironmentId || null) !== (agent.target_environment_id ?? null)) {
    patch.target_environment_id = next.targetEnvironmentId || '';
  }
  if (next.model.trim() !== agent.primary_model) patch.primary_model = next.model.trim();
  if (next.effort && next.effort !== agent.reasoning_effort) patch.reasoning_effort = next.effort;
  if (next.backupModels && !sameModelTargets(next.backupModels, agent.backup_models ?? [])) patch.backup_models = next.backupModels;
  if (next.access !== agent.access_policy) patch.access_policy = next.access;
  const currentStrategy = normalizeDelegationStrategy(agent.delegation_policy?.strategy);
  const currentMaxChildSummary = clampMaxChildSummaryChars(agent.delegation_policy?.max_child_summary_chars);
  const nextStrategy = next.delegationStrategy ?? currentStrategy;
  const nextMaxChildSummary =
    next.maxChildSummaryChars !== undefined
      ? clampMaxChildSummaryChars(next.maxChildSummaryChars)
      : currentMaxChildSummary;
  if (nextStrategy !== currentStrategy || nextMaxChildSummary !== currentMaxChildSummary) {
    patch.delegation_policy = {
      ...agent.delegation_policy,
      strategy: nextStrategy,
      max_child_summary_chars: nextMaxChildSummary,
    };
  }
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
    <section className="rounded-2xl border border-line bg-raised p-3 shadow-card">
      <h3 className="section-title mb-2.5 flex items-center gap-2">
        <span className="grid size-5 place-items-center rounded-full bg-accent-soft font-mono text-[10.5px] font-semibold text-accent ring-1 ring-accent-line">{number}</span> {title}
      </h3>
      {children}
    </section>
  );
}

type StudioTab = 'core' | 'look' | 'advanced' | 'policy';

const STUDIO_TABS: Array<{ key: StudioTab; label: string }> = [
  { key: 'core', label: 'Core setup' },
  { key: 'look', label: 'Look' },
  { key: 'advanced', label: 'Advanced' },
  { key: 'policy', label: 'Policy & instructions' },
];

function StudioTabPanel({ tab, activeTab, children }: { tab: StudioTab; activeTab: StudioTab; children: ReactNode }) {
  const active = tab === activeTab;
  return (
    <div
      role="tabpanel"
      id={`studio-panel-${tab}`}
      aria-labelledby={`studio-tab-${tab}`}
      inert={!active}
      hidden={!active}
      className={active ? 'grid gap-5' : 'hidden'}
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
  const [loadError, setLoadError] = useState<string | null>(null);
  const [restoring, setRestoring] = useState<string | null>(null);
  const live = state.connectionMode === 'live';

  const load = async () => {
    if (!live) return;
    setLoading(true);
    setLoadError(null);
    try {
      const agents = await api.listAgents(true);
      setArchived(agents.filter((agent) => agent.hidden_at));
    } catch (error) {
      setArchived([]);
      setLoadError(errorMessage(error, 'Archived droplets could not be loaded.'));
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
        <span className="chip">{open ? 'Hide archived' : 'Show archived'}</span>
      </button>
      {open && (
        <div className="border-t border-line p-3">
          {!live && <p className="hint">Archived droplets are available when connected to a live daemon.</p>}
          {live && loading && <p className="hint">Loading archived droplets…</p>}
          {live && loadError && (
            <div role="alert" className="rounded-lg bg-bad-soft px-3 py-2 text-xs text-bad">
              {loadError} <button type="button" onClick={() => void load()} className="font-semibold underline underline-offset-2">Retry</button>
            </div>
          )}
          {live && !loading && !loadError && archived.length === 0 && <p className="inset p-3 text-center text-xs text-ink-3">No archived droplets right now.</p>}
          <ul className="grid gap-2">
            {archived.map((agent) => (
              <li key={agent.id} className="inset flex flex-wrap items-center gap-2 p-2.5">
                <span className="min-w-0 flex-1">
                  <span className="block break-words text-[13px] font-semibold text-ink">{agent.name}</span>
                  <span className="block break-words text-[11.5px] text-ink-3">{agent.role_title} · archived {agent.hidden_at ? new Date(agent.hidden_at).toLocaleDateString() : 'recently'}</span>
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
  const { state, closeStudio, requestCloseStudio, cancelStudioCloseGuard, setStudioDirty, openStudio, summonDroplet, updateAgent, refreshWorkspace, notify } = useWorkspace();
  const editing = state.agents.find((agent) => agent.id === state.studioAgentId) ?? null;
  const prefill = editing ? null : state.studioPrefill;
  const preferred = defaultProvider(state.providers);

  const [config, setConfig] = useState<SuiDropletConfig>(editing?.droplet_config ?? defaultDroplet);
  const [previewStatus, setPreviewStatus] = useState<AgentStatus>(editing?.status ?? 'IDLE');
  const [name, setName] = useState(editing?.name ?? '');
  const [roleTitle, setRoleTitle] = useState(editing?.role_title ?? '');
  const [prompt, setPrompt] = useState(editing?.standing_instructions ?? '');
  const [executionRole, setExecutionRole] = useState<ExecutionRole>(editing?.execution_role ?? 'SPECIALIST');
  const [workspacePath, setWorkspacePath] = useState(editing?.workspace_path ?? prefill?.workspacePath ?? '');
  const [selectedProjectId, setSelectedProjectId] = useState(prefill?.projectId ?? '');
  const [selectedDiscoveredPath, setSelectedDiscoveredPath] = useState('');
  const [browseOpen, setBrowseOpen] = useState(false);
  const [accessPolicy, setAccessPolicy] = useState<AccessPolicy>(editing?.access_policy ?? 'ASK_FIRST');
  const [delegationStrategy, setDelegationStrategy] = useState<DelegationStrategy>(
    normalizeDelegationStrategy(editing?.delegation_policy?.strategy),
  );
  const [maxChildSummaryInput, setMaxChildSummaryInput] = useState<string>(
    String(clampMaxChildSummaryChars(editing?.delegation_policy?.max_child_summary_chars ?? DEFAULT_MAX_CHILD_SUMMARY_CHARS)),
  );
  // `null` means "follow the daemon's default" until the viewer picks something.
  const [chosenProvider, setChosenProvider] = useState<string | null>(editing?.primary_provider ?? null);
  const [chosenModel, setChosenModel] = useState<string | null>(editing?.primary_model ?? null);
  const [customModel, setCustomModel] = useState(false);
  const [effort, setEffort] = useState(editing?.reasoning_effort ?? 'high');
  const [backupModels, setBackupModels] = useState<ModelTarget[]>(editing?.backup_models ?? []);
  const [providerInstanceId, setProviderInstanceId] = useState<string | null>(editing?.primary_provider_instance_id ?? null);
  const [targetEnvironmentId, setTargetEnvironmentId] = useState<string>(editing?.target_environment_id ?? '');
  const [linkedEnvs, setLinkedEnvs] = useState<LinkedEnvironmentSummaryDto[]>([]);
  const [remoteProviders, setRemoteProviders] = useState<ProviderCapability[]>([]);
  const [remoteProvidersLoading, setRemoteProvidersLoading] = useState(false);
  const remoteProvidersGenRef = useRef(0);
  const [validation, setValidation] = useState<{ tone: 'good' | 'warn' | 'bad'; text: string } | null>(null);
  const [validatingPath, setValidatingPath] = useState(false);
  const [confirmArchive, setConfirmArchive] = useState(false);
  const [archiveBusy, setArchiveBusy] = useState(false);
  const [studioTab, setStudioTab] = useState<StudioTab>('core');
  const [summonAnotherGuardOpen, setSummonAnotherGuardOpen] = useState(false);

  const dialogRef = useRef<HTMLDivElement>(null);
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const tabListRef = useRef<HTMLDivElement>(null);
  useSelectedInView(tabListRef, studioTab);
  const closeRef = useRef<HTMLButtonElement>(null);
  const keepEditingRef = useRef<HTMLButtonElement>(null);
  const pressStartedOnBackdrop = useRef(false);
  const projects = useProjectsList(true);
  const fs = useFsOperations(targetEnvironmentId || null);
  const providerInstances = useProviderInstances(state.connectionMode === 'live');
  const live = state.connectionMode === 'live';
  const activeTargetEnv = targetEnvironmentId
    ? linkedEnvs.find((env) => env.id === targetEnvironmentId) ?? null
    : null;
  const effectiveProviders = targetEnvironmentId ? remoteProviders : state.providers;
  const effectivePreferred = defaultProvider(effectiveProviders);

  const [discoveredRepos, setDiscoveredRepos] = useState<ProjectCandidate[]>([]);
  const [discoveredHost, setDiscoveredHost] = useState<string>('');
  const [discoverLoading, setDiscoverLoading] = useState(false);
  const discoverGenerationRef = useRef(0);

  const [probedByProvider, setProbedByProvider] = useState<Record<string, ProbeProviderModelsResponse>>({});
  const [probingProvider, setProbingProvider] = useState<string | null>(null);
  const [installingProvider, setInstallingProvider] = useState<string | null>(null);
  const [installError, setInstallError] = useState<{ providerId: string; message: string } | null>(null);
  const [hashlessInstallPrompt, setHashlessInstallPrompt] = useState<{
    providerId: string;
    agentId: string;
    displayName: string;
    message: string;
  } | null>(null);
  const [startingSignIn, setStartingSignIn] = useState(false);
  const [signInError, setSignInError] = useState<string | null>(null);
  const [loginInstance, setLoginInstance] = useState<ProviderInstance | null>(null);
  const actionGenerationRef = useRef(0);
  const probeGenerationRef = useRef(0);
  const validateGenerationRef = useRef(0);
  const activeValidationPathRef = useRef<string | null>(null);
  const providersRef = useRef(effectiveProviders);
  providersRef.current = effectiveProviders;
  const autoProbedRef = useRef<Set<string>>(new Set());
  const studioCreatedInstanceIdRef = useRef<string | null>(null);
  const loginInstanceRef = useRef<ProviderInstance | null>(null);
  loginInstanceRef.current = loginInstance;

  const cleanupAbandonedStudioInstance = (candidate?: ProviderInstance | null) => {
    const createdId = studioCreatedInstanceIdRef.current;
    if (!createdId) return;
    if (candidate && candidate.id === createdId && (candidate.auth_state === 'signed_in' || candidate.has_api_key)) {
      studioCreatedInstanceIdRef.current = null;
      return;
    }
    studioCreatedInstanceIdRef.current = null;
    if (mountedRef.current) {
      setProviderInstanceId((current) => (current === createdId ? null : current));
    }
    void api.deleteProviderInstance(createdId)
      .catch(() => undefined)
      .finally(() => {
        if (mountedRef.current) void providerInstances.reload();
      });
  };

  useEffect(() => () => {
    const createdId = studioCreatedInstanceIdRef.current;
    if (!createdId) return;
    const latest = loginInstanceRef.current;
    if (latest && latest.id === createdId && (latest.auth_state === 'signed_in' || latest.has_api_key)) {
      studioCreatedInstanceIdRef.current = null;
      return;
    }
    studioCreatedInstanceIdRef.current = null;
    void api.deleteProviderInstance(createdId).catch(() => undefined);
  }, []);
  const manualModelRef = useRef(Boolean(editing?.primary_model));
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      actionGenerationRef.current += 1;
      discoverGenerationRef.current += 1;
      probeGenerationRef.current += 1;
      validateGenerationRef.current += 1;
      remoteProvidersGenRef.current += 1;
    };
  }, []);

  useEffect(() => {
    if (!live) {
      setLinkedEnvs([]);
      return;
    }
    let cancelled = false;
    void api
      .listEnvironments()
      .then((list) => {
        if (!cancelled && mountedRef.current) {
          setLinkedEnvs(list.filter((env) => env.direction === 'outgoing' && env.status === 'active'));
        }
      })
      .catch(() => {
        if (!cancelled && mountedRef.current) setLinkedEnvs([]);
      });
    return () => {
      cancelled = true;
    };
  }, [live]);

  useEffect(() => {
    if (!live || !targetEnvironmentId) {
      remoteProvidersGenRef.current += 1;
      setRemoteProviders([]);
      setRemoteProvidersLoading(false);
      return;
    }
    const gen = ++remoteProvidersGenRef.current;
    setRemoteProvidersLoading(true);
    void api
      .listRemoteProviders(targetEnvironmentId)
      .then((list) => {
        if (!mountedRef.current || gen !== remoteProvidersGenRef.current) return;
        setRemoteProviders(list);
      })
      .catch(() => {
        if (!mountedRef.current || gen !== remoteProvidersGenRef.current) return;
        setRemoteProviders([]);
      })
      .finally(() => {
        if (mountedRef.current && gen === remoteProvidersGenRef.current) {
          setRemoteProvidersLoading(false);
        }
      });
  }, [live, targetEnvironmentId]);

  useEffect(() => {
    if (!live) {
      setDiscoveredRepos([]);
      setDiscoveredHost('');
      setDiscoverLoading(false);
      return;
    }
    const generation = ++discoverGenerationRef.current;
    setDiscoverLoading(true);
    void fs
      .discoverProjects()
      .then((result) => {
        if (!mountedRef.current || generation !== discoverGenerationRef.current) return;
        setDiscoveredRepos(result.candidates);
        setDiscoveredHost(result.host_label);
      })
      .catch(() => {
        if (!mountedRef.current || generation !== discoverGenerationRef.current) return;
        setDiscoveredRepos([]);
        setDiscoveredHost('');
      })
      .finally(() => {
        if (mountedRef.current && generation === discoverGenerationRef.current) {
          setDiscoverLoading(false);
        }
      });
  }, [fs, live]);

  const savedPaths = new Set(targetEnvironmentId ? [] : projects.projects.map((project) => normalizeRepoPath(project.repo_path)));
  const detectedRepos = discoveredRepos.filter((repo) => !savedPaths.has(normalizeRepoPath(repo.path)));
  const selectedDiscoveredRepo = selectedDiscoveredPath
    ? detectedRepos.find((repo) => normalizeRepoPath(repo.path) === normalizeRepoPath(selectedDiscoveredPath))
    : undefined;
  const quickFillValue = selectedProjectId || (selectedDiscoveredRepo ? `discovered:${selectedDiscoveredRepo.path}` : '');

  const provider = chosenProvider ?? (targetEnvironmentId ? effectivePreferred?.provider_id : preferred?.provider_id) ?? '';
  const prevProviderRef = useRef(provider);
  const capability = effectiveProviders.find((item) => item.provider_id === provider);
  const activeProbe = provider ? (probedByProvider[provider] ?? null) : null;
  const modelDetails = activeProbe && activeProbe.model_details.length > 0
    ? activeProbe.model_details
    : (capability?.model_details ?? []);
  const models = activeProbe && activeProbe.models.length > 0
    ? activeProbe.models
    : (capability?.models ?? []);
  const preferredProbedModel = activeProbe && activeProbe.models.length > 0
    ? (activeProbe.models.find((item) => item !== 'default') ?? activeProbe.models[0] ?? null)
    : null;
  const model = chosenModel ?? preferredProbedModel ?? models[0] ?? '';
  const typingModel = customModel || models.length === 0;
  const knownPaths = Array.from(new Set(state.agents.map((agent) => agent.workspace_path).filter(Boolean)));
  const pathError = workspacePath.trim() && !isAbsoluteWorkspacePath(workspacePath) ? 'Use an absolute path, like /home/you/projects/app.' : null;
  const busy = Boolean(state.busy.summon) || Boolean(editing && state.busy[`agent:${editing.id}`]);

  const formatModelLabel = (modelId: string): string => {
    const detail = modelDetails.find((item) => item.id === modelId);
    const friendly = detail?.name?.trim();
    if (!friendly || friendly === modelId) return modelId;
    return friendly.includes(modelId) ? friendly : `${friendly} (${modelId})`;
  };

  const probeModels = async (
    targetProvider: string,
    options: { refresh?: boolean; installIfMissing?: boolean; providerInstanceId?: string } = {},
  ) => {
    if (!live || !targetProvider || targetProvider === 'mock') return;
    const generation = ++probeGenerationRef.current;
    setProbingProvider(targetProvider);
    try {
      // Omit cwd so the daemon runs model discovery inside an isolated ephemeral temp dir
      // rather than failing with 400 while the user is still typing a workspace path.
      const boundInstanceId = !targetEnvironmentId
        ? (options.providerInstanceId
          ?? (targetProvider === provider && providerInstanceId
            && providerInstances.instances.some((item) => item.id === providerInstanceId && item.provider_id === targetProvider)
            ? providerInstanceId
            : undefined))
        : undefined;
      const result = targetEnvironmentId
        ? await api.probeRemoteProviderModels(targetEnvironmentId, targetProvider, {
            refresh: options.refresh ?? false,
            install_if_missing: options.installIfMissing ?? false,
          })
        : await api.probeProviderModels(targetProvider, {
            refresh: options.refresh ?? false,
            install_if_missing: options.installIfMissing ?? false,
            ...(boundInstanceId ? { provider_instance_id: boundInstanceId } : {}),
          });
      if (!mountedRef.current || generation !== probeGenerationRef.current) return;
      setProbedByProvider((current) => ({ ...current, [targetProvider]: result }));
      if (result.models.length > 0 && !manualModelRef.current) {
        setCustomModel(false);
        setChosenModel((current) => (current === 'default' ? null : current));
      }
    } catch (error) {
      if (!mountedRef.current || generation !== probeGenerationRef.current) return;
      const latestCap = providersRef.current.find((item) => item.provider_id === targetProvider);
      setProbedByProvider((current) => ({
        ...current,
        [targetProvider]: {
          provider_id: targetProvider,
          models: latestCap?.models ?? ['default'],
          model_details: latestCap?.model_details ?? [],
          source: 'static',
          cached_at: null,
          binary_available: latestCap?.binary_available ?? false,
          installed: latestCap?.installed ?? false,
          auth_required: false,
          warning: errorMessage(error, 'Could not discover models from this provider.'),
        },
      }));
    } finally {
      if (mountedRef.current && generation === probeGenerationRef.current) {
        setProbingProvider(null);
      }
    }
  };

  const resetProviderActionState = () => {
    actionGenerationRef.current += 1;
    cleanupAbandonedStudioInstance(loginInstanceRef.current);
    setInstallingProvider(null);
    setStartingSignIn(false);
    setInstallError(null);
    setHashlessInstallPrompt(null);
    setSignInError(null);
    setLoginInstance(null);
  };

  const installAcpProvider = async (targetProvider: string, allowUnverified = false) => {
    if (!live || targetEnvironmentId || !targetProvider.startsWith('acp:')) return;
    const generation = ++actionGenerationRef.current;
    const agentId = targetProvider.slice('acp:'.length);
    const displayName = providersRef.current.find((item) => item.provider_id === targetProvider)?.display_name ?? agentId;
    setInstallingProvider(targetProvider);
    setInstallError(null);
    try {
      await api.installAcpAgent(agentId, allowUnverified ? { allow_unverified_hashless: true } : {});
      if (!mountedRef.current || generation !== actionGenerationRef.current) return;
      setHashlessInstallPrompt(null);
      setProbedByProvider((current) => {
        const next = { ...current };
        delete next[targetProvider];
        return next;
      });
      await refreshWorkspace();
      if (!mountedRef.current || generation !== actionGenerationRef.current) return;
      notify(`${displayName} installed.`, 'success');
      await probeModels(targetProvider, { refresh: true, installIfMissing: false });
    } catch (error) {
      if (!mountedRef.current || generation !== actionGenerationRef.current) return;
      const message = errorMessage(error, `Unable to install ${displayName}.`);
      if (!allowUnverified && isHashlessInstallError(error)) {
        setHashlessInstallPrompt({ providerId: targetProvider, agentId, displayName, message });
      } else {
        setInstallError({ providerId: targetProvider, message });
      }
    } finally {
      if (mountedRef.current && generation === actionGenerationRef.current) {
        setInstallingProvider(null);
      }
    }
  };

  const matchingProviderInstances = providerInstances.instances.filter(
    (item) => item.provider_id === provider && item.enabled,
  );
  const hasSignedInInstance = matchingProviderInstances.some(
    (item) => item.auth_state === 'signed_in' || item.has_api_key,
  );
  const supportsInteractiveSignIn = !targetEnvironmentId && INTERACTIVE_AUTH_PROVIDERS.has(provider);
  const isUninstalledAcp = !targetEnvironmentId
    && provider.startsWith('acp:')
    && (activeProbe ? !activeProbe.installed : capability?.installed === false);
  const probeNeedsAuth = Boolean(activeProbe?.auth_required) || isAuthRequiredWarning(activeProbe?.warning);
  const hasLiveHostModels = activeProbe
    ? activeProbe.source !== 'static'
    : Boolean(capability?.models_source && capability.models_source !== 'static');
  const hostCliReady = !hasSignedInInstance
    && !isUninstalledAcp
    && !probeNeedsAuth
    && hasLiveHostModels
    && (models.length > 1 || (models.length === 1 && models[0] !== 'default'));
  const activeDisplayName = capability?.display_name ?? (provider.startsWith('acp:') ? provider.slice('acp:'.length) : provider);

  const startInlineSignIn = async () => {
    if (!live || !supportsInteractiveSignIn || startingSignIn) return;
    const generation = ++actionGenerationRef.current;
    setStartingSignIn(true);
    setSignInError(null);
    let newlyCreatedId: string | null = null;
    try {
      const interactiveInstances = matchingProviderInstances.filter((item) => item.auth_method !== 'api_key');
      const existing = (providerInstanceId
        ? interactiveInstances.find((item) => item.id === providerInstanceId)
        : null)
        ?? interactiveInstances.find((item) => item.auth_state === 'signed_in' && item.is_default)
        ?? interactiveInstances.find((item) => item.auth_state === 'signed_in')
        ?? interactiveInstances.find((item) => item.is_default)
        ?? interactiveInstances[0]
        ?? null;
      let targetInstance = existing;
      if (!targetInstance) {
        const created = await api.createProviderInstance({
          provider_id: provider,
          display_name: activeDisplayName,
          auth_method: 'cli_hosted',
          is_default: matchingProviderInstances.length === 0,
        });
        newlyCreatedId = created.instance.id;
        if (!mountedRef.current || generation !== actionGenerationRef.current) {
          void api.deleteProviderInstance(newlyCreatedId).catch(() => undefined);
          newlyCreatedId = null;
          return;
        }
        targetInstance = created.instance;
        studioCreatedInstanceIdRef.current = newlyCreatedId;
        await providerInstances.reload();
        if (!mountedRef.current || generation !== actionGenerationRef.current) {
          if (studioCreatedInstanceIdRef.current === newlyCreatedId) {
            studioCreatedInstanceIdRef.current = null;
          }
          void api.deleteProviderInstance(newlyCreatedId).catch(() => undefined);
          newlyCreatedId = null;
          return;
        }
      } else {
        studioCreatedInstanceIdRef.current = null;
      }
      newlyCreatedId = null;
      setProviderInstanceId(targetInstance.id);
      setLoginInstance(targetInstance);
    } catch (error) {
      if (newlyCreatedId) {
        if (studioCreatedInstanceIdRef.current === newlyCreatedId) {
          studioCreatedInstanceIdRef.current = null;
        }
        void api.deleteProviderInstance(newlyCreatedId).catch(() => undefined);
      }
      if (mountedRef.current && generation === actionGenerationRef.current) {
        setSignInError(errorMessage(error, `Could not start sign-in for ${activeDisplayName}.`));
      }
    } finally {
      if (mountedRef.current && generation === actionGenerationRef.current) {
        setStartingSignIn(false);
      }
    }
  };

  useEffect(() => {
    if (prevProviderRef.current !== provider) {
      prevProviderRef.current = provider;
      probeGenerationRef.current += 1;
      setProbingProvider(null);
    }
    if (!live || !provider || provider === 'mock') return;
    const cap = effectiveProviders.find((item) => item.provider_id === provider);
    if (!cap) return;
    const probeKey = `${targetEnvironmentId || 'local'}:${provider}`;
    const needsProbe = cap.models.length === 0 || (cap.models.length === 1 && cap.models[0] === 'default');
    if (!needsProbe || autoProbedRef.current.has(probeKey)) return;
    autoProbedRef.current.add(probeKey);
    void probeModels(provider, { refresh: false, installIfMissing: false });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [live, provider, effectiveProviders, targetEnvironmentId]);

  const selectableProviders = effectiveProviders.filter((item) => item.provider_id !== 'mock' || item.provider_id === provider);
  const readyProviders = selectableProviders.filter((item) => item.binary_available && item.installed !== false);
  const installableAcpProviders = selectableProviders.filter((item) => item.provider_id.startsWith('acp:') && item.binary_available && item.installed === false);
  const unavailableProviders = selectableProviders.filter((item) => !item.binary_available);
  const probingActiveProvider = probingProvider === provider && Boolean(provider);
  const providerIsAcp = provider.startsWith('acp:') || provider === 'opencode';

  useEffect(() => {
    if (workspacePath.trim() === activeValidationPathRef.current) return;
    activeValidationPathRef.current = null;
    validateGenerationRef.current += 1;
    setValidatingPath(false);
    setValidation(null);
  }, [workspacePath]);

  const parsedMaxChildSummary = maxChildSummaryInput.trim() === '' ? Number.NaN : Number(maxChildSummaryInput);
  const maxChildSummaryError =
    !Number.isFinite(parsedMaxChildSummary)
    || !Number.isInteger(parsedMaxChildSummary)
    || parsedMaxChildSummary < MIN_MAX_CHILD_SUMMARY_CHARS
    || parsedMaxChildSummary > MAX_MAX_CHILD_SUMMARY_CHARS
      ? `Enter a whole number between ${MIN_MAX_CHILD_SUMMARY_CHARS} and ${MAX_MAX_CHILD_SUMMARY_CHARS}.`
      : null;

  const requirements: Array<{ tab: StudioTab; label: string; missing: boolean }> = [
    { tab: 'core', label: 'name', missing: !name.trim() },
    { tab: 'core', label: 'role title', missing: !roleTitle.trim() },
    { tab: 'core', label: 'provider', missing: !provider },
    { tab: 'core', label: 'model', missing: !model.trim() },
    { tab: 'core', label: 'workspace path', missing: !isAbsoluteWorkspacePath(workspacePath) },
    { tab: 'advanced', label: 'backup provider and model', missing: backupModels.some((target) => !target.provider.trim() || !target.model.trim()) },
    { tab: 'policy', label: 'max child summary chars', missing: Boolean(maxChildSummaryError) },
    { tab: 'policy', label: 'standing instructions', missing: !prompt.trim() },
  ];
  const missingRequirements = requirements.filter((item) => item.missing);
  const missing = missingRequirements.map((item) => item.label);
  const firstMissingTab = missingRequirements[0]?.tab ?? null;
  const tabMissingCount: Record<StudioTab, number> = {
    core: missingRequirements.filter((item) => item.tab === 'core').length,
    look: 0,
    advanced: missingRequirements.filter((item) => item.tab === 'advanced').length,
    policy: missingRequirements.filter((item) => item.tab === 'policy').length,
  };
  const missingText = missing.join(', ');

  const formSnapshot = {
    name: name.trim(),
    roleTitle: roleTitle.trim(),
    prompt: prompt.trim(),
    executionRole,
    workspacePath: workspacePath.trim(),
    accessPolicy,
    delegationStrategy,
    maxChildSummaryChars: maxChildSummaryInput.trim(),
    provider,
    model: model.trim(),
    effort,
    backupModels,
    providerInstanceId,
    targetEnvironmentId,
    config,
  };
  const [initialSnapshot, setInitialSnapshot] = useState(() => formSnapshot);
  const dirty = JSON.stringify(initialSnapshot) !== JSON.stringify(formSnapshot);

  useEffect(() => {
    if (editing) return;
    setInitialSnapshot((current) => {
      let next = current;
      if (chosenProvider === null && provider && next.provider !== provider) next = { ...next, provider };
      const settledModel = model.trim();
      if (chosenModel === null && !customModel && settledModel && next.model !== settledModel) next = { ...next, model: settledModel };
      return next;
    });
  }, [chosenModel, chosenProvider, customModel, editing, model, provider]);

  useEffect(() => {
    setStudioDirty(dirty);
  }, [dirty, setStudioDirty]);
  useEffect(() => () => setStudioDirty(false), [setStudioDirty]);

  const closeGuardOpen = state.studioCloseGuardOpen;
  const requestClose = () => requestCloseStudio();

  useDialogFocus(true, requestClose, dialogRef, closeRef);

  useEffect(() => {
    if (closeGuardOpen || summonAnotherGuardOpen) keepEditingRef.current?.focus();
  }, [closeGuardOpen, summonAnotherGuardOpen]);

  const update = <K extends keyof SuiDropletConfig>(key: K, value: SuiDropletConfig[K]) => {
    setConfig((current) => ({ ...current, [key]: value }));
  };

  const useAcpProvider = (providerId: string) => {
    probeGenerationRef.current += 1;
    setProbingProvider(null);
    resetProviderActionState();
    setChosenProvider(providerId);
    setChosenModel('default');
    setCustomModel(false);
    manualModelRef.current = false;
    setProviderInstanceId(null);
    selectStudioTab('core');
  };

  const validateWorkspacePath = async (overridePath?: string) => {
    const path = (overridePath ?? workspacePath).trim();
    const generation = ++validateGenerationRef.current;
    activeValidationPathRef.current = path;
    if (!isAbsoluteWorkspacePath(path) && !path.startsWith('~')) {
      setValidatingPath(false);
      setValidation({ tone: 'bad', text: 'Use an absolute path before validating.' });
      return;
    }
    setValidatingPath(true);
    try {
      if (state.connectionMode !== 'live') {
        const result = await demoBrowseDir({ path, show_hidden: true });
        if (!mountedRef.current || generation !== validateGenerationRef.current) return;
        setValidation({
          tone: 'good',
          text: result.is_git_repo
            ? `Git repo (${result.git_branch ?? 'unknown branch'}) · ${result.display_path}`
            : `Valid directory · ${result.display_path}`,
        });
        return;
      }
      if (targetEnvironmentId) {
        const result = await api.browseRemoteDir(targetEnvironmentId, { path });
        if (!mountedRef.current || generation !== validateGenerationRef.current) return;
        setValidation({
          tone: 'good',
          text: result.is_git_repo
            ? `Remote Git repo (${result.git_branch ?? 'unknown branch'}) · ${result.display_path}`
            : `Valid remote directory · ${result.display_path}`,
        });
        return;
      }
      const result = await api.validateDir(path);
      if (!mountedRef.current || generation !== validateGenerationRef.current) return;
      setValidation({
        tone: result.valid ? 'good' : 'bad',
        text: result.valid
          ? result.is_git_repo
            ? `Git repo (${result.git_branch ?? 'unknown branch'}) · ${result.canonical_path ?? path}`
            : `Valid directory · ${result.canonical_path ?? path}`
          : result.message || 'Path is not a usable directory.',
      });
    } catch (error) {
      if (!mountedRef.current || generation !== validateGenerationRef.current) return;
      setValidation({ tone: 'bad', text: errorMessage(error, 'Path validation failed.') });
    } finally {
      if (mountedRef.current && generation === validateGenerationRef.current) {
        setValidatingPath(false);
      }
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
      const patch = buildAgentPatch(editing, {
        name,
        roleTitle,
        config,
        provider,
        model,
        access: accessPolicy,
        delegationStrategy,
        maxChildSummaryChars: parsedMaxChildSummary,
        workspacePath,
        instructions: prompt,
        effort,
        backupModels,
        providerInstanceId,
        targetEnvironmentId: targetEnvironmentId || null,
      });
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
      projectId: selectedProjectId || null,
      accessPolicy,
      delegationStrategy,
      maxChildSummaryChars: parsedMaxChildSummary,
      reasoningEffort: effort,
      backupModels,
      primaryProviderInstanceId: providerInstanceId,
      targetEnvironmentId: targetEnvironmentId || null,
    });
  };

  const title = editing ? `Editing ${editing.name}` : 'Summon a new droplet';
  const guardKind = closeGuardOpen ? 'close' : summonAnotherGuardOpen ? 'summon' : null;

  const selectStudioTab = (next: StudioTab, focus = false) => {
    setStudioTab(next);
    if (focus) {
      const index = STUDIO_TABS.findIndex((item) => item.key === next);
      tabRefs.current[index]?.focus();
    }
  };

  const onStudioTabListKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    handleHorizontalTabKeys(event, STUDIO_TABS.map((item) => item.key), studioTab, (next) => selectStudioTab(next, true));
  };

  return (
    <div
      className="fixed inset-0 z-[55] flex items-center justify-center bg-slate-950/45 backdrop-blur-[3px] md:p-6"
      onMouseDown={(event) => {
        pressStartedOnBackdrop.current = event.target === event.currentTarget;
      }}
      onClick={(event) => {
        // Only a press that began on the backdrop closes, so a drag out of a field does not.
        if (event.target === event.currentTarget && pressStartedOnBackdrop.current) requestClose();
      }}
      data-testid="studio-backdrop"
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="studio-title"
        tabIndex={-1}
        className="studio-dialog flex h-full w-full max-w-[1080px] flex-col overflow-hidden bg-surface text-ink shadow-pop max-md:pt-[env(safe-area-inset-top)] max-md:pr-[env(safe-area-inset-right)] max-md:pl-[env(safe-area-inset-left)] md:h-auto md:max-h-[86vh] md:rounded-2xl md:border md:border-line-strong"
      >
        <div className="flex shrink-0 items-center justify-between gap-3 border-b border-line py-2.5 pr-2.5 pl-4 md:pl-5">
          <div className="min-w-0">
            <h2 id="studio-title" className="text-base leading-tight font-semibold tracking-[-0.02em]">3D Droplet Studio</h2>
            <div className="mt-0.5 truncate text-xs text-ink-3" title={title}>{title}</div>
          </div>
          <button ref={closeRef} type="button" onClick={requestClose} className="ghost-button size-9 shrink-0 max-md:size-11" aria-label="Close droplet studio">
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
            <section className="chat-scroll flex flex-col gap-3 border-b border-line p-3 md:min-h-0 md:overflow-y-auto md:border-r md:border-b-0 md:p-4" aria-label="Live preview">
              <div className="grid grid-cols-[6.5rem_minmax(0,1fr)] items-center gap-3 md:grid-cols-1 md:items-stretch">
                <div className="studio-stage relative h-24 min-h-24 shrink-0 overflow-hidden rounded-xl border border-line md:h-[min(340px,36vh)] md:min-h-56">
                  <div className="droplet-floor" />
                  <DropletView size="hero" config={config} status={previewStatus} spin scale={0.9} className="absolute inset-0" label="Live swaying droplet preview" modal />
                  <div className="chip absolute bottom-2 left-2 bg-surface! max-md:hidden">{poseLabel(previewStatus)}</div>
                </div>
                <div className="min-w-0">
                  <label className="field-label text-[11.5px]">
                    <span>Preview pose</span>
                    <select
                      value={previewStatus}
                      onChange={(event) => setPreviewStatus(event.target.value as AgentStatus)}
                      aria-describedby="studio-pose-hint"
                      className="field min-h-11"
                    >
                      {AGENT_STATUSES.map((status) => (
                        <option key={status} value={status}>{poseLabel(status)}</option>
                      ))}
                    </select>
                  </label>
                  <p id="studio-pose-hint" className="mt-1 text-[11px] leading-snug text-ink-3">Only changes this preview, never the agent.</p>
                </div>
              </div>
            </section>

            <div className="chat-scroll flex flex-col gap-5 p-4 md:min-h-0 md:overflow-y-auto md:p-5">
              <div className="sticky top-0 z-10 -mx-4 bg-surface px-4 py-2 md:-mx-5 md:px-5">
                <div ref={tabListRef} className="tab-bar" role="tablist" aria-label="Droplet studio sections" onKeyDown={onStudioTabListKeyDown}>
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
                        className="flex-1"
                      >
                        <span>{item.label}</span>
                        {missingCount > 0 && (
                          <>
                            <span
                              aria-hidden="true"
                              className="inline-flex size-4 shrink-0 items-center justify-center rounded-full bg-warn-soft text-[10px] font-bold text-warn"
                              title={`${missingCount} required field${missingCount === 1 ? '' : 's'} remaining`}
                            >
                              {missingCount}
                            </span>
                            <span className="sr-only">, {missingCount} required field{missingCount === 1 ? '' : 's'} remaining</span>
                          </>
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
                      <button type="button" onClick={() => (dirty ? setSummonAnotherGuardOpen(true) : openStudio(null))} className="ghost-button h-9 px-2 text-xs max-md:min-h-11">
                        <Copy className="size-3.5" /> Summon another
                      </button>
                    )}
                  </div>
                  {(linkedEnvs.length > 0 || Boolean(targetEnvironmentId)) && (
                    <div className="mt-3">
                      <label className="field-label">
                        <span className="flex items-center gap-1.5">
                          Target machine
                          {remoteProvidersLoading && <Loader2 className="size-3.5 animate-spin text-accent" />}
                        </span>
                        <select
                          value={targetEnvironmentId}
                          onChange={(event) => {
                            const nextEnv = event.target.value;
                            discoverGenerationRef.current += 1;
                            probeGenerationRef.current += 1;
                            remoteProvidersGenRef.current += 1;
                            validateGenerationRef.current += 1;
                            activeValidationPathRef.current = null;
                            setValidatingPath(false);
                            setProbingProvider(null);
                            resetProviderActionState();
                            setTargetEnvironmentId(nextEnv);
                            setDiscoveredRepos([]);
                            setDiscoveredHost('');
                            setRemoteProviders([]);
                            setProbedByProvider({});
                            autoProbedRef.current.clear();
                            setChosenProvider(null);
                            setChosenModel(null);
                            setCustomModel(false);
                            manualModelRef.current = false;
                            setProviderInstanceId(null);
                            setSelectedProjectId('');
                            setSelectedDiscoveredPath('');
                            setValidation(null);
                          }}
                          aria-label="Target machine"
                          className="field min-h-11"
                        >
                          <option value="">This machine (local)</option>
                          {targetEnvironmentId && !linkedEnvs.some((env) => env.id === targetEnvironmentId) && (
                            <option value={targetEnvironmentId} disabled>
                              Unavailable machine ({targetEnvironmentId})
                            </option>
                          )}
                          {linkedEnvs.map((env) => (
                            <option key={env.id} value={env.id}>
                              {env.remote_label} ({env.access_level}{env.capabilities.os ? ` · ${env.capabilities.os}` : ''})
                            </option>
                          ))}
                        </select>
                      </label>
                    </div>
                  )}
                  <div className="mt-3 grid gap-3 sm:grid-cols-2">
                    <label className="field-label">
                      <span className="flex items-center gap-1.5">Name <RequiredTag /></span>
                      <input value={name} onChange={(event) => setName(event.target.value)} placeholder="Nami" required aria-label="Name" className="field min-h-11" />
                    </label>
                    <label className="field-label">
                      <span className="flex items-center gap-1.5">Role title <RequiredTag /></span>
                      <input value={roleTitle} onChange={(event) => setRoleTitle(event.target.value)} placeholder="Mobile QA Specialist" required aria-label="Role title" className="field min-h-11" />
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
                    {editing && <p className="hint mt-1.5">Fixed after summoning, so a droplet cannot widen its own security boundary.</p>}
                  </fieldset>

                  <div className="mt-3 grid gap-2 sm:grid-cols-[minmax(0,1fr)_auto] sm:items-end">
                    <label className="field-label">
                      <span>Project quick-fill <span className={optional}>optional</span></span>
                      <select
                        value={quickFillValue}
                        onChange={(event) => {
                          const value = event.target.value;
                          if (!value) {
                            setSelectedProjectId('');
                            setSelectedDiscoveredPath('');
                            return;
                          }
                          if (value.startsWith('discovered:')) {
                            const repoPath = value.slice('discovered:'.length);
                            setSelectedProjectId('');
                            setSelectedDiscoveredPath(repoPath);
                            setWorkspacePath(repoPath);
                            void validateWorkspacePath(repoPath);
                            return;
                          }
                          setSelectedDiscoveredPath('');
                          setSelectedProjectId(value);
                          const project = projects.projects.find((item) => item.id === value);
                          if (project) {
                            setWorkspacePath(project.repo_path);
                            void validateWorkspacePath(project.repo_path);
                          }
                        }}
                        aria-label="Project quick-fill"
                        className="field min-h-11"
                      >
                        <option value="">Choose a project repository…</option>
                        {!targetEnvironmentId && projects.projects.length > 0 && (
                          <optgroup label="Saved projects">
                            {projects.projects.map((project) => <option key={project.id} value={project.id}>{project.name} · {project.repo_path}</option>)}
                          </optgroup>
                        )}
                        {detectedRepos.length > 0 && (
                          <optgroup label={`Detected Git repos on ${discoveredHost || activeTargetEnv?.remote_label || 'host'}`}>
                            {detectedRepos.map((repo) => (
                              <option key={repo.path} value={`discovered:${repo.path}`}>
                                {repo.name} · {repo.display_path}{repo.git_branch ? ` (${repo.git_branch})` : ''}
                              </option>
                            ))}
                          </optgroup>
                        )}
                      </select>
                    </label>
                    <div className="hint flex items-center gap-1 pb-1 sm:pb-2">
                      <FolderKanban className="size-3.5 shrink-0 text-accent" />
                      {projects.loading || discoverLoading
                        ? 'Loading projects…'
                        : projects.unsupported && detectedRepos.length === 0
                          ? 'Project quick-fill needs a newer daemon.'
                          : projects.projects.length === 0 && detectedRepos.length > 0
                            ? `${detectedRepos.length} Git repo${detectedRepos.length === 1 ? '' : 's'} detected on ${discoveredHost || 'host'}.`
                            : projects.projects.length === 0
                              ? 'No projects yet — enter the path below.'
                              : detectedRepos.length > 0
                                ? `Fills the path (${detectedRepos.length} more detected).`
                                : 'Fills the workspace path.'}
                    </div>
                  </div>
                  {selectedProjectId && (
                    <p className="mt-2 rounded-lg bg-accent-soft px-3 py-2 text-xs text-accent">
                      This droplet will join <strong>{projects.projects.find((project) => project.id === selectedProjectId)?.name ?? 'the selected project'}</strong> and start its Main Chat there.
                    </p>
                  )}
                  <div className="mt-2 grid gap-2 sm:grid-cols-[minmax(0,1fr)_auto_auto] sm:items-end">
                    <label className="field-label">
                      <span className="flex items-center gap-1.5">Workspace path <RequiredTag /> <span className={optional}>on the daemon host</span></span>
                      <input
                        value={workspacePath}
                        onChange={(event) => setWorkspacePath(event.target.value)}
                        list="studio-workspace-paths"
                        placeholder="/home/you/projects/my-repo"
                        spellCheck={false}
                        required
                        aria-label="Workspace path"
                        aria-invalid={Boolean(pathError)}
                        aria-describedby="workspace-path-help workspace-path-error workspace-path-validation"
                        className="field min-h-11 font-mono md:text-[12.5px]!"
                      />
                    </label>
                    <button type="button" onClick={() => setBrowseOpen(true)} className="outline-button h-10 px-3 text-xs max-md:min-h-11 max-sm:w-full">
                      <FolderOpen className="size-3.5" /> Browse…
                    </button>
                    <button type="button" onClick={() => void validateWorkspacePath()} disabled={validatingPath || !workspacePath.trim()} className="outline-button h-10 px-3 text-xs max-md:min-h-11 max-sm:w-full">
                      {validatingPath ? <Loader2 className="size-3.5 animate-spin" /> : <ShieldCheck className="size-3.5" />}
                      {validatingPath ? 'Validating…' : 'Validate path'}
                    </button>
                  </div>
                  <p id="workspace-path-help" className="mt-1 text-xs text-ink-3">Use the absolute path of a real folder on the machine running the daemon.</p>
                  <datalist id="studio-workspace-paths">
                    {knownPaths.map((path) => <option key={path} value={path} />)}
                  </datalist>
                  {pathError && <p id="workspace-path-error" className="mt-1 text-xs text-bad">{pathError}</p>}
                  {validation && <p id="workspace-path-validation" role="status" className={cx('mt-1 rounded-lg px-2.5 py-1.5 text-xs break-words', validation.tone === 'good' && 'bg-good-soft text-good', validation.tone === 'warn' && 'bg-warn-soft text-warn', validation.tone === 'bad' && 'bg-bad-soft text-bad')}>{validation.text}</p>}

                  <PanelError panel="providers" className="mt-3" />
                  <div className="mt-3 grid gap-3 sm:grid-cols-2">
                    <label className="field-label">
                      <span className="flex items-center gap-1.5">Provider <RequiredTag /></span>
                      <select
                        value={provider}
                        onChange={(event) => {
                          probeGenerationRef.current += 1;
                          setProbingProvider(null);
                          resetProviderActionState();
                          setChosenProvider(event.target.value);
                          setChosenModel(null);
                          setCustomModel(false);
                          manualModelRef.current = false;
                          setProviderInstanceId(null);
                        }}
                        required
                        aria-label="Provider"
                        className="field min-h-11"
                      >
                        {!provider && <option value="">No installed provider</option>}
                        {provider && !capability && <option value={provider}>{provider} (current)</option>}
                        {readyProviders.length > 0 && (
                          <optgroup label="Ready on this machine">
                            {readyProviders.map((item) => (
                              <option key={item.provider_id} value={item.provider_id}>
                                {item.display_name}
                              </option>
                            ))}
                          </optgroup>
                        )}
                        {installableAcpProviders.length > 0 && (
                          <optgroup label="ACP Registry (install on use)">
                            {installableAcpProviders.map((item) => (
                              <option key={item.provider_id} value={item.provider_id}>
                                {item.display_name}
                              </option>
                            ))}
                          </optgroup>
                        )}
                        {unavailableProviders.length > 0 && (
                          <optgroup label="CLI not installed">
                            {unavailableProviders.map((item) => (
                              <option key={item.provider_id} value={item.provider_id} disabled={item.provider_id !== provider}>
                                {item.display_name} — CLI not found
                              </option>
                            ))}
                          </optgroup>
                        )}
                      </select>
                    </label>
                    <div className="field-label">
                      <span className="flex items-center gap-1.5">Model <RequiredTag /></span>
                      <div className="flex items-center gap-1.5">
                        {!typingModel ? (
                          <select
                            value={model}
                            onChange={(event) => {
                              if (event.target.value === CUSTOM_MODEL) {
                                manualModelRef.current = true;
                                setCustomModel(true);
                                setChosenModel('');
                              } else {
                                manualModelRef.current = event.target.value !== 'default';
                                setChosenModel(event.target.value);
                              }
                            }}
                            required
                            aria-label="Model"
                            className="field min-h-11 min-w-0 flex-1"
                          >
                            {model && !models.includes(model) && <option value={model}>{model} (current)</option>}
                            {models.map((item) => (
                              <option key={item} value={item}>{formatModelLabel(item)}</option>
                            ))}
                            <option value={CUSTOM_MODEL}>Type a model id…</option>
                          </select>
                        ) : (
                          <input
                            value={model}
                            onChange={(event) => {
                              manualModelRef.current = true;
                              setChosenModel(event.target.value);
                            }}
                            placeholder="model id"
                            spellCheck={false}
                            required
                            aria-label="Model"
                            className="field min-h-11 min-w-0 flex-1"
                          />
                        )}
                        {live && provider && provider !== 'mock' && (
                          <button
                            type="button"
                            onClick={() => void probeModels(provider, { refresh: true, installIfMissing: false })}
                            disabled={probingActiveProvider}
                            aria-label="Refresh models"
                            title="Refresh models"
                            className="outline-button grid min-h-11 min-w-11 shrink-0 place-items-center p-0"
                          >
                            <RefreshCw className={cx('size-4', probingActiveProvider && 'animate-spin')} />
                          </button>
                        )}
                        {live && supportsInteractiveSignIn && !isUninstalledAcp && !probeNeedsAuth && (
                          hasSignedInInstance ? (
                            <span className="chip h-11 shrink-0 px-2.5 text-xs" data-tone="good">
                              <CheckCircle2 className="size-3.5" /> Signed in
                            </span>
                          ) : hostCliReady ? (
                            <button
                              type="button"
                              onClick={() => void startInlineSignIn()}
                              disabled={startingSignIn}
                              title="Already signed in on the daemon host — click to add a separate managed account"
                              className="outline-button min-h-11 shrink-0 px-2.5 text-xs"
                            >
                              {startingSignIn ? <Loader2 className="size-3.5 animate-spin" /> : <CheckCircle2 className="size-3.5 text-good" />}
                              Host ready
                            </button>
                          ) : (
                            <button
                              type="button"
                              onClick={() => void startInlineSignIn()}
                              disabled={startingSignIn}
                              className="outline-button min-h-11 shrink-0 px-3 text-xs"
                            >
                              {startingSignIn ? <Loader2 className="size-3.5 animate-spin" /> : <LogIn className="size-3.5" />}
                              Sign in
                            </button>
                          )
                        )}
                      </div>
                      {probingActiveProvider && (
                        <p role="status" className="mt-1 flex items-center gap-1.5 text-xs text-ink-3">
                          <Loader2 className="size-3.5 animate-spin text-accent" />
                          {providerIsAcp ? 'Discovering models from ACP…' : 'Discovering models…'}
                        </p>
                      )}
                      {live && isUninstalledAcp && (
                        <div role="status" className="mt-1.5 flex flex-wrap items-center gap-2 rounded-lg bg-accent-soft px-2.5 py-2 text-xs text-ink-2">
                          <span className="min-w-0 flex-1">
                            {activeProbe?.warning || `${activeDisplayName} is not installed yet.`}
                          </span>
                          <button
                            type="button"
                            onClick={() => void installAcpProvider(provider)}
                            disabled={installingProvider !== null}
                            className="cute-button h-8 shrink-0 px-3 text-xs max-md:min-h-11"
                          >
                            {installingProvider === provider ? <Loader2 className="size-3.5 animate-spin" /> : <Download className="size-3.5" />}
                            {installingProvider === provider ? `Installing ${activeDisplayName}…` : `Install ${activeDisplayName}`}
                          </button>
                        </div>
                      )}
                      {live && hashlessInstallPrompt && hashlessInstallPrompt.providerId === provider && (
                        <div role="alert" className="mt-1.5 rounded-lg border border-warn bg-warn-soft px-2.5 py-2 text-xs text-ink-2">
                          <p className="font-semibold text-warn">Unverified package confirmation required</p>
                          <p className="mt-0.5 leading-snug">{hashlessInstallPrompt.message}</p>
                          <div className="mt-2 flex flex-wrap gap-2">
                            <button
                              type="button"
                              onClick={() => void installAcpProvider(provider, true)}
                              disabled={installingProvider !== null}
                              className="outline-button h-8 px-3 text-xs max-md:min-h-11"
                              data-tone="warn"
                            >
                              {installingProvider === provider ? <Loader2 className="size-3.5 animate-spin" /> : <ShieldCheck className="size-3.5" />}
                              Confirm unverified install
                            </button>
                            <button
                              type="button"
                              onClick={() => setHashlessInstallPrompt(null)}
                              disabled={installingProvider !== null}
                              className="ghost-button h-8 px-2.5 text-xs max-md:min-h-11"
                            >
                              Cancel
                            </button>
                          </div>
                        </div>
                      )}
                      {installError && installError.providerId === provider && isUninstalledAcp && (
                        <p role="alert" className="mt-1.5 rounded-lg bg-bad-soft px-2.5 py-1.5 text-xs text-bad">{installError.message}</p>
                      )}
                      {!probingActiveProvider && !isUninstalledAcp && activeProbe?.warning && (
                        <div role="status" className="mt-1.5 flex flex-wrap items-center gap-2 rounded-lg bg-warn-soft px-2.5 py-2 text-xs text-warn">
                          <span className="min-w-0 flex-1">{activeProbe.warning}</span>
                          {live && supportsInteractiveSignIn && probeNeedsAuth && (
                            <button
                              type="button"
                              onClick={() => void startInlineSignIn()}
                              disabled={startingSignIn}
                              className="cute-button h-8 shrink-0 px-3 text-xs max-md:min-h-11"
                            >
                              {startingSignIn ? <Loader2 className="size-3.5 animate-spin" /> : <LogIn className="size-3.5" />}
                              Sign in to {activeDisplayName}
                            </button>
                          )}
                        </div>
                      )}
                      {signInError && (
                        <p role="alert" className="mt-1.5 rounded-lg bg-bad-soft px-2.5 py-1.5 text-xs text-bad">{signInError}</p>
                      )}
                    </div>
                  </div>
                  {live && !preferred && !state.panelErrors.providers && (
                    <p role="alert" className="mt-2 rounded-lg bg-warn-soft px-3 py-2 text-xs text-warn">
                      No provider CLI was detected on the daemon host. Install one (for example Claude Code or Codex), then refresh.
                    </p>
                  )}
                </section>
                <ArchivedDropletsSection />
              </StudioTabPanel>

              <StudioTabPanel tab="look" activeTab={studioTab}>
                <Step number={1} title="Shape">
                  <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-3 xl:grid-cols-5">
                    {shapes.map((shape) => (
                      <OptionButton key={shape.key} selected={config.shape === shape.key} hint={shape.hint} onClick={() => update('shape', shape.key)} className="flex flex-col items-center gap-1 px-1.5 py-2 text-center">
                        <MiniDropletPreview config={{ ...config, shape: shape.key }} live={config.shape === shape.key} />
                        <span className="text-xs leading-tight">{shape.label}</span>
                        <span className="text-[10.5px] leading-tight font-normal text-ink-3">{shape.hint}</span>
                      </OptionButton>
                    ))}
                  </div>
                </Step>
                <Step number={2} title="3D material">
                  <div className="grid gap-1.5 sm:grid-cols-2">
                    {materials.map((material) => (
                      <OptionButton key={material.key} selected={config.material === material.key} hint={material.hint} onClick={() => update('material', material.key)} className="flex items-center gap-2.5 p-2">
                        <MiniDropletPreview config={{ ...config, material: material.key }} live={config.material === material.key} />
                        <span className="min-w-0">
                          <span className="block leading-tight">{material.label}</span>
                          <span className="block text-[11px] leading-snug font-normal text-ink-3">{material.hint}</span>
                        </span>
                      </OptionButton>
                    ))}
                  </div>
                </Step>
                <Step number={3} title="Body and core colors">
                  <div className="grid gap-1.5 sm:grid-cols-3">
                    {([
                      ['primary_color', 'Body'],
                      ['core_glow_color', 'Core glow'],
                      ['accent_color', 'Accent'],
                    ] as const).map(([key, text]) => (
                      <label key={key} className="flex min-w-0 cursor-pointer items-center gap-2 rounded-[10px] border border-line p-1.5 text-xs font-semibold text-ink hover:border-line-strong">
                        <input type="color" value={config[key]} onChange={(event) => update(key, event.target.value)} aria-label={`${text} color`} className="size-11 shrink-0 cursor-pointer rounded-lg border-0 bg-transparent p-0" />
                        <span className="min-w-0">
                          <span className="block leading-tight">{text}</span>
                          <span className="block font-mono text-[10.5px] font-normal text-ink-3">{config[key].toLowerCase()}</span>
                        </span>
                      </label>
                    ))}
                  </div>
                  <p className="hint mt-2">The core glow shines inside the droplet; the accent tint also marks this teammate elsewhere in OpenSUI.</p>
                </Step>
                <Step number={4} title="Friendly face and props">
                  <div>
                    <h4 className="mb-1.5 text-xs font-semibold text-ink-2">Resting face</h4>
                    <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
                      {RESTING_EXPRESSIONS.map((expression) => (
                        <OptionButton key={expression} selected={config.resting_expression === expression} hint={EXPRESSION_HINTS[expression]} onClick={() => update('resting_expression', expression)} className="flex flex-col items-center gap-1 px-1.5 py-2 text-center">
                          <MiniDropletPreview config={{ ...config, resting_expression: expression }} live={config.resting_expression === expression} />
                          <span className="text-xs leading-tight">{label(expression)}</span>
                        </OptionButton>
                      ))}
                    </div>
                  </div>

                  <div className="mt-4 grid gap-4">
                    <div>
                      <h4 className="mb-1.5 text-xs font-semibold text-ink-2">Headgear</h4>
                      <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-3">
                        {headgear.map((item) => (
                          <OptionButton key={item.key} selected={config.headgear === item.key} onClick={() => update('headgear', item.key)} className="flex flex-col items-center gap-1 px-1.5 py-2 text-center">
                            <MiniDropletPreview config={{ ...config, headgear: item.key }} live={config.headgear === item.key} />
                            <span className="text-xs leading-tight">{item.label}</span>
                          </OptionButton>
                        ))}
                      </div>
                    </div>
                    <div>
                      <h4 className="mb-1.5 text-xs font-semibold text-ink-2">Eyewear</h4>
                      <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
                        {eyewear.map((item) => (
                          <OptionButton key={item.key} selected={config.eyewear === item.key} onClick={() => update('eyewear', item.key)} className="flex flex-col items-center gap-1 px-1.5 py-2 text-center">
                            <MiniDropletPreview config={{ ...config, eyewear: item.key }} live={config.eyewear === item.key} />
                            <span className="text-xs leading-tight">{item.label}</span>
                          </OptionButton>
                        ))}
                      </div>
                    </div>
                    <div>
                      <h4 className="mb-1.5 text-xs font-semibold text-ink-2">Particles</h4>
                      <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
                        {particles.map((item) => (
                          <OptionButton key={item.key} selected={config.particles === item.key} onClick={() => update('particles', item.key)} className="flex flex-col items-center gap-1 px-1.5 py-2 text-center">
                            <MiniDropletPreview config={{ ...config, particles: item.key }} live={config.particles === item.key} />
                            <span className="text-xs leading-tight">{item.label}</span>
                          </OptionButton>
                        ))}
                      </div>
                    </div>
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
                  <h3 className="section-title mb-1.5">Advanced routing</h3>
                  <p className="hint mb-3">Choose the signed-in provider account and how much thinking budget this droplet may use.</p>
                  <div className="grid gap-3 sm:grid-cols-2">
                    <label className="field-label">Primary provider instance
                      <select value={providerInstanceId ?? ''} onChange={(event) => {
                        const nextId = event.target.value || null;
                        setProviderInstanceId(nextId);
                        const next = providerInstances.instances.find((item) => item.id === nextId);
                        if (next) {
                          probeGenerationRef.current += 1;
                          setProbingProvider(null);
                          setChosenProvider(next.provider_id);
                          if (next.default_model) setChosenModel(next.default_model);
                          if (next.default_reasoning_effort) setEffort(next.default_reasoning_effort);
                        }
                      }} aria-label="Primary provider instance" className="field min-h-11">
                        <option value="">Daemon default CLI</option>
                        {providerInstances.instances.filter((item) => item.enabled).map((item) => (
                          <option key={item.id} value={item.id}>{item.display_name} · {item.provider_id}{item.account_label ? ` · ${item.account_label}` : ''}</option>
                        ))}
                        {providerInstanceId && !providerInstances.instances.some((item) => item.id === providerInstanceId) && <option value={providerInstanceId}>Current provider instance</option>}
                      </select>
                    </label>
                    <label className="field-label">Reasoning effort
                      <select value={effort} onChange={(event) => setEffort(event.target.value)} aria-label="Reasoning effort" className="field min-h-11">
                        {REASONING_EFFORTS.map((item) => <option key={item} value={item}>{item}</option>)}
                      </select>
                    </label>
                  </div>
                  {providerInstances.loading && <p className="hint mt-2">Loading provider accounts…</p>}
                  {providerInstances.error && (
                    <p role="alert" className="mt-2 rounded-lg bg-bad-soft px-3 py-2 text-xs text-bad">
                      {providerInstances.error} <button type="button" onClick={() => void providerInstances.reload()} className="font-semibold underline underline-offset-2">Retry</button>
                    </p>
                  )}
                  {providerInstances.unsupported && <p className="hint mt-2">This daemon only exposes legacy provider CLIs; account-specific routing needs a newer daemon.</p>}
                  {!live && <p className="hint mt-2">Demo mode uses the daemon default CLI.</p>}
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
                  {backupModels.some((target) => !target.provider.trim() || !target.model.trim()) && (
                    <p role="alert" className="mt-2 rounded-lg bg-warn-soft px-2.5 py-1.5 text-xs text-warn">Every backup needs both a provider and a model before saving.</p>
                  )}
                  <div className="mt-2 grid gap-2">
                    {backupModels.map((target, index) => (
                      <div key={index} className="grid gap-2 rounded-lg bg-sunken p-2 md:grid-cols-[1fr_1fr_0.7fr_auto] md:items-end">
                        <label className="field-label text-[11px]">Provider
                          <input value={target.provider} onChange={(event) => updateBackup(index, { provider: event.target.value })} spellCheck={false} aria-label={`Backup ${index + 1} provider`} className="field min-h-11 font-mono text-xs" />
                        </label>
                        <label className="field-label text-[11px]">Model
                          <input value={target.model} onChange={(event) => updateBackup(index, { model: event.target.value })} spellCheck={false} aria-label={`Backup ${index + 1} model`} className="field min-h-11 font-mono text-xs" />
                        </label>
                        <label className="field-label text-[11px]">Effort
                          <select value={target.reasoning_effort} onChange={(event) => updateBackup(index, { reasoning_effort: event.target.value })} aria-label={`Backup ${index + 1} effort`} className="field min-h-11 text-xs">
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
                  <h3 className="section-title mb-1.5">Policy & instructions</h3>
                  <p className="hint mb-3">Set the widest action this droplet may take, then write the durable instructions it should carry into every turn.</p>
                  <label className="field-label">Access policy
                    <select value={accessPolicy} onChange={(event) => setAccessPolicy(event.target.value as AccessPolicy)} aria-label="Access policy" className="field min-h-11">
                      {ACCESS_POLICIES.map((item) => <option key={item} value={item}>{ACCESS_POLICY_LABELS[item].label}</option>)}
                    </select>
                  </label>
                  <p className={cx('mt-1 text-xs', accessPolicy === 'FULL_AUTO_MERGE' ? 'text-warn' : 'text-ink-3')}>{ACCESS_POLICY_LABELS[accessPolicy].hint}</p>

                  <div className="mt-4 grid gap-3 sm:grid-cols-[minmax(0,1fr)_12rem]">
                    <div>
                      <label className="field-label">Delegation strategy
                        <select
                          value={delegationStrategy}
                          onChange={(event) => setDelegationStrategy(normalizeDelegationStrategy(event.target.value))}
                          aria-label="Delegation strategy"
                          className="field min-h-11"
                        >
                          {DELEGATION_STRATEGIES.map((item) => (
                            <option key={item} value={item}>{DELEGATION_STRATEGY_LABELS[item].label}</option>
                          ))}
                        </select>
                      </label>
                      <p className="mt-1 text-xs text-ink-3">{DELEGATION_STRATEGY_LABELS[delegationStrategy].hint}</p>
                    </div>
                    <div>
                      <label className="field-label">Max child summary chars
                        <input
                          type="number"
                          min={MIN_MAX_CHILD_SUMMARY_CHARS}
                          max={MAX_MAX_CHILD_SUMMARY_CHARS}
                          step={1}
                          value={maxChildSummaryInput}
                          onChange={(event) => setMaxChildSummaryInput(event.target.value)}
                          aria-label="Max child summary chars"
                          aria-invalid={Boolean(maxChildSummaryError)}
                          aria-describedby="max-child-summary-hint"
                          className="field min-h-11 font-mono"
                        />
                      </label>
                      <p id="max-child-summary-hint" className={cx('mt-1 text-xs', maxChildSummaryError ? 'text-bad' : 'text-ink-3')}>
                        {maxChildSummaryError ?? `${MIN_MAX_CHILD_SUMMARY_CHARS}–${MAX_MAX_CHILD_SUMMARY_CHARS} chars (structured JSON output allows up to 4096 chars); full detail stays on child threads.`}
                      </p>
                    </div>
                  </div>

                  <label className="field-label mt-4">
                    <span className="flex items-center gap-1.5">Standing instructions <RequiredTag /></span>
                    <textarea
                      value={prompt}
                      onChange={(event) => setPrompt(event.target.value)}
                      placeholder="Verify mobile UI parity with browser and emulator evidence before asking me."
                      rows={4}
                      required
                      aria-label="Standing instructions"
                      className="field min-h-28 resize-none"
                    />
                  </label>
                  <p className="hint mt-2">Write the review evidence, boundaries, and handoff expectations this droplet should remember. Secrets do not belong here.</p>
                </section>
              </StudioTabPanel>
            </div>
          </div>

          {/* Outside every scroll container, so the way out and the way forward never leave the screen. */}
          <footer className="flex shrink-0 flex-wrap items-center gap-x-2 gap-y-1.5 border-t border-line bg-surface px-3 py-2.5 pb-[max(0.625rem,env(safe-area-inset-bottom))] md:px-5 md:py-3">
            {guardKind ? (
              <div role="alert" className="flex w-full flex-wrap items-center gap-x-3 gap-y-2 rounded-xl border border-warn bg-warn-soft px-3 py-2">
                <span className="min-w-0 flex-1 text-xs leading-snug text-ink-2 max-sm:basis-full">
                  <span className="block font-semibold text-warn">{guardKind === 'summon' ? 'Discard these edits and summon another?' : 'Discard unsaved changes?'}</span>
                  {editing ? `Your edits to ${editing.name} have not been saved.` : 'This new droplet has not been summoned.'}
                </span>
                <span className="ml-auto flex items-center gap-2 max-sm:ml-0 max-sm:grid max-sm:w-full max-sm:grid-cols-2">
                  <button
                    ref={keepEditingRef}
                    type="button"
                    onClick={() => (guardKind === 'summon' ? setSummonAnotherGuardOpen(false) : cancelStudioCloseGuard())}
                    className="outline-button h-9 px-3 max-md:h-11"
                  >
                    Keep editing
                  </button>
                  <button type="button" onClick={() => (guardKind === 'summon' ? openStudio(null) : closeStudio())} className="danger-solid h-9 px-3 max-md:h-11">
                    {guardKind === 'summon' ? 'Discard and summon another' : 'Discard changes'}
                  </button>
                </span>
              </div>
            ) : (
              <>
                {editing && (
                  <button type="button" onClick={() => void archiveEditing()} disabled={archiveBusy} className={cx('danger-solid h-9 px-3 max-md:h-11', confirmArchive && 'ring-2 ring-warn')} title="Archive this droplet without deleting its history">
                    {archiveBusy ? <Loader2 className="size-3.5 animate-spin" /> : <Archive className="size-3.5" />}
                    {archiveBusy ? 'Archiving…' : confirmArchive ? 'Confirm archive' : 'Archive droplet'}
                  </button>
                )}
                <span className="flex min-w-0 items-center gap-2 text-xs leading-snug text-ink-3 max-md:order-first max-md:w-full md:ml-2 md:flex-1">
                  {missing.length > 0 ? (
                    <>
                      <span id="studio-missing" className="min-w-0">Missing: {missingText}.</span>
                      {firstMissingTab && studioTab !== firstMissingTab && (
                        <button
                          type="button"
                          onClick={() => selectStudioTab(firstMissingTab, true)}
                          className="shrink-0 font-semibold text-accent underline underline-offset-2 hover:text-ink"
                        >
                          Go to {STUDIO_TABS.find((item) => item.key === firstMissingTab)?.label}
                        </button>
                      )}
                    </>
                  ) : confirmArchive && !archiveBusy ? (
                    <span className="text-warn">Archiving keeps threads and memory recoverable. Press “Confirm archive” once more to continue.</span>
                  ) : null}
                </span>
                <div className="ml-auto flex items-center gap-2">
                  <button type="button" onClick={requestClose} className="outline-button h-9 px-3.5 max-md:h-11">
                    Cancel
                  </button>
                  <button
                    type="submit"
                    disabled={busy || missing.length > 0}
                    aria-describedby={missing.length > 0 ? 'studio-missing' : undefined}
                    title={missing.length > 0 ? `Missing: ${missingText}.` : undefined}
                    className="cute-button h-9 px-4 max-md:h-11"
                  >
                    {editing ? <Save className="size-4" /> : <Plus className="size-4" />}
                    {busy ? 'Working…' : editing ? 'Save changes' : 'Summon droplet'}
                  </button>
                </div>
              </>
            )}
          </footer>
        </form>
      </div>
      {browseOpen && (
        <StudioFolderPickerDialog
          initialPath={workspacePath || undefined}
          environmentId={targetEnvironmentId || null}
          environmentLabel={activeTargetEnv?.remote_label ?? null}
          onClose={() => setBrowseOpen(false)}
          onPick={(picked) => {
            setWorkspacePath(picked.path);
            setBrowseOpen(false);
            void validateWorkspacePath(picked.path);
          }}
        />
      )}
      {loginInstance && (
        <ProviderLoginModal
          instance={loginInstance}
          autoStart
          onClose={() => {
            const closing = loginInstanceRef.current;
            setLoginInstance((current) => (current?.id === closing?.id ? null : current));
            if (closing && studioCreatedInstanceIdRef.current === closing.id) {
              cleanupAbandonedStudioInstance(closing);
            }
          }}
          onInstance={(updated) => {
            setLoginInstance((current) => (current?.id === updated.id ? updated : current));
          }}
          onSignedIn={(signedIn) => {
            if (studioCreatedInstanceIdRef.current === signedIn.id) {
              studioCreatedInstanceIdRef.current = null;
            }
            setProviderInstanceId(signedIn.id);
            setLoginInstance(null);
            void providerInstances.reload();
            void probeModels(signedIn.provider_id, {
              refresh: true,
              installIfMissing: false,
              providerInstanceId: signedIn.id,
            });
          }}
        />
      )}
    </div>
  );
}

function StudioFolderPickerDialog({ initialPath, environmentId = null, environmentLabel = null, onClose, onPick }: {
  initialPath?: string;
  environmentId?: string | null;
  environmentLabel?: string | null;
  onClose: () => void;
  onPick: (picked: PickedFolder) => void;
}) {
  const pickerRef = useRef<HTMLElement>(null);
  useDialogFocus(true, onClose, pickerRef);
  return createPortal(
    <div className="fixed inset-0 z-[92] flex items-end justify-center bg-slate-950/42 p-0 backdrop-blur-[2px] md:items-center md:p-6" role="presentation" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <section ref={pickerRef} role="dialog" aria-modal="true" aria-labelledby="studio-folder-picker-title" className="card max-h-[88dvh] w-full overflow-y-auto rounded-t-[18px] p-4 shadow-2xl md:max-w-xl md:rounded-[14px]">
        <div className="mb-3 flex items-start justify-between gap-3">
          <div>
            <h2 id="studio-folder-picker-title" className="section-title">Choose a workspace folder</h2>
            <p className="hint mt-1">{environmentId ? `Pick a real folder on ${environmentLabel || environmentId}.` : "Pick a real folder on the daemon's computer."}</p>
          </div>
          <button type="button" onClick={onClose} aria-label="Close folder browser" className="ghost-button size-11 md:size-9"><X className="size-4" /></button>
        </div>
        <FolderPicker key={environmentId || 'local'} compact initialPath={initialPath} environmentId={environmentId} environmentLabel={environmentLabel} onCancel={onClose} onPick={onPick} />
      </section>
    </div>,
    document.body,
  );
}


function StudioMessageDialog({ title, message, loading = false, summonNew = false }: { title: string; message: string; loading?: boolean; summonNew?: boolean }) {
  const { closeStudio, openStudio } = useWorkspace();
  const dialogRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  useDialogFocus(true, closeStudio, dialogRef, closeRef);
  return (
    <div className="fixed inset-0 z-[55] grid place-items-center bg-slate-950/45 p-4 backdrop-blur-[3px]" data-testid="studio-backdrop">
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="studio-title" tabIndex={-1} className="studio-dialog w-[min(92vw,26rem)] rounded-2xl border border-line-strong bg-surface p-5 text-center text-ink shadow-pop">
        <div className="flex justify-end">
          <button ref={closeRef} type="button" onClick={closeStudio} className="ghost-button size-9" aria-label="Close droplet studio">
            <X className="size-5" />
          </button>
        </div>
        {loading && <Loader2 className="mx-auto size-7 animate-spin text-accent" aria-hidden />}
        <h2 id="studio-title" className="mt-1 text-base font-semibold tracking-[-0.02em]">3D Droplet Studio</h2>
        <p className="mt-2 text-sm font-semibold text-ink">{title}</p>
        <p className="mt-1 text-sm leading-relaxed text-ink-2">{message}</p>
        <div className="mt-4 flex flex-wrap justify-center gap-2">
          {summonNew && (
            <button type="button" onClick={() => openStudio(null)} className="cute-button h-9 px-4">
              <Plus className="size-4" /> Summon a new droplet
            </button>
          )}
          <button type="button" onClick={closeStudio} className="outline-button h-9 px-4">Close</button>
        </div>
      </div>
    </div>
  );
}

export function DropletStudio() {
  const { state } = useWorkspace();
  if (!state.studioOpen) return null;
  if (state.connectionMode === 'connecting') {
    return <StudioMessageDialog loading title="Preparing the studio…" message="Loading droplets and provider defaults before the form opens." />;
  }
  if (state.studioAgentId && !state.agents.some((agent) => agent.id === state.studioAgentId)) {
    const locked = state.connectionMode === 'locked';
    return (
      <StudioMessageDialog
        title={locked ? 'OpenSUI is locked' : 'Droplet not found'}
        message={locked ? 'Unlock OpenSUI before checking this droplet link.' : 'No active droplet with this id exists in the current workspace. The link may be stale, or the droplet may have been archived.'}
        summonNew={!locked}
      />
    );
  }
  // Closing unmounts the dialog and the key changes with the subject, so the form always starts fresh.
  return <StudioDialog key={state.studioAgentId ?? 'new'} />;
}
