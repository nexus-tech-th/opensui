import type { ReactNode } from 'react';
import { CloudOff, KeyRound, Link2, Palette, ShieldCheck } from 'lucide-react';
import { BACKDROP_OPTIONS, THEME_OPTIONS } from '../../components/layout/LeftRail';
import { PanelError } from '../../components/ui/PanelError';
import { Page, PageHeader } from '../../components/ui/primitives';
import { useReducedMotion } from '../../hooks/useReducedMotion';
import { currentRuntimeConfig, type ApiConfigSource } from '../../lib/runtime-config';
import { cx } from '../../lib/utils';
import { accessPolicyLabel, normalizeSandboxTier } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import { AcpSettingsCard } from './AcpSettingsCard';
import { KnowledgeContextCard } from './KnowledgeContextCard';
import { LineChannelsCard } from './LineChannelsCard';
import { LivingWikiCard } from './LivingWikiCard';
import { MemoryManagerCard } from './MemoryManagerCard';
import { MissionFitCard } from './MissionFitCard';

const SOURCE_LABELS: Record<ApiConfigSource, string> = {
  'same-origin': 'Same origin (served by the daemon or the dev proxy)',
  tauri: 'OpenSUI desktop app bridge',
  'window-config': 'Host-provided page config',
  'local-storage': 'Saved daemon address in this browser',
};

function Fact({ term, detail }: { term: string; detail: string }) {
  return (
    <div className="flex gap-3 py-2 text-[13px]">
      <dt className="w-16 shrink-0 text-ink-3">{term}</dt>
      <dd className="min-w-0 break-words text-ink">{detail}</dd>
    </div>
  );
}

function CardTitle({ icon: Icon, children }: { icon: typeof Link2; children: ReactNode }) {
  return (
    <h2 className="section-title flex items-center gap-2">
      <Icon className="size-4 text-ink-3" /> {children}
    </h2>
  );
}

function ConnectionCard() {
  const { state, signOut } = useWorkspace();
  const config = currentRuntimeConfig();
  const auth = config.tokenWithheld
    ? 'Token withheld: the connection is not encrypted'
    : config.token
      ? 'Bearer token configured (hidden)'
      : 'No bearer token; uses a session cookie if the daemon set one';
  return (
    <div className="card p-4">
      <CardTitle icon={Link2}>Daemon connection</CardTitle>
      <dl className="mt-2 divide-y divide-line">
        <Fact term="Status" detail={state.connectionNote ?? 'Unknown'} />
        <Fact term="Source" detail={SOURCE_LABELS[config.source]} />
        <Fact term="Address" detail={config.baseUrl || window.location.origin} />
        <Fact term="Auth" detail={auth} />
      </dl>
      <button type="button" className="outline-button mt-3" onClick={() => void signOut()}>
        Lock / Sign Out
      </button>
    </div>
  );
}

function ProvidersCard() {
  const { state } = useWorkspace();
  return (
    <div className="card p-4">
      <CardTitle icon={KeyRound}>Providers</CardTitle>
      <PanelError panel="providers" className="mt-2" />
      <ul className="mt-2 divide-y divide-line">
        {state.providers.map((provider) => (
          <li key={provider.provider_id} className="flex flex-wrap items-center gap-2 py-2">
            <span className="min-w-0 flex-1">
              <span className="block text-[13px] font-medium text-ink">{provider.display_name}</span>
              <span className="block text-[11.5px] text-ink-3">
                {provider.models.length} model{provider.models.length === 1 ? '' : 's'}
                {provider.supports_resume ? ' · resume' : ''}
                {provider.supports_mcp ? ' · MCP' : ''}
              </span>
            </span>
            <span className="chip" data-tone={provider.binary_available ? 'good' : undefined}>
              {provider.binary_available ? 'CLI detected' : 'not found'}
            </span>
          </li>
        ))}
      </ul>
      {state.providers.length === 0 && !state.panelErrors.providers && <p className="hint">The daemon reported no providers.</p>}
      <p className="hint mt-2">
        {state.connectionMode === 'demo' ? 'Demo sample. ' : ''}“CLI detected” does not mean signed in. Sign in with each provider’s own CLI on the daemon host; in-app sign-in isn’t wired up yet.
      </p>
    </div>
  );
}

