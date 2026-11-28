import { useRef, useState, type ReactNode } from 'react';
import { Copy, Palette, Plus, Save, Sparkles, Wand2, X } from 'lucide-react';
import { DropletView } from '../../components/sui-droplet-3d';
import { PanelError } from '../../components/ui/PanelError';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { defaultDroplet } from '../../lib/demo-data';
import { cx, statusLabel } from '../../lib/utils';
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
  type ProviderCapability,
  type SuiDropletConfig,
  type UpdateAgentRequest,
} from '../../types/protocol';

const shapes: Array<{ key: DropletShape; label: string; hint: string }> = [
  { key: 'classic_tear', label: 'Classic Tear', hint: 'soft timeless droplet' },
  { key: 'chubby_mochi', label: 'Chubby Mochi', hint: 'round and squishy' },
  { key: 'aqua_jellyfish', label: 'Aqua Jellyfish', hint: 'dreamy scalloped skirt' },
  { key: 'rain_spirit', label: 'Rain Spirit', hint: 'slender gentle spirit' },
  { key: 'sui_dragon_chibi', label: 'Sui Dragon Chibi', hint: 'tiny guardian dragon' },
];

const materials: Array<{ key: DropletMaterial; label: string; hint: string }> = [
  { key: 'aqua_glass', label: 'Aqua Glass', hint: 'transmission + glowing core' },
  { key: 'jelly_slime', label: 'Jelly Slime', hint: 'glossy translucent bounce' },
  { key: 'plush_felt', label: 'Plush Felt', hint: 'fuzzy matte velvet rim' },
  { key: 'cyber_mercury', label: 'Cyber Mercury', hint: 'chrome neon reflective' },
];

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

function OptionButton({ selected, children, onClick, hint }: { selected: boolean; children: ReactNode; onClick: () => void; hint?: string }) {
  return (
    <button
      type="button"
      onClick={onClick}
      title={hint}
      aria-pressed={selected}
      className={cx(
        'rounded-2xl border px-3 py-2 text-left text-xs font-black transition hover:-translate-y-0.5',
        selected ? 'border-sky-400 bg-sky-100 text-sky-800 shadow-md shadow-sky-100' : 'border-white/60 bg-white/40 text-slate-500 hover:bg-white/75',
      )}
    >
      {children}
    </button>
  );
}

function Step({ number, title, children }: { number: number; title: string; children: ReactNode }) {
  return (
    <section>
      <h3 className="mb-2 flex items-center gap-2 text-sm font-black text-slate-800">
        <span className="grid size-6 place-items-center rounded-full bg-sky-100 text-xs text-sky-700">{number}</span> {title}
      </h3>
      {children}
    </section>
  );
}

