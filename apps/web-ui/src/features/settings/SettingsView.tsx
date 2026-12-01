import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react';
import { CloudOff, Link2, Palette, ShieldCheck } from 'lucide-react';
import { BACKDROP_OPTIONS, THEME_OPTIONS } from '../../components/layout/LeftRail';
import { PanelError } from '../../components/ui/PanelError';
import { Page, PageHeader } from '../../components/ui/primitives';
import { useReducedMotion } from '../../hooks/useReducedMotion';
import { currentRuntimeConfig, type ApiConfigSource } from '../../lib/runtime-config';
import { hashForRoute, parseHashRoute, type SettingsCategory } from '../../lib/router';
import { cx } from '../../lib/utils';
import { accessPolicyLabel, normalizeSandboxTier } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import { KnowledgeContextCard } from './KnowledgeContextCard';
import { ProvidersHubCard } from './ProvidersHubCard';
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
      <dd className="min-w-0 flex-1 break-words text-ink">{detail}</dd>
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
    <div className="card min-w-0 p-4">
      <CardTitle icon={Link2}>Daemon connection</CardTitle>
      <dl className="mt-2 divide-y divide-line">
        <Fact term="Status" detail={state.connectionNote ?? 'Unknown'} />
        <Fact term="Source" detail={SOURCE_LABELS[config.source]} />
        <Fact term="Address" detail={config.baseUrl || window.location.origin} />
        <Fact term="Auth" detail={auth} />
      </dl>
      <button type="button" className="outline-button mt-3 min-h-11 px-4" onClick={() => void signOut()}>
        Lock / sign out
      </button>
    </div>
  );
}

