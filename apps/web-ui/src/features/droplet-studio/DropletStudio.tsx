import { useEffect, useMemo, useState } from 'react';
import { Check, Palette, Plus, RotateCcw, Save, Sparkles, Wand2, X } from 'lucide-react';
import { defaultDroplet } from '../../lib/demo-data';
import { cx, statusLabel } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type {
  AgentStatus,
  DropletEyewear,
  DropletHeadgear,
  DropletMaterial,
  DropletParticles,
  DropletShape,
  RestingExpression,
  SuiDropletConfig,
} from '../../types/protocol';
import { DropletView } from '../../components/sui-droplet-3d';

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

const expressions: RestingExpression[] = ['cheerful', 'attentive', 'curious', 'proud', 'calm_zen', 'excited', 'shy', 'cool'];
const headgear: DropletHeadgear[] = ['none', 'lotus_leaf', 'dev_headphones', 'builder_helmet', 'ice_crown', 'bot_antenna'];
const eyewear: DropletEyewear[] = ['none', 'nerd_glasses', 'pixel_shades', 'cyber_visor'];
const particles: DropletParticles[] = ['none', 'bubbles', 'sparkles', 'orbit_drops'];
const statuses: AgentStatus[] = [
  'IDLE',
  'ROUTINE_CHECKING',
  'PLANNING',
  'CODING',
  'WAITING_FOR_CHILDREN',
  'VERIFYING',
  'SELF_HEALING',
  'COMPACTING',
  'HUMAN_TAKEOVER',
  'FAILOVER_SWITCHING',
  'RATE_LIMIT_WAITING',
  'WAITING_TEAMMATE',
  'NEEDS_REVIEW',
  'NEEDS_YOU',
  'PAUSED',
];

function label(value: string): string {
  return value.replaceAll('_', ' ').replace(/\b\w/g, (letter) => letter.toUpperCase());
}

function OptionButton({ selected, children, onClick, hint }: { selected: boolean; children: React.ReactNode; onClick: () => void; hint?: string }) {
  return (
    <button
      type="button"
      onClick={onClick}
      title={hint}
      className={cx(
        'rounded-2xl border px-3 py-2 text-left text-xs font-black transition hover:-translate-y-0.5',
        selected ? 'border-sky-400 bg-sky-100 text-sky-800 shadow-md shadow-sky-100' : 'border-white/60 bg-white/40 text-slate-500 hover:bg-white/75',
      )}
    >
      {children}
    </button>
  );
}