const fieldClass = 'mt-1 w-full rounded-2xl border border-white/60 bg-white/70 px-3 py-2 text-sm font-semibold disabled:cursor-not-allowed disabled:text-slate-400';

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
      className="fixed inset-0 z-[55] overflow-y-auto bg-sky-950/30 p-3 backdrop-blur-sm md:p-6"
      onMouseDown={(event) => {
        pressStartedOnBackdrop.current = event.target === event.currentTarget;
      }}
      onClick={(event) => {
        // Only a press that began on the backdrop closes, so a drag out of a field does not.
        if (event.target === event.currentTarget && pressStartedOnBackdrop.current) closeStudio();
      }}
      data-testid="studio-backdrop"
    >
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="studio-title" tabIndex={-1} className="glass-panel studio-dialog mx-auto max-w-6xl overflow-hidden rounded-[2rem] text-slate-700 shadow-2xl">
        <div className="flex items-center justify-between border-b border-white/50 px-4 py-3 md:px-6">
          <div>
            <h2 id="studio-title" className="flex items-center gap-2 text-lg font-black text-slate-900"><Wand2 className="size-5 text-sky-500" /> 3D Droplet Studio</h2>
            <div className="text-xs font-bold text-slate-500">{title} · Shape → Material → Color → Face & Props</div>
          </div>
          <button ref={closeRef} type="button" onClick={closeStudio} className="icon-button size-9" aria-label="Close droplet studio">
            <X className="size-5" />
          </button>
        </div>
        <div className="grid gap-0 lg:grid-cols-[390px_1fr]">
          <section className="border-b border-white/50 bg-white/25 p-4 lg:border-r lg:border-b-0">
            <div className="relative mx-auto aspect-square max-h-[390px] overflow-hidden rounded-[2rem] border border-white/60 bg-gradient-to-br from-sky-100/70 to-cyan-50/60 shadow-inner">
              <DropletView size="hero" config={config} status={previewStatus} spin scale={0.84} className="absolute inset-0" label="Live swaying droplet preview" modal />
              <div className="absolute bottom-3 left-3 rounded-full bg-white/70 px-3 py-1 text-xs font-black text-sky-700 shadow">{statusLabel(previewStatus)}</div>
            </div>
            <div className="mt-4">
              <div className="mb-2 text-[11px] font-black tracking-wide text-sky-800 uppercase">Preview all 15 poses <span className="font-bold normal-case text-slate-400">(doesn’t change the agent)</span></div>
              <div className="grid max-h-44 grid-cols-2 gap-1.5 overflow-y-auto pr-1">
                {AGENT_STATUSES.map((status) => (
                  <button
                    key={status}
                    type="button"
                    onClick={() => setPreviewStatus(status)}
                    aria-pressed={previewStatus === status}
                    className={cx('rounded-xl px-2 py-1.5 text-left text-[10px] font-black transition', previewStatus === status ? 'bg-sky-500 text-white shadow' : 'bg-white/45 text-slate-500 hover:bg-white/80')}
                  >
                    {statusLabel(status)}
                  </button>
                ))}
              </div>
            </div>
          </section>
          <form
            className="p-4 md:p-5 lg:max-h-[calc(100vh-9rem)] lg:overflow-y-auto"
            onSubmit={(event) => {
              event.preventDefault();
              void submit();
            }}
          >
            <div className="space-y-5">
              <Step number={1} title="Shape">
                <div className="grid grid-cols-2 gap-2 md:grid-cols-5">
                  {shapes.map((shape) => (
                    <OptionButton key={shape.key} selected={config.shape === shape.key} hint={shape.hint} onClick={() => update('shape', shape.key)}>
                      {shape.label}
                      <span className="block text-[9px] font-bold opacity-70">{shape.hint}</span>
                    </OptionButton>
                  ))}
                </div>
              </Step>
              <Step number={2} title="Material">
                <div className="grid grid-cols-2 gap-2 md:grid-cols-4">
                  {materials.map((material) => (
                    <OptionButton key={material.key} selected={config.material === material.key} hint={material.hint} onClick={() => update('material', material.key)}>
                      {material.label}
                      <span className="block text-[9px] font-bold opacity-70">{material.hint}</span>
                    </OptionButton>
                  ))}
                </div>
              </Step>
              <Step number={3} title="Color & Core Glow">
                <div className="grid gap-2 rounded-3xl border border-white/60 bg-white/35 p-3 md:grid-cols-3">
                  {([
                    ['primary_color', 'Body'],
                    ['core_glow_color', 'Core Glow'],
                    ['accent_color', 'Accent'],
                  ] as const).map(([key, text]) => (
                    <label key={key} className="flex items-center gap-3 rounded-2xl bg-white/45 p-2 text-xs font-black text-slate-600">
                      <input type="color" value={config[key]} onChange={(event) => update(key, event.target.value)} className="size-10 cursor-pointer rounded-xl border-0 bg-transparent" />
                      <span>{text}<span className="block font-mono text-[10px] font-bold text-slate-400">{config[key]}</span></span>
                    </label>
                  ))}
                </div>
              </Step>
              <Step number={4} title="Friendly Resting Face & Props">
                <div className="grid gap-3">
                  <div className="grid grid-cols-2 gap-2 md:grid-cols-4">
                    {RESTING_EXPRESSIONS.map((expression) => (
                      <OptionButton key={expression} selected={config.resting_expression === expression} onClick={() => update('resting_expression', expression)}>
                        {label(expression)}
                      </OptionButton>
                    ))}
                  </div>
                  <div className="grid gap-2 md:grid-cols-3">
                    <label className="text-xs font-black text-slate-600">Headgear
                      <select value={config.headgear} onChange={(event) => update('headgear', event.target.value as DropletHeadgear)} className={fieldClass}>
                        {headgear.map((item) => <option key={item} value={item}>{label(item)}</option>)}
                      </select>
                    </label>
                    <label className="text-xs font-black text-slate-600">Eyewear
                      <select value={config.eyewear} onChange={(event) => update('eyewear', event.target.value as DropletEyewear)} className={fieldClass}>
                        {eyewear.map((item) => <option key={item} value={item}>{label(item)}</option>)}
                      </select>
                    </label>
                    <label className="text-xs font-black text-slate-600">Particles
                      <select value={config.particles} onChange={(event) => update('particles', event.target.value as DropletParticles)} className={fieldClass}>
                        {particles.map((item) => <option key={item} value={item}>{label(item)}</option>)}
                      </select>
                    </label>
                  </div>
                </div>
              </Step>
              <section className="rounded-3xl border border-sky-100 bg-sky-50/55 p-4">
                <h3 className="mb-3 flex items-center gap-2 text-sm font-black text-slate-800"><Sparkles className="size-4 text-sky-500" /> Teammate details</h3>
                <div className="grid gap-3 md:grid-cols-2">
                  <label className="text-xs font-black text-slate-600">Name
                    <input value={name} onChange={(event) => setName(event.target.value)} placeholder="Nami" className={fieldClass} />
                  </label>
                  <label className="text-xs font-black text-slate-600">Role title
                    <input value={roleTitle} onChange={(event) => setRoleTitle(event.target.value)} placeholder="Mobile QA Specialist" className={fieldClass} />
                  </label>
                </div>

                <fieldset className="mt-3" disabled={Boolean(editing)}>
                  <legend className="text-xs font-black text-slate-600">Execution role</legend>
                  <div className="mt-1 grid grid-cols-2 gap-2">
                    {ROLES.map((role) => (
                      <label key={role.key} className={cx('role-option cursor-pointer rounded-2xl border p-2.5 transition', executionRole === role.key ? 'border-sky-400 bg-sky-100' : 'border-white/60 bg-white/50', editing && 'cursor-not-allowed opacity-60')}>
                        <input type="radio" name="execution-role" value={role.key} checked={executionRole === role.key} onChange={() => setExecutionRole(role.key)} className="sr-only" />
                        <span className="block text-xs font-black text-slate-800">{role.label}</span>
                        <span className="block text-[11px] font-bold text-slate-500">{role.hint}</span>
                      </label>
                    ))}
                  </div>
                </fieldset>

                <label className="mt-3 block text-xs font-black text-slate-600">Workspace path <span className="font-bold text-slate-400">on the daemon host</span>
                  <input
                    value={workspacePath}
                    onChange={(event) => setWorkspacePath(event.target.value)}
                    disabled={Boolean(editing)}
                    list="studio-workspace-paths"
                    placeholder="/home/you/projects/my-repo"
                    spellCheck={false}
                    aria-invalid={Boolean(pathError)}
                    className={cx(fieldClass, 'font-mono text-xs')}
                  />
                  <datalist id="studio-workspace-paths">
                    {knownPaths.map((path) => <option key={path} value={path} />)}
                  </datalist>
                  {pathError && !editing && <span className="mt-1 block text-[11px] font-black text-rose-600">{pathError}</span>}
                </label>

                <PanelError panel="providers" className="mt-3" />
                <div className="mt-3 grid gap-3 md:grid-cols-2">
                  <label className="text-xs font-black text-slate-600">Provider
                    <select
                      value={provider}
                      onChange={(event) => {
                        setChosenProvider(event.target.value);
                        setChosenModel(null);
                        setCustomModel(false);
                      }}
                      className={fieldClass}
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
                  <label className="text-xs font-black text-slate-600">Model
                    {!typingModel ? (
                      <select
                        value={model}
                        onChange={(event) => {
                          if (event.target.value === CUSTOM_MODEL) {
                            setCustomModel(true);
                            setChosenModel('');
                          } else setChosenModel(event.target.value);
                        }}
                        className={fieldClass}
                      >
                        {model && !models.includes(model) && <option value={model}>{model} (current)</option>}
                        {models.map((item) => <option key={item} value={item}>{item}</option>)}
                        <option value={CUSTOM_MODEL}>Type a model id…</option>
                      </select>
                    ) : (
                      <input value={model} onChange={(event) => setChosenModel(event.target.value)} placeholder="model id" spellCheck={false} className={fieldClass} />
                    )}
                  </label>
                </div>
                {live && !preferred && !state.panelErrors.providers && (
                  <p role="alert" className="mt-2 rounded-2xl bg-amber-50 px-3 py-2 text-xs font-black text-amber-800">
                    No provider CLI was detected on the daemon host. Install one (for example Claude Code or Codex), then refresh.
                  </p>
                )}

                <label className="mt-3 block text-xs font-black text-slate-600">Access policy
                  <select value={accessPolicy} onChange={(event) => setAccessPolicy(event.target.value as AccessPolicy)} className={fieldClass}>
                    {ACCESS_POLICIES.map((item) => <option key={item} value={item}>{ACCESS_POLICY_LABELS[item].label}</option>)}
                  </select>
                  <span className={cx('mt-1 block text-[11px] font-bold', accessPolicy === 'FULL_AUTO_MERGE' ? 'text-amber-700' : 'text-slate-400')}>{ACCESS_POLICY_LABELS[accessPolicy].hint}</span>
                </label>

                <label className="mt-3 block text-xs font-black text-slate-600">Standing instructions
                  <textarea
                    value={prompt}
                    onChange={(event) => setPrompt(event.target.value)}
                    disabled={Boolean(editing)}
                    placeholder="Verify mobile UI parity with browser and emulator evidence before asking me."
                    rows={3}
                    className={cx(fieldClass, 'resize-none')}
                  />
                </label>
                {editing && <p className="mt-2 text-[11px] font-bold text-slate-400">Execution role, workspace, and instructions are set at summon time and can’t be edited yet.</p>}

                <div className="mt-4 flex flex-wrap items-center gap-2">
                  <button type="submit" disabled={busy || missing.length > 0} className="cute-button flex h-10 items-center rounded-full px-4 text-xs font-black">
                    {editing ? <Save className="mr-1 size-4" /> : <Plus className="mr-1 size-4" />}
                    {busy ? 'Working…' : editing ? 'Save changes' : 'Summon New Droplet'}
                  </button>
                  {editing && (
                    <button type="button" onClick={() => openStudio(null)} className="icon-button h-10 rounded-full px-4 text-xs font-black">
                      <Copy className="mr-1 size-4" /> Summon another
                    </button>
                  )}
                  <button type="button" onClick={() => setConfig(defaultDroplet)} className="icon-button h-10 rounded-full px-4 text-xs font-black">
                    <Palette className="mr-1 size-4" /> Reset look
                  </button>
                  {missing.length > 0 && <span className="text-[11px] font-bold text-slate-500">Still needs {missing.join(', ')}.</span>}
                </div>
              </section>
            </div>
          </form>
        </div>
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
