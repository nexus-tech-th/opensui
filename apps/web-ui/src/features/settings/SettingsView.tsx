import { CloudOff, KeyRound, Link2, Palette, Server, ShieldCheck } from 'lucide-react';
import { BACKDROP_OPTIONS, THEME_OPTIONS } from '../../components/layout/LeftRail';
import { PanelError } from '../../components/ui/PanelError';
import { useReducedMotion } from '../../hooks/useReducedMotion';
import { currentRuntimeConfig, setSessionToken, type ApiConfigSource } from '../../lib/runtime-config';
import { cx } from '../../lib/utils';
import { accessPolicyLabel, normalizeSandboxTier } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import { KnowledgeContextCard } from './KnowledgeContextCard';

const SOURCE_LABELS: Record<ApiConfigSource, string> = {
  'same-origin': 'Same origin (served by the daemon or the dev proxy)',
  tauri: 'OpenSUI desktop app bridge',
  'window-config': 'Host-provided page config',
  'local-storage': 'Saved in this browser',
};

function Fact({ term, detail }: { term: string; detail: string }) {
  return (
    <div className="flex gap-2 rounded-2xl bg-white/60 px-3 py-1.5 text-xs font-bold">
      <dt className="w-16 shrink-0 text-slate-400">{term}</dt>
      <dd className="min-w-0 break-all text-slate-700">{detail}</dd>
    </div>
  );
}

function ConnectionCard() {
  const { state, refreshWorkspace } = useWorkspace();
  const config = currentRuntimeConfig();
  const auth = config.tokenWithheld
    ? 'Token withheld: the connection is not encrypted'
    : config.token
      ? 'Bearer token configured (hidden)'
      : 'No bearer token; uses a session cookie if the daemon set one';
  return (
    <div className="soft-card rounded-3xl p-4">
      <h2 className="flex items-center gap-2 text-sm font-black text-slate-800"><Link2 className="size-5 text-sky-500" /> Daemon connection</h2>
      <dl className="mt-3 grid gap-1.5">
        <Fact term="Status" detail={state.connectionNote ?? 'Unknown'} />
        <Fact term="Source" detail={SOURCE_LABELS[config.source]} />
        <Fact term="Address" detail={config.baseUrl || window.location.origin} />
        <Fact term="Auth" detail={auth} />
      </dl>
      {config.token && config.source === 'local-storage' && (
        <button
          type="button"
          className="icon-button mt-3 h-8 rounded-full px-3 text-xs font-black"
          onClick={() => {
            setSessionToken(null);
            void refreshWorkspace();
          }}
        >
          Forget saved token
        </button>
      )}
    </div>
  );
}

function ProvidersCard() {
  const { state } = useWorkspace();
  return (
    <div className="soft-card rounded-3xl p-4">
      <h2 className="flex items-center gap-2 text-sm font-black text-slate-800"><KeyRound className="size-5 text-amber-500" /> Providers</h2>
      <PanelError panel="providers" className="mt-2" />
      <ul className="mt-3 space-y-1.5">
        {state.providers.map((provider) => (
          <li key={provider.provider_id} className="flex flex-wrap items-center gap-2 rounded-2xl bg-white/60 px-3 py-2">
            <span className="min-w-0 flex-1">
              <span className="block text-xs font-black text-slate-800">{provider.display_name}</span>
              <span className="block text-[10px] font-bold text-slate-400">
                {provider.models.length} model{provider.models.length === 1 ? '' : 's'}
                {provider.supports_resume ? ' · resume' : ''}
                {provider.supports_mcp ? ' · MCP' : ''}
              </span>
            </span>
            <span className={cx('rounded-full px-2 py-0.5 text-[10px] font-black', provider.binary_available ? 'bg-emerald-50 text-emerald-700' : 'bg-slate-100 text-slate-500')}>
              {provider.binary_available ? 'CLI detected' : 'not found'}
            </span>
          </li>
        ))}
      </ul>
      {state.providers.length === 0 && !state.panelErrors.providers && <p className="text-xs font-bold text-slate-500">The daemon reported no providers.</p>}
      <p className="mt-2 text-[11px] font-bold text-slate-500">
        {state.connectionMode === 'demo' ? 'Demo sample. ' : ''}“CLI detected” does not mean signed in. Sign in with each provider’s own CLI on the daemon host; in-app sign-in isn’t wired up yet.
      </p>
    </div>
  );
}

