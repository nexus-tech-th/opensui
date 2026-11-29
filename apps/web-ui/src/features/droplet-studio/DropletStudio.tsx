import { useRef, useState, type ReactNode } from 'react';
import { Copy, Plus, RotateCcw, Save, X } from 'lucide-react';
import { DropletView } from '../../components/sui-droplet-3d';
import { EyePair } from '../../components/sui-droplet-3d/CssDroplet';
import { EYE_STYLES } from '../../components/sui-droplet-3d/eyes';
import { silhouettePath } from '../../components/sui-droplet-3d/profiles';
import { PanelError } from '../../components/ui/PanelError';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { defaultDroplet } from '../../lib/demo-data';
import { cx, mixHex, statusLabel } from '../../lib/utils';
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
  type RestingExpression,
  type ProviderCapability,
  type SuiDropletConfig,
  type UpdateAgentRequest,
} from '../../types/protocol';
import { AcpRegistryPicker } from './AcpRegistryPicker';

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

function label(value: string): string {
  return value.replaceAll('_', ' ').replace(/\b\w/g, (letter) => letter.toUpperCase());
}

/** The first installed provider. The test-only `mock` adapter is never a default. */
export function defaultProvider(providers: ProviderCapability[]): ProviderCapability | null {
  return firstAvailableProvider(providers.filter((provider) => provider.provider_id !== 'mock'));
}