function TrustCard() {
  const { state } = useWorkspace();
  const capabilities = state.sandboxCapabilities;
  return (
    <div className="card min-w-0 p-4">
      <CardTitle icon={ShieldCheck}>Sandbox & access</CardTitle>
      <PanelError panel="sandbox" className="mt-2" />
      <div className="mt-3 flex flex-wrap gap-1.5">
        {capabilities?.tiers.map((tier) => (
          <span key={tier.tier} data-tier={normalizeSandboxTier(tier.tier)} className="chip max-w-full whitespace-normal text-left" data-tone={tier.available ? 'good' : undefined}>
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
            <span className="min-w-0 flex-1 truncate text-ink" title={agent.name}>{agent.name}</span>
            <span className={cx('shrink-0 text-right text-xs', agent.access_policy === 'FULL_AUTO_MERGE' ? 'font-semibold text-warn' : 'text-ink-2')}>{accessPolicyLabel(agent.access_policy)}</span>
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
    <div className="card min-w-0 p-4">
      <CardTitle icon={Palette}>Appearance</CardTitle>
      <div className="mt-3 grid gap-3">
        <label className="field-label">Theme
          <select value={state.theme} onChange={(event) => setTheme(event.target.value as typeof state.theme)} className="field pointer-coarse:h-11">
            {THEME_OPTIONS.map((theme) => <option key={theme.key} value={theme.key}>{theme.label}</option>)}
          </select>
        </label>
        <label className="field-label">Water backdrop
          <select value={state.backdrop} onChange={(event) => setBackdrop(event.target.value as typeof state.backdrop)} className="field pointer-coarse:h-11">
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

const SETTINGS_CATEGORIES: Array<{ key: SettingsCategory; label: string }> = [
  { key: 'providers', label: 'Providers & accounts' },
  { key: 'general', label: 'General & appearance' },
  { key: 'channels', label: 'Channels & integrations' },
  { key: 'workspace', label: 'Workspace & memory' },
  { key: 'security', label: 'Security & sandbox' },
];

function settingsRouteFromHash(): { category: SettingsCategory; anchor?: string } {
  const parsed = parseHashRoute();
  if (parsed.view !== 'settings') return { category: 'providers' };
  return {
    category: parsed.settingsCategory ?? 'providers',
    anchor: parsed.settingsAnchor,
  };
}

function SettingsCategoryPanel({ category }: { category: SettingsCategory }) {
  if (category === 'general') {
    return (
      <div className="grid grid-cols-[minmax(0,1fr)] items-start gap-3 lg:grid-cols-2">
        <ConnectionCard />
        <AppearanceCard />
      </div>
    );
  }
  if (category === 'channels') return <LineChannelsCard />;
  if (category === 'workspace') {
    return (
      <div className="grid grid-cols-[minmax(0,1fr)] items-start gap-3">
        <MemoryManagerCard />
        <KnowledgeContextCard />
        <LivingWikiCard />
      </div>
    );
  }
  if (category === 'security') return <TrustCard />;
  return (
    <div className="grid grid-cols-[minmax(0,1fr)] items-start gap-3">
      <ProvidersHubCard />
      <MissionFitCard />
    </div>
  );
}

export function SettingsView() {
  const { state } = useWorkspace();
  const [category, setCategory] = useState<SettingsCategory>(() => settingsRouteFromHash().category);
  const [anchor, setAnchor] = useState<string | undefined>(() => settingsRouteFromHash().anchor);
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => {
    const syncFromHash = () => {
      const parsed = parseHashRoute();
      if (parsed.view !== 'settings') return;
      setCategory(parsed.settingsCategory ?? 'providers');
      setAnchor(parsed.settingsAnchor);
    };
    window.addEventListener('hashchange', syncFromHash);
    return () => window.removeEventListener('hashchange', syncFromHash);
  }, []);

  useEffect(() => {
    if (!anchor) return;
    const targetId = anchor === 'line-oa' ? 'line-oa-channels' : anchor;
    const frame = window.requestAnimationFrame(() => {
      const target = document.getElementById(targetId);
      if (target && typeof target.scrollIntoView === 'function') target.scrollIntoView({ block: 'start' });
    });
    return () => window.cancelAnimationFrame(frame);
  }, [anchor, category]);

  const selectCategory = (next: SettingsCategory, focus = false) => {
    setCategory(next);
    setAnchor(undefined);
    const nextHash = hashForRoute({ view: 'settings', settingsCategory: next });
    if (window.location.hash !== nextHash) {
      window.history.replaceState(null, '', `${window.location.pathname}${window.location.search}${nextHash}`);
    }
    if (focus) {
      const index = SETTINGS_CATEGORIES.findIndex((item) => item.key === next);
      tabRefs.current[index]?.focus();
    }
  };

  const onTabListKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const keys = ['ArrowLeft', 'ArrowRight', 'Home', 'End'];
    if (!keys.includes(event.key)) return;
    event.preventDefault();
    const currentIndex = SETTINGS_CATEGORIES.findIndex((item) => item.key === category);
    const nextIndex = event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? SETTINGS_CATEGORIES.length - 1
        : (currentIndex + (event.key === 'ArrowRight' ? 1 : -1) + SETTINGS_CATEGORIES.length) % SETTINGS_CATEGORIES.length;
    selectCategory(SETTINGS_CATEGORIES[nextIndex].key, true);
  };

  return (
    <Page width="max-w-[960px]">
      <PageHeader title="Settings" subtitle="How you’re connected, which providers are installed, and what your droplets are allowed to do." />
      {state.connectionMode === 'demo' && (
        <div className="card flex min-w-0 items-start gap-3 p-4">
          <CloudOff className="mt-0.5 size-4 shrink-0 text-ink-3" />
          <div className="min-w-0 text-[13px] text-ink-2"><b className="font-semibold text-ink">Offline demo mode is active.</b> Start <code className="md-inline-code">opensui serve</code> and refresh to use your real agents, threads, and approvals.</div>
        </div>
      )}

      <div className="min-w-0 rounded-2xl bg-sunken p-1" role="tablist" aria-label="Settings categories" onKeyDown={onTabListKeyDown}>
        <div className="grid grid-cols-2 gap-1 sm:flex sm:flex-wrap">
          {SETTINGS_CATEGORIES.map((item, index) => {
            const selected = category === item.key;
            return (
              <button
                key={item.key}
                ref={(node) => { tabRefs.current[index] = node; }}
                type="button"
                role="tab"
                id={`settings-tab-${item.key}`}
                aria-selected={selected}
                aria-controls={`settings-panel-${item.key}`}
                tabIndex={selected ? 0 : -1}
                onClick={() => selectCategory(item.key)}
                className={cx(
                  'min-h-11 min-w-0 rounded-xl px-2.5 text-center text-[13px] leading-tight font-semibold whitespace-normal transition-colors md:min-h-10',
                  index === SETTINGS_CATEGORIES.length - 1 && 'max-sm:col-span-2',
                  selected ? 'bg-surface text-ink shadow-sm' : 'text-ink-2 hover:bg-hover hover:text-ink',
                )}
              >
                {item.label}
              </button>
            );
          })}
        </div>
      </div>

      <div
        role="tabpanel"
        id={`settings-panel-${category}`}
        aria-labelledby={`settings-tab-${category}`}
        className="min-w-0"
      >
        <SettingsCategoryPanel category={category} />
      </div>
    </Page>
  );
}