function TrustCard() {
  const { state } = useWorkspace();
  const capabilities = state.sandboxCapabilities;
  return (
    <div className="card p-4">
      <CardTitle icon={ShieldCheck}>Sandbox & access</CardTitle>
      <PanelError panel="sandbox" className="mt-2" />
      <div className="mt-3 flex flex-wrap gap-1.5">
        {capabilities?.tiers.map((tier) => (
          <span key={tier.tier} data-tier={normalizeSandboxTier(tier.tier)} className="chip" data-tone={tier.available ? 'good' : undefined}>
            {tier.label}
            {tier.available ? '' : ' — unavailable'}
          </span>
        ))}
        {!capabilities && !state.panelErrors.sandbox && <span className="chip" data-tone="accent">not reported</span>}
      </div>
      <div className="eyebrow mt-4">Access policy per droplet</div>
      <ul className="mt-1 divide-y divide-line">
        {state.agents.map((agent) => (
          <li key={agent.id} className="flex items-center justify-between gap-2 py-1.5 text-[13px]">
            <span className="truncate text-ink">{agent.name}</span>
            <span className={cx('shrink-0 text-xs', agent.access_policy === 'FULL_AUTO_MERGE' ? 'font-semibold text-warn' : 'text-ink-2')}>{accessPolicyLabel(agent.access_policy)}</span>
          </li>
        ))}
        {state.agents.length === 0 && <li className="hint py-1.5">No droplets yet.</li>}
      </ul>
      <p className="hint mt-2">Tiers are a probe of what this host offers, not proof of what each turn used.</p>
    </div>
  );
}

function AppearanceCard() {
  const { state, setTheme, setBackdrop } = useWorkspace();
  const reducedMotion = useReducedMotion();
  return (
    <div className="card p-4">
      <CardTitle icon={Palette}>Appearance</CardTitle>
      <div className="mt-3 grid gap-3">
        <label className="field-label">Theme
          <select value={state.theme} onChange={(event) => setTheme(event.target.value as typeof state.theme)} className="field">
            {THEME_OPTIONS.map((theme) => <option key={theme.key} value={theme.key}>{theme.label}</option>)}
          </select>
        </label>
        <label className="field-label">Water backdrop
          <select value={state.backdrop} onChange={(event) => setBackdrop(event.target.value as typeof state.backdrop)} className="field">
            {BACKDROP_OPTIONS.map((backdrop) => <option key={backdrop.key} value={backdrop.key}>{backdrop.label}</option>)}
          </select>
        </label>
      </div>
      <p className="hint mt-2.5">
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
    <Page width="max-w-[960px]">
      <PageHeader title="Settings" subtitle="How you’re connected, which providers are installed, and what your droplets are allowed to do." />
      <div className="grid items-start gap-3 md:grid-cols-2">
        <MissionFitCard />
        <ConnectionCard />
        <ProvidersCard />
        <TrustCard />
        <AppearanceCard />
        <AcpSettingsCard />
      </div>
      <LineChannelsCard />
      <LivingWikiCard />
      <MemoryManagerCard />
      <KnowledgeContextCard />
      {state.connectionMode === 'demo' && (
        <div className="card flex items-start gap-3 p-4">
          <CloudOff className="mt-0.5 size-4 shrink-0 text-ink-3" />
          <div className="text-[13px] text-ink-2"><b className="font-semibold text-ink">Offline demo mode is active.</b> Start <code className="md-inline-code">opensui serve</code> and refresh to use your real agents, threads, and approvals.</div>
        </div>
      )}
    </Page>
  );
}