export function DropletStudio() {
  const { state, closeStudio, summonDroplet, updateDropletConfig, updateAgentStatus } = useWorkspace();
  const editingAgent = state.agents.find((agent) => agent.id === state.studioAgentId) ?? null;
  const [config, setConfig] = useState<SuiDropletConfig>(editingAgent?.droplet_config ?? defaultDroplet);
  const [previewStatus, setPreviewStatus] = useState<AgentStatus>(editingAgent?.status ?? 'IDLE');
  const [name, setName] = useState('Nami');
  const [roleTitle, setRoleTitle] = useState('Mobile QA Specialist');
  const [prompt, setPrompt] = useState('Summon a gentle droplet who verifies mobile UI parity with browser and emulator evidence.');
  const [provider, setProvider] = useState('mock');
  const [model, setModel] = useState('Demo Droplet');

  useEffect(() => {
    if (!state.studioOpen) return;
    setConfig(editingAgent?.droplet_config ?? defaultDroplet);
    setPreviewStatus(editingAgent?.status ?? 'IDLE');
    if (editingAgent) {
      setName(editingAgent.name);
      setRoleTitle(editingAgent.role_title);
      setPrompt(editingAgent.standing_instructions);
      setProvider(editingAgent.primary_provider);
      setModel(editingAgent.primary_model);
    }
  }, [state.studioOpen, editingAgent?.id]);

  const canSummon = useMemo(() => name.trim().length > 0 && roleTitle.trim().length > 0 && prompt.trim().length > 0, [name, roleTitle, prompt]);
  if (!state.studioOpen) return null;

  const update = <K extends keyof SuiDropletConfig>(key: K, value: SuiDropletConfig[K]) => {
    setConfig((current) => ({ ...current, [key]: value }));
  };

  const chooseStatus = (status: AgentStatus) => {
    setPreviewStatus(status);
    if (editingAgent) updateAgentStatus(editingAgent.id, status);
  };

  return (
    <div className="fixed inset-0 z-20 overflow-y-auto bg-sky-950/18 p-3 backdrop-blur-sm md:p-6" role="dialog" aria-modal="true" aria-label="3D Droplet Studio">
      <div className="glass-panel mx-auto max-w-6xl overflow-hidden rounded-[2rem] text-slate-700 shadow-2xl">
        <div className="flex items-center justify-between border-b border-white/50 px-4 py-3 md:px-6">
          <div>
            <div className="flex items-center gap-2 text-lg font-black text-slate-900"><Wand2 className="size-5 text-sky-500" /> 3D Droplet Studio</div>
            <div className="text-xs font-bold text-slate-500">Shape → Material → Color/Core Glow → Friendly Face & Props</div>
          </div>
          <button type="button" onClick={closeStudio} className="icon-button size-9" aria-label="Close droplet studio">
            <X className="size-5" />
          </button>
        </div>
        <div className="grid gap-0 lg:grid-cols-[390px_1fr]">
          <section className="border-b border-white/50 bg-white/25 p-4 lg:border-r lg:border-b-0">
            <div className="relative mx-auto aspect-square max-h-[390px] overflow-hidden rounded-[2rem] border border-white/60 bg-gradient-to-br from-sky-100/70 to-cyan-50/60 shadow-inner">
              <DropletView config={config} status={previewStatus} spin scale={1.05} className="absolute inset-0" label="Live spinning droplet preview" modal />
              <div className="absolute bottom-3 left-3 rounded-full bg-white/70 px-3 py-1 text-xs font-black text-sky-700 shadow">{statusLabel(previewStatus)}</div>
            </div>
            <div className="mt-4">
              <div className="mb-2 text-[11px] font-black tracking-wide text-sky-800 uppercase">Test all 15 canonical states</div>
              <div className="grid max-h-44 grid-cols-2 gap-1.5 overflow-y-auto pr-1">
                {statuses.map((status) => (
                  <button
                    key={status}
                    type="button"
                    onClick={() => chooseStatus(status)}
                    className={cx(
                      'rounded-xl px-2 py-1.5 text-left text-[10px] font-black transition',
                      previewStatus === status ? 'bg-sky-500 text-white shadow' : 'bg-white/45 text-slate-500 hover:bg-white/80',
                    )}
                  >
                    {statusLabel(status)}
                  </button>
                ))}
              </div>
            </div>
          </section>
          <section className="max-h-[calc(100vh-9rem)] overflow-y-auto p-4 md:p-5">
            <div className="space-y-5">
              <div>
                <div className="mb-2 flex items-center gap-2 text-sm font-black text-slate-800"><span className="grid size-6 place-items-center rounded-full bg-sky-100 text-xs text-sky-700">1</span> Shape</div>
                <div className="grid grid-cols-2 gap-2 md:grid-cols-5">
                  {shapes.map((shape) => (
                    <OptionButton key={shape.key} selected={config.shape === shape.key} hint={shape.hint} onClick={() => update('shape', shape.key)}>
                      {shape.label}
                      <span className="block text-[9px] font-bold opacity-70">{shape.hint}</span>
                    </OptionButton>
                  ))}
                </div>
              </div>
              <div>
                <div className="mb-2 flex items-center gap-2 text-sm font-black text-slate-800"><span className="grid size-6 place-items-center rounded-full bg-sky-100 text-xs text-sky-700">2</span> Material</div>
                <div className="grid grid-cols-2 gap-2 md:grid-cols-4">
                  {materials.map((material) => (
                    <OptionButton key={material.key} selected={config.material === material.key} hint={material.hint} onClick={() => update('material', material.key)}>
                      {material.label}
                      <span className="block text-[9px] font-bold opacity-70">{material.hint}</span>
                    </OptionButton>
                  ))}
                </div>
              </div>
              <div>
                <div className="mb-2 flex items-center gap-2 text-sm font-black text-slate-800"><span className="grid size-6 place-items-center rounded-full bg-sky-100 text-xs text-sky-700">3</span> Color & Core Glow</div>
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
              </div>
              <div>
                <div className="mb-2 flex items-center gap-2 text-sm font-black text-slate-800"><span className="grid size-6 place-items-center rounded-full bg-sky-100 text-xs text-sky-700">4</span> Friendly Resting Face & Props</div>
                <div className="grid gap-3">
                  <div className="grid grid-cols-2 gap-2 md:grid-cols-4">
                    {expressions.map((expression) => (
                      <OptionButton key={expression} selected={config.resting_expression === expression} onClick={() => update('resting_expression', expression)}>
                        {label(expression)}
                      </OptionButton>
                    ))}
                  </div>
                  <div className="grid gap-2 md:grid-cols-3">
                    <label className="text-xs font-black text-slate-600">Headgear
                      <select value={config.headgear} onChange={(event) => update('headgear', event.target.value as DropletHeadgear)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/55 px-3 py-2 outline-none">
                        {headgear.map((item) => <option key={item} value={item}>{label(item)}</option>)}
                      </select>
                    </label>
                    <label className="text-xs font-black text-slate-600">Eyewear
                      <select value={config.eyewear} onChange={(event) => update('eyewear', event.target.value as DropletEyewear)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/55 px-3 py-2 outline-none">
                        {eyewear.map((item) => <option key={item} value={item}>{label(item)}</option>)}
                      </select>
                    </label>
                    <label className="text-xs font-black text-slate-600">Particles
                      <select value={config.particles} onChange={(event) => update('particles', event.target.value as DropletParticles)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/55 px-3 py-2 outline-none">
                        {particles.map((item) => <option key={item} value={item}>{label(item)}</option>)}
                      </select>
                    </label>
                  </div>
                </div>
              </div>
              <div className="rounded-3xl border border-sky-100 bg-sky-50/55 p-4">
                <div className="mb-3 flex items-center gap-2 text-sm font-black text-slate-800"><Sparkles className="size-4 text-sky-500" /> One-sentence summoner</div>
                <div className="grid gap-3 md:grid-cols-2">
                  <label className="text-xs font-black text-slate-600">Name
                    <input value={name} onChange={(event) => setName(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none" />
                  </label>
                  <label className="text-xs font-black text-slate-600">Role
                    <input value={roleTitle} onChange={(event) => setRoleTitle(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none" />
                  </label>
                  <label className="text-xs font-black text-slate-600">Provider
                    <select value={provider} onChange={(event) => setProvider(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none">
                      {['mock', 'claude-code', 'codex', 'gemini', 'opencode', 'local'].map((item) => <option key={item} value={item}>{item}</option>)}
                    </select>
                  </label>
                  <label className="text-xs font-black text-slate-600">Model
                    <input value={model} onChange={(event) => setModel(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none" />
                  </label>
                </div>
                <label className="mt-3 block text-xs font-black text-slate-600">One sentence mission personality
                  <textarea value={prompt} onChange={(event) => setPrompt(event.target.value)} rows={3} className="mt-1 w-full resize-none rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none" />
                </label>
                <div className="mt-4 flex flex-wrap gap-2">
                  {editingAgent && (
                    <button
                      type="button"
                      onClick={() => {
                        updateDropletConfig(editingAgent.id, config);
                        closeStudio();
                      }}
                      className="icon-button h-10 rounded-full px-4 text-xs font-black"
                    >
                      <Save className="mr-1 size-4" /> Save appearance
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={!canSummon}
                    onClick={() => void summonDroplet({ name: name.trim(), roleTitle: roleTitle.trim(), prompt: prompt.trim(), config, provider, model })}
                    className="cute-button flex h-10 items-center rounded-full px-4 text-xs font-black"
                  >
                    {editingAgent ? <RotateCcw className="mr-1 size-4" /> : <Plus className="mr-1 size-4" />}
                    {editingAgent ? 'Summon as new droplet' : 'Summon New Droplet'}
                  </button>
                  <button type="button" onClick={() => setConfig(defaultDroplet)} className="icon-button h-10 rounded-full px-4 text-xs font-black">
                    <Palette className="mr-1 size-4" /> Reset look
                  </button>
                  {editingAgent && <span className="inline-flex items-center gap-1 rounded-full bg-emerald-50 px-3 py-1 text-[11px] font-black text-emerald-700"><Check className="size-3.5" /> editing {editingAgent.name}</span>}
                </div>
              </div>
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}