export function buildAgentPatch(
  agent: Agent,
  next: { name: string; roleTitle: string; config: SuiDropletConfig; provider: string; model: string; access: AccessPolicy },
): UpdateAgentRequest {
  const patch: UpdateAgentRequest = {};
  if (next.name.trim() !== agent.name) patch.name = next.name.trim();
  if (next.roleTitle.trim() !== agent.role_title) patch.role_title = next.roleTitle.trim();
  const keys = Object.keys(next.config) as Array<keyof SuiDropletConfig>;
  if (keys.some((key) => next.config[key] !== agent.droplet_config[key])) patch.droplet_config = next.config;
  if (next.provider !== agent.primary_provider) patch.primary_provider = next.provider;
  if (next.model.trim() !== agent.primary_model) patch.primary_model = next.model.trim();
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

const optional = 'font-normal text-ink-3';

function StudioDialog() {
  const { state, closeStudio, openStudio, summonDroplet, updateAgent } = useWorkspace();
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

  const dialogRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const pressStartedOnBackdrop = useRef(false);
  useDialogFocus(true, closeStudio, dialogRef, closeRef);

  const provider = chosenProvider ?? preferred?.provider_id ?? '';
  const capability = state.providers.find((item) => item.provider_id === provider);
  const models = capability?.models ?? [];
  const model = chosenModel ?? models[0] ?? '';
  const typingModel = customModel || models.length === 0;
  const knownPaths = Array.from(new Set(state.agents.map((agent) => agent.workspace_path).filter(Boolean)));
  const pathError = workspacePath.trim() && !isAbsoluteWorkspacePath(workspacePath) ? 'Use an absolute path, like /home/you/projects/app.' : null;
  const live = state.connectionMode === 'live';
  const busy = Boolean(state.busy.summon) || Boolean(editing && state.busy[`agent:${editing.id}`]);

  const missing = [
    !name.trim() && 'a name',
    !roleTitle.trim() && 'a role title',
    !provider && 'a provider',
    !model.trim() && 'a model',
    !editing && !isAbsoluteWorkspacePath(workspacePath) && 'a workspace path',
    !editing && !prompt.trim() && 'standing instructions',
  ].filter((item): item is string => Boolean(item));

  const update = <K extends keyof SuiDropletConfig>(key: K, value: SuiDropletConfig[K]) => {
    setConfig((current) => ({ ...current, [key]: value }));
  };

  const useAcpProvider = (providerId: string) => {
    setChosenProvider(providerId);
    setChosenModel('default');
    setCustomModel(false);
  };

  const submit = async () => {
    if (missing.length > 0) return;
    if (editing) {
      const patch = buildAgentPatch(editing, { name, roleTitle, config, provider, model, access: accessPolicy });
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
    });
  };

  const title = editing ? `Editing ${editing.name}` : 'Summon a new droplet';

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
            <div className="mt-0.5 truncate text-xs text-ink-3">{title} · Shape → Material → Color → Eyes & Props</div>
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
              <div className="studio-stage relative h-[min(340px,36vh)] min-h-56 shrink-0 overflow-hidden rounded-xl border border-line">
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

            <div className="chat-scroll flex flex-col gap-6 p-4 md:min-h-0 md:overflow-y-auto md:p-5">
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
              <section className="border-t border-line pt-5">
                <h3 className="section-title mb-3">Teammate details</h3>
                <div className="grid gap-3 sm:grid-cols-2">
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

                <label className="field-label mt-3">
                  <span>Workspace path <span className={optional}>on the daemon host</span></span>
                  <input
                    value={workspacePath}
                    onChange={(event) => setWorkspacePath(event.target.value)}
                    disabled={Boolean(editing)}
                    list="studio-workspace-paths"
                    placeholder="/home/you/projects/my-repo"
                    spellCheck={false}
                    aria-invalid={Boolean(pathError)}
                    className="field font-mono md:text-[12.5px]!"
                  />
                </label>
                <datalist id="studio-workspace-paths">
                  {knownPaths.map((path) => <option key={path} value={path} />)}
                </datalist>
                {pathError && !editing && <p className="mt-1 text-xs text-bad">{pathError}</p>}

                <PanelError panel="providers" className="mt-3" />
                <div className="mt-3 grid gap-3 sm:grid-cols-2">
                  <label className="field-label">Provider
                    <select
                      value={provider}
                      onChange={(event) => {
                        setChosenProvider(event.target.value);
                        setChosenModel(null);
                        setCustomModel(false);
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
                <AcpRegistryPicker currentProvider={provider} onUseAgent={useAcpProvider} />
                {live && !preferred && !state.panelErrors.providers && (
                  <p role="alert" className="mt-2 rounded-lg bg-warn-soft px-3 py-2 text-xs text-warn">
                    No provider CLI was detected on the daemon host. Install one (for example Claude Code or Codex), then refresh.
                  </p>
                )}

                <label className="field-label mt-3">Access policy
                  <select value={accessPolicy} onChange={(event) => setAccessPolicy(event.target.value as AccessPolicy)} className="field">
                    {ACCESS_POLICIES.map((item) => <option key={item} value={item}>{ACCESS_POLICY_LABELS[item].label}</option>)}
                  </select>
                </label>
                <p className={cx('mt-1 text-xs', accessPolicy === 'FULL_AUTO_MERGE' ? 'text-warn' : 'text-ink-3')}>{ACCESS_POLICY_LABELS[accessPolicy].hint}</p>

                <label className="field-label mt-3">Standing instructions
                  <textarea
                    value={prompt}
                    onChange={(event) => setPrompt(event.target.value)}
                    disabled={Boolean(editing)}
                    placeholder="Verify mobile UI parity with browser and emulator evidence before asking me."
                    rows={3}
                    className="field resize-none"
                  />
                </label>
                {editing && <p className="hint mt-2">Execution role, workspace, and instructions are set at summon time and can’t be edited yet.</p>}
              </section>
            </div>
          </div>

          {/* Outside every scroll container, so the way out and the way forward never leave the screen. */}
          <footer className="flex shrink-0 flex-wrap items-center gap-x-2 gap-y-1.5 border-t border-line bg-surface px-3 py-2.5 pb-[max(0.625rem,env(safe-area-inset-bottom))] md:px-5 md:py-3">
            <button type="button" onClick={() => setConfig(defaultDroplet)} className="ghost-button h-9 px-2 max-md:h-11" title="Reset the droplet’s look to the default">
              <RotateCcw className="size-3.5" /> Reset look
            </button>
            {editing && (
              <button type="button" onClick={() => openStudio(null)} className="ghost-button h-9 px-2 max-sm:hidden">
                <Copy className="size-3.5" /> Summon another
              </button>
            )}
            <span className="min-w-0 text-xs text-ink-3 max-md:order-first max-md:w-full md:ml-2 md:flex-1 md:truncate" title={missing.length > 0 ? `Still needs ${missing.join(', ')}.` : undefined}>
              {missing.length > 0 && `Still needs ${missing.join(', ')}.`}
            </span>
            <button type="button" onClick={closeStudio} className="outline-button ml-auto h-9 px-3.5 max-md:h-11">
              Cancel
            </button>
            <button type="submit" disabled={busy || missing.length > 0} className="cute-button h-9 px-4 max-md:h-11">
              {editing ? <Save className="size-4" /> : <Plus className="size-4" />}
              {busy ? 'Working…' : editing ? 'Save Changes' : 'Summon Droplet'}
            </button>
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
