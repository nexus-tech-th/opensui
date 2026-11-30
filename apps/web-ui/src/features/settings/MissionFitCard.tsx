import { AlertTriangle, CheckCircle2, KeyRound, ShieldCheck, Sparkles } from 'lucide-react';
import { cx, isActiveStatus } from '../../lib/utils';
import { activeSandboxTierLabel, normalizeSandboxTier, sandboxTierShortName } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';

export function MissionFitCard() {
  const { state, openStudio } = useWorkspace();
  const providerInventory = state.providers.filter((provider) => provider.provider_id !== 'mock');
  const detectedProviders = providerInventory.filter((provider) => provider.binary_available);
  const droplets = state.agents.filter((agent) => !agent.hidden_at);
  const activeDroplets = droplets.filter((agent) => isActiveStatus(agent.status));
  const capabilities = state.sandboxCapabilities;
  const availableTiers = capabilities?.tiers.filter((tier) => tier.available) ?? [];

  const ready = detectedProviders.length > 0 && droplets.length > 0;
  const guidance = detectedProviders.length === 0
    ? '1 step: install a provider CLI on the daemon host, sign in with that provider’s own CLI, then refresh this page.'
    : droplets.length === 0
      ? '1 step: summon your first droplet with an absolute workspace path and the default ask-first access policy.'
      : 'Ready: pick a droplet and give it one small mission with a verification command.';
  const tone = ready ? 'good' : 'warn';

  return (
    <section className="card min-w-0 p-4 md:col-span-2">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 className="section-title flex items-center gap-2"><Sparkles className="size-4 text-accent" /> First-run mission fit</h2>
          <div className="hint mt-0.5">A truthful readiness check before your first persistent mission.</div>
        </div>
        <span className="chip" data-tone={tone}>{ready ? 'mission fit: ready' : 'setup needed'}</span>
      </div>

      <div className="mt-3 grid gap-2.5 lg:grid-cols-3">
        <div className="inset min-w-0 px-3 py-2.5">
          <div className="eyebrow flex items-center gap-1 text-ink-2"><KeyRound className="size-3" /> provider CLIs</div>
          <div className="mt-1 text-lg font-semibold tabular-nums text-ink">{detectedProviders.length}{' '}<span className="text-xs font-medium break-words text-ink-2">/ {providerInventory.length} detected</span></div>
        </div>
        <div className="inset min-w-0 px-3 py-2.5">
          <div className="eyebrow text-ink-2">active droplets</div>
          <div className="mt-1 text-lg font-semibold tabular-nums text-ink">{droplets.length}{' '}<span className="text-xs font-medium break-words text-ink-2">configured · {activeDroplets.length} working now</span></div>
        </div>
        <div className="inset min-w-0 px-3 py-2.5">
          <div className="eyebrow flex items-center gap-1 text-ink-2"><ShieldCheck className="size-3" /> sandbox tiers</div>
          <div className="mt-1 text-lg font-semibold tabular-nums text-ink">{availableTiers.length}{' '}<span className="text-xs font-medium break-words text-ink-2">/ {capabilities?.tiers.length ?? 0} ready</span></div>
        </div>
      </div>

      <div className="mt-3 grid gap-3 lg:grid-cols-[minmax(0,1fr)_minmax(220px,0.75fr)]">
        <div>
          <div className="eyebrow">Detected provider CLIs</div>
          <div className="mt-1.5 flex flex-wrap gap-1.5">
            {providerInventory.map((provider) => (
              <span key={provider.provider_id} className="chip whitespace-normal" data-tone={provider.binary_available ? 'good' : undefined}>
                {provider.display_name} · {provider.binary_available ? 'CLI detected' : 'not found'}
              </span>
            ))}
            {state.providers.length === 0 && <span className="chip" data-tone="warn">no provider inventory reported</span>}
          </div>
          <p className="hint mt-2">CLI detected does not prove sign-in. Authenticate with each provider’s own CLI on the daemon host.</p>
        </div>
        <div>
          <div className="eyebrow">Sandbox readiness</div>
          <div className="mt-1.5 flex flex-wrap gap-1.5">
            {capabilities?.tiers.map((tier) => (
              <span key={tier.tier} data-tier={normalizeSandboxTier(tier.tier)} className="chip whitespace-normal" data-tone={tier.available ? 'good' : undefined}>
                {sandboxTierShortName(tier.tier)}{tier.available ? '' : ' unavailable'}
              </span>
            )) ?? <span className="chip" data-tone="warn">not reported</span>}
          </div>
          <p className="hint mt-2">{capabilities ? `Host probe prefers ${activeSandboxTierLabel(capabilities)}; actual per-turn enforcement is still shown honestly on each droplet.` : 'The daemon has not reported what this host can enforce yet.'}</p>
        </div>
      </div>

      <div className={cx('mt-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border px-3 py-2.5', ready ? 'border-line bg-good-soft' : 'border-line bg-warn-soft')}>
        <div className="flex min-w-0 flex-1 items-start gap-2 text-[13px] text-ink-2">
          {ready ? <CheckCircle2 className="mt-0.5 size-4 shrink-0 text-good" /> : <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warn" />}
          <span className="min-w-0 break-words">{guidance}</span>
        </div>
        {detectedProviders.length > 0 && droplets.length === 0 && (
          <button type="button" onClick={() => openStudio(null)} className="cute-button max-md:min-h-10">Summon first droplet</button>
        )}
      </div>
    </section>
  );
}