function TrustCard() {
  const { state } = useWorkspace();
  const capabilities = state.sandboxCapabilities;
  return (
    <div className="soft-card rounded-3xl p-4">
      <h2 className="flex items-center gap-2 text-sm font-black text-slate-800"><ShieldCheck className="size-5 text-emerald-500" /> Sandbox & access</h2>
      <PanelError panel="sandbox" className="mt-2" />
      <div className="mt-3 flex flex-wrap gap-2 text-[10px] font-black">
        {capabilities?.tiers.map((tier) => (
          <span key={tier.tier} data-tier={normalizeSandboxTier(tier.tier)} className={tier.available ? 'rounded-full bg-emerald-50 px-2 py-1 text-emerald-700' : 'rounded-full bg-slate-100 px-2 py-1 text-slate-500'}>
            {tier.label}
            {tier.available ? '' : ' — unavailable'}
          </span>
        ))}
        {!capabilities && !state.panelErrors.sandbox && <span className="rounded-full bg-sky-50 px-2 py-1 text-sky-700">not reported</span>}
      </div>
      <div className="mt-3 text-[11px] font-black text-slate-500 uppercase">Access policy per droplet</div>
      <ul className="mt-1 space-y-1">
        {state.agents.map((agent) => (
          <li key={agent.id} className="flex items-center justify-between gap-2 rounded-2xl bg-white/60 px-3 py-1.5 text-xs font-bold">
            <span className="truncate text-slate-700">{agent.name}</span>
            <span className={cx('shrink-0', agent.access_policy === 'FULL_AUTO_MERGE' ? 'font-black text-amber-700' : 'text-sky-700')}>{accessPolicyLabel(agent.access_policy)}</span>
          </li>
        ))}
        {state.agents.length === 0 && <li className="text-xs font-bold text-slate-500">No droplets yet.</li>}
      </ul>
      <p className="mt-2 text-[11px] font-bold text-slate-500">Tiers are a probe of what this host offers, not proof of what each turn used.</p>
    </div>
  );
}

function AppearanceCard() {
  const { state, setTheme, setBackdrop } = useWorkspace();
  const reducedMotion = useReducedMotion();
  return (
    <div className="soft-card rounded-3xl p-4">
      <h2 className="flex items-center gap-2 text-sm font-black text-slate-800"><Palette className="size-5 text-violet-500" /> Appearance</h2>
      <div className="mt-3 grid gap-3">
        <label className="text-xs font-black text-slate-600">Theme
          <select value={state.theme} onChange={(event) => setTheme(event.target.value as typeof state.theme)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/70 px-3 py-2">
            {THEME_OPTIONS.map((theme) => <option key={theme.key} value={theme.key}>{theme.label}</option>)}
          </select>
        </label>
        <label className="text-xs font-black text-slate-600">Water backdrop
          <select value={state.backdrop} onChange={(event) => setBackdrop(event.target.value as typeof state.backdrop)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/70 px-3 py-2">
            {BACKDROP_OPTIONS.map((backdrop) => <option key={backdrop.key} value={backdrop.key}>{backdrop.label}</option>)}
          </select>
        </label>
      </div>
      <p className="mt-2 text-[11px] font-bold text-slate-500">
        {reducedMotion
          ? 'Reduced motion is on in your system settings, so droplets and backdrops hold still.'
          : 'Remembered on this device. Turn on reduced motion in your system settings to calm all animation.'}
      </p>
    </div>
  );
}

export function SettingsView() {
  const { state } = useWorkspace();
  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-4xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <h1 className="flex items-center gap-2 text-2xl font-black text-slate-900"><Server className="size-6 text-sky-500" /> Settings & Setup</h1>
          <p className="mt-1 text-sm font-semibold text-slate-500">How you’re connected, which providers are installed, and what your droplets are allowed to do.</p>
        </header>
        <div className="grid items-start gap-3 md:grid-cols-2">
          <ConnectionCard />
          <ProvidersCard />
          <TrustCard />
          <AppearanceCard />
        </div>
        <KnowledgeContextCard />
        {state.connectionMode === 'demo' && (
          <div className="soft-card flex items-start gap-3 rounded-3xl p-4">
            <CloudOff className="mt-1 size-5 shrink-0 text-sky-500" />
            <div className="text-sm font-semibold text-slate-600"><b>Offline demo mode is active.</b> Start <code className="md-inline-code">opensui serve</code> and refresh to use your real agents, threads, and approvals.</div>
          </div>
        )}
      </div>
    </div>
  );
}
