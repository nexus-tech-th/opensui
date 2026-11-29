import { useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import QRCode from 'qrcode';
import {
  CheckCircle2,
  Copy,
  Fingerprint,
  Hourglass,
  Laptop,
  Link2,
  Monitor,
  QrCode,
  ShieldAlert,
  ShieldCheck,
  Smartphone,
  Tablet,
  Timer,
} from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { PanelError } from '../../components/ui/PanelError';
import { Page, PageHeader, Stat } from '../../components/ui/primitives';
import { cx, hexToRgba, timeAgo } from '../../lib/utils';
import {
  activeSandboxTierLabel,
  groupPairingCode,
  normalizePairingCode,
  normalizeSandboxTier,
  PAIRING_CODE_LENGTH,
  sandboxTierColor,
} from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { ConnectDeviceDto, ConnectPairingSessionDto } from '../../types/protocol';
import { NotificationsAndFeedsPanel } from './NotificationsAndFeedsPanel';
import { RemoteSshServersCard } from './RemoteSshServersCard';

export const DEFAULT_DEVICE_NAME = 'My Companion Phone';
const PLATFORMS = ['ios', 'android', 'ipados', 'macos', 'linux', 'windows'];

type ConnectTab = 'companion' | 'ssh';

const CONNECT_TABS: Array<{ key: ConnectTab; label: string }> = [
  { key: 'companion', label: 'Companion Devices' },
  { key: 'ssh', label: 'Remote SSH Servers' },
];

/**
 * The pairing URI carries the one-time pre-shared key. It is turned into QR modules and nothing
 * else: no text node, title, aria-label, or data attribute ever contains it.
 */
function PairingQrMatrix({ uri }: { uri: string }) {
  const matrix = useMemo(() => {
    const qr = QRCode.create(uri, { errorCorrectionLevel: 'M' });
    let path = '';
    for (let y = 0; y < qr.modules.size; y += 1) {
      for (let x = 0; x < qr.modules.size; x += 1) {
        if (qr.modules.get(y, x)) path += `M${x} ${y}h1v1h-1z`;
      }
    }
    return { path, size: qr.modules.size };
  }, [uri]);

  const outerSize = matrix.size + 4;
  return (
    // The code stays dark-on-white in both themes so cameras can read it.
    <svg viewBox={`-2 -2 ${outerSize} ${outerSize}`} role="img" aria-label="Scannable OpenSUI device pairing QR code" className="aspect-square w-full rounded-xl border border-line bg-white p-1">
      <rect x="-2" y="-2" width={outerSize} height={outerSize} rx="2" fill="#ffffff" />
      <path d={matrix.path} fill="#0f172a" shapeRendering="crispEdges" />
    </svg>
  );
}

function formatExpiry(seconds: number): string {
  return `${Math.floor(seconds / 60)}:${`${seconds % 60}`.padStart(2, '0')}`;
}

function PlatformIcon({ platform }: { platform: string }) {
  const normalized = platform.toLowerCase();
  if (normalized.includes('ipad') || normalized.includes('tablet')) return <Tablet className="size-5" />;
  if (normalized.includes('ios') || normalized.includes('android') || normalized.includes('phone')) return <Smartphone className="size-5" />;
  if (normalized.includes('mac') || normalized.includes('linux') || normalized.includes('windows')) return <Laptop className="size-5" />;
  return <Monitor className="size-5" />;
}

function DeviceCard({ device }: { device: ConnectDeviceDto }) {
  const { state, revokeDevice } = useWorkspace();
  const [confirming, setConfirming] = useState(false);
  return (
    <article className={cx('flex flex-wrap items-center gap-3 px-3.5 py-3', device.revoked && 'opacity-60')}>
      <div className={cx('grid size-9 shrink-0 place-items-center rounded-lg', device.revoked ? 'bg-sunken text-ink-3' : 'bg-accent-soft text-accent')}>
        <PlatformIcon platform={device.platform} />
      </div>
      <div className="min-w-0 flex-1 basis-44">
        <div className="flex flex-wrap items-center gap-1.5">
          <h3 className="truncate text-[13.5px] font-semibold text-ink">{device.name}</h3>
          <span className="chip" data-tone={device.revoked ? undefined : 'good'}>{device.revoked ? 'revoked' : 'paired'}</span>
        </div>
        <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-[11.5px] text-ink-3">
          <span>{device.platform}</span>
          <span className="chip">{device.access_level.replaceAll('-', ' ')}</span>
          <span>{device.last_seen_at ? `seen ${timeAgo(device.last_seen_at)}` : 'never seen'}</span>
        </div>
        <div className="mt-1.5 flex items-center gap-1.5 font-mono text-[11px] text-ink-2">
          <Fingerprint className="size-3.5 shrink-0 text-iris" />
          <span className="truncate">{device.fingerprint}</span>
        </div>
      </div>
      {!device.revoked &&
        (confirming ? (
          <div className="ml-auto flex gap-1.5">
            <button type="button" disabled={Boolean(state.busy[`device:${device.device_id}`])} onClick={() => void revokeDevice(device.device_id)} className="danger-solid max-md:min-h-10">
              Confirm revoke
            </button>
            <button type="button" onClick={() => setConfirming(false)} className="outline-button max-md:min-h-10">
              Keep
            </button>
          </div>
        ) : (
          <button type="button" onClick={() => setConfirming(true)} className="outline-button ml-auto max-md:min-h-10" data-tone="bad">
            Revoke
          </button>
        ))}
    </article>
  );
}

function CompletePairingForm({ pairing, deviceName }: { pairing: ConnectPairingSessionDto; deviceName: string }) {
  const { state, completePairing } = useWorkspace();
  const [code, setCode] = useState('');
  const [platform, setPlatform] = useState('ios');
  const normalized = normalizePairingCode(code);
  const ready = normalized.length === PAIRING_CODE_LENGTH;
  const mismatch = ready && normalized !== normalizePairingCode(pairing.short_code);
  const busy = Boolean(state.busy.pairing);

  return (
    <form
      className="mt-3 border-t border-line pt-3"
      onSubmit={(event) => {
        event.preventDefault();
        if (ready) void completePairing({ shortCode: normalized, deviceName, platform });
      }}
    >
      <div className="text-[13px] font-semibold text-ink">Complete the handshake</div>
      <p className="hint">After the other device joins, type the code it shows.</p>
      <div className="mt-2 grid gap-2.5 sm:grid-cols-[1fr_120px]">
        <label className="field-label">
          Code on the paired device
          <input
            value={code}
            onChange={(event) => setCode(groupPairingCode(event.target.value))}
            placeholder="XXXX-XXXX-XXXX"
            autoComplete="off"
            spellCheck={false}
            className="field font-mono tracking-wider uppercase"
          />
        </label>
        <label className="field-label">
          Platform
          <select value={platform} onChange={(event) => setPlatform(event.target.value)} className="field">
            {PLATFORMS.map((item) => (
              <option key={item} value={item}>{item}</option>
            ))}
          </select>
        </label>
      </div>
      {mismatch && <p className="mt-1.5 text-xs text-warn">That differs from the code above — check for a typo.</p>}
      <button type="submit" disabled={!ready || busy} className="cute-button mt-2.5 w-full max-md:min-h-11">
        {busy ? 'Verifying…' : 'Complete / Verify Pairing'}
      </button>
    </form>
  );
}

function PairingResultCard() {
  const { state, clearPairingResult, revokeDevice } = useWorkspace();
  const result = state.pairingResult;
  if (!result) return null;
  return (
    <div role="status" className="mt-3 rounded-xl border border-line bg-good-soft p-3.5">
      <div className="flex items-center gap-2 text-[13px] font-semibold text-good">
        <CheckCircle2 className="size-4" /> Handshake complete with {result.device.name}
      </div>
      <div className="eyebrow mt-3">Safety code (SAS)</div>
      <div className="mt-1 rounded-lg border border-line bg-surface px-3 py-2 font-mono text-lg font-semibold tracking-wider break-all text-ink">{result.sas_fingerprint}</div>
      <p className="mt-2 text-xs text-ink-2">
        Compare this with the paired device now. If the two differ, someone may be in the middle — revoke it.
      </p>
      <div className="mt-3 flex flex-wrap gap-2">
        <button type="button" onClick={clearPairingResult} className="cute-button max-md:min-h-10">
          They match — done
        </button>
        <button type="button" onClick={() => void revokeDevice(result.device.device_id)} className="outline-button max-md:min-h-10" data-tone="bad">
          They differ — revoke
        </button>
      </div>
    </div>
  );
}

export function ConnectView() {
  const { state, pairDevice, clearPairing, retryPanel } = useWorkspace();
  const [deviceName, setDeviceName] = useState(DEFAULT_DEVICE_NAME);
  const [relayUrl, setRelayUrl] = useState('');
  const [pairingBusy, setPairingBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const [expired, setExpired] = useState(false);
  const [now, setNow] = useState(Date.now());
  const [connectTab, setConnectTab] = useState<ConnectTab>('companion');
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const pairing = state.activePairing;
  const sandbox = state.sandboxCapabilities;
  const secondsLeft = pairing ? Math.max(0, Math.floor((new Date(pairing.expires_at).getTime() - now) / 1000)) : 0;

  useEffect(() => {
    if (!pairing) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [pairing]);

  // An expired offer is dropped straight away, taking its pre-shared key out of memory.
  useEffect(() => {
    if (pairing && new Date(pairing.expires_at).getTime() <= now) {
      setExpired(true);
      clearPairing();
    }
  }, [pairing, now, clearPairing]);

  const startPairing = async () => {
    setPairingBusy(true);
    setExpired(false);
    try {
      await pairDevice({ device_name: deviceName.trim() || undefined, relay_url: relayUrl.trim() || undefined });
    } finally {
      setPairingBusy(false);
    }
  };

  const copyCode = async () => {
    if (!pairing) return;
    try {
      await navigator.clipboard.writeText(pairing.short_code);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1200);
    } catch {
      setCopied(false);
    }
  };

  const activeDevices = state.connectDevices.filter((device) => !device.revoked);

  const selectConnectTab = (next: ConnectTab, focus = false) => {
    setConnectTab(next);
    if (focus) {
      const index = CONNECT_TABS.findIndex((item) => item.key === next);
      tabRefs.current[index]?.focus();
    }
  };

  const onConnectTabListKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const keys = ['ArrowLeft', 'ArrowRight', 'Home', 'End'];
    if (!keys.includes(event.key)) return;
    event.preventDefault();
    const currentIndex = CONNECT_TABS.findIndex((item) => item.key === connectTab);
    const nextIndex = event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? CONNECT_TABS.length - 1
        : (currentIndex + (event.key === 'ArrowRight' ? 1 : -1) + CONNECT_TABS.length) % CONNECT_TABS.length;
    selectConnectTab(CONNECT_TABS[nextIndex].key, true);
  };

  return (
    <Page>
      <PageHeader
        title="Connect & Security"
        subtitle="Pair a phone with a short-lived QR code, then compare the safety code once the handshake completes."
        actions={<Stat value={state.panelErrors.devices ? '?' : activeDevices.length} label="paired devices" tone="good" />}
      />

      <div className="overflow-x-auto rounded-2xl bg-sunken p-1" role="tablist" aria-label="Connect sections" onKeyDown={onConnectTabListKeyDown}>
        <div className="flex min-w-max gap-1">
          {CONNECT_TABS.map((item, index) => {
            const selected = connectTab === item.key;
            return (
              <button
                key={item.key}
                ref={(node) => { tabRefs.current[index] = node; }}
                type="button"
                role="tab"
                id={`connect-tab-${item.key}`}
                aria-selected={selected}
                aria-controls={`connect-panel-${item.key}`}
                tabIndex={selected ? 0 : -1}
                onClick={() => selectConnectTab(item.key)}
                className={cx(
                  'min-h-11 rounded-xl px-3.5 text-[13px] font-semibold whitespace-nowrap transition-colors md:min-h-10',
                  selected ? 'bg-surface text-ink shadow-sm' : 'text-ink-3 hover:bg-hover hover:text-ink',
                )}
              >
                {item.label}
              </button>
            );
          })}
        </div>
      </div>

      {connectTab === 'companion' ? (
        <div role="tabpanel" id="connect-panel-companion" aria-labelledby="connect-tab-companion" className="grid min-w-0 gap-4">
      <div className="grid items-start gap-4 xl:grid-cols-[minmax(0,500px)_minmax(0,1fr)]">
        <section className="card p-4">
          <h2 className="section-title flex items-center gap-2"><QrCode className="size-4 text-accent" /> Pair a companion device</h2>
          <p className="hint mt-0.5">Creates a short-lived, single-use pairing session. Don’t screenshot or share the QR.</p>
          <div className="mt-3 grid gap-2.5 sm:grid-cols-2">
            <label className="field-label">Device name
              <input value={deviceName} onChange={(event) => setDeviceName(event.target.value)} className="field" />
            </label>
            <label className="field-label">
              <span>Relay URL <span className="font-normal text-ink-3">(optional)</span></span>
              <input value={relayUrl} onChange={(event) => setRelayUrl(event.target.value)} placeholder="wss://relay.example.com" className="field" />
            </label>
          </div>
          <button
            type="button"
            disabled={pairingBusy}
            onClick={() => void startPairing()}
            className={cx(pairing ? 'outline-button' : 'cute-button', 'mt-2.5 h-9 w-full max-md:h-11')}
          >
            {pairingBusy ? 'Summoning pairing ripples…' : pairing ? 'Start a new pairing session' : 'Pair Mobile / Companion Device'}
          </button>

          {pairing && secondsLeft > 0 ? (
            <div className="mt-3 border-t border-line pt-3">
              <div className="grid items-start gap-3.5 min-[420px]:grid-cols-[148px_minmax(0,1fr)]">
                <div className="max-w-44 max-[419px]:mx-auto max-[419px]:w-44">
                  <PairingQrMatrix uri={pairing.qr_uri} />
                </div>
                <div className="min-w-0">
                  <div className="eyebrow">12-character pairing code</div>
                  <div className="mt-1 flex items-center gap-1.5">
                    <span data-testid="pairing-code" className="inset px-2.5 py-1.5 font-mono text-[17px] font-semibold tracking-wider whitespace-nowrap text-ink">{groupPairingCode(pairing.short_code)}</span>
                    <button type="button" onClick={() => void copyCode()} className="icon-button size-9 shrink-0" aria-label="Copy pairing code">
                      {copied ? <CheckCircle2 className="size-4 text-good" /> : <Copy className="size-4" />}
                    </button>
                  </div>
                  <div className="mt-2 flex items-start gap-1.5 rounded-lg bg-warn-soft px-2.5 py-1.5 text-xs leading-snug text-warn">
                    <Hourglass className="mt-px size-3.5 shrink-0" />
                    <span>Safety code not verified yet. Compare SAS once paired device completes handshake.</span>
                  </div>
                  <div className="mt-2 flex items-center gap-1.5 text-xs text-ink-3 tabular-nums">
                    <Timer className="size-3.5" /> expires in {formatExpiry(secondsLeft)}
                  </div>
                </div>
              </div>
              <CompletePairingForm key={pairing.session_id} pairing={pairing} deviceName={deviceName} />
            </div>
          ) : (
            !state.pairingResult && (
              <div className="mt-3 flex flex-col items-center gap-2 rounded-xl border border-dashed border-line-strong px-4 py-8 text-center">
                <QrCode className="size-7 text-ink-3 opacity-60" />
                <div className="hint">
                  {expired ? 'That pairing session expired. Start a new one when you’re ready.' : 'Your pairing QR code appears here after you tap pair.'}
                </div>
              </div>
            )
          )}
          <PairingResultCard />
        </section>

        <div className="flex min-w-0 flex-col gap-4">
          <section className="card overflow-hidden">
            <div className="flex items-center justify-between gap-2 px-3.5 pt-3 pb-2.5">
              <div>
                <h2 className="section-title flex items-center gap-2"><Link2 className="size-4 text-accent" /> Paired Devices</h2>
                <div className="hint mt-0.5">Scopes, fingerprints, and revocation.</div>
              </div>
              <button type="button" onClick={() => void retryPanel('devices')} className="ghost-button h-8 px-2.5">Refresh</button>
            </div>
            <PanelError panel="devices" className="mx-3.5 mb-3" />
            <div className="divide-y divide-line border-t border-line">
              {state.connectDevices.map((device) => <DeviceCard key={device.device_id} device={device} />)}
            </div>
            {state.connectDevices.length === 0 && !state.panelErrors.devices && (
              <EmptyState title="No companions yet" mascot="cozy" className="m-3 shadow-none!">Pair your phone with the QR card and it will show up here.</EmptyState>
            )}
          </section>

          <section className="card p-3.5">
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div>
                <h2 className="section-title flex items-center gap-2"><ShieldCheck className="size-4 text-good" /> Sandbox & Trust Tier</h2>
                <div className="hint mt-0.5">A capability probe of the daemon host.</div>
              </div>
              {sandbox && (
                <span className="chip" data-tone={state.connectionMode === 'demo' ? 'warn' : 'good'}>
                  {state.connectionMode === 'demo' ? 'demo sample' : `host: ${activeSandboxTierLabel(sandbox)}`}
                </span>
              )}
            </div>
            <PanelError panel="sandbox" className="mt-3" />
            {sandbox ? (
              <>
                <div className="mt-3 grid gap-2 sm:grid-cols-3">
                  {sandbox.tiers.map((tier) => {
                    const color = sandboxTierColor(tier.tier, tier.available);
                    return (
                      <div key={tier.tier} data-tier={normalizeSandboxTier(tier.tier)} className="rounded-[10px] border bg-surface p-2.5" style={{ borderColor: hexToRgba(color, 0.55) }}>
                        <div className="flex items-center justify-between gap-2">
                          {tier.available ? <ShieldCheck className="size-4" style={{ color }} /> : <ShieldAlert className="size-4 text-ink-3" />}
                          <span className="chip" data-tone={tier.available ? 'good' : undefined}>{tier.available ? 'available' : 'unavailable'}</span>
                        </div>
                        <div className="mt-2 text-[12.5px] leading-snug font-semibold text-ink">{tier.label}</div>
                        <div className="mt-0.5 font-mono text-[10.5px] text-ink-3">{normalizeSandboxTier(tier.tier)}</div>
                      </div>
                    );
                  })}
                </div>
                <div className="mt-3 flex flex-wrap gap-x-5 gap-y-1 text-xs text-ink-2">
                  <span>bubblewrap: <b className={cx('font-semibold', sandbox.bwrap_available ? 'text-good' : 'text-bad')}>{sandbox.bwrap_available ? 'available' : 'missing'}</b></span>
                  <span>container runtime: <b className="font-semibold text-ink">{sandbox.container_runtime ?? 'not detected'}</b></span>
                </div>
              </>
            ) : (
              !state.panelErrors.sandbox && <div className="hint mt-3 rounded-[10px] border border-dashed border-line-strong p-4">Sandbox capabilities have not been reported.</div>
            )}
          </section>
        </div>
      </div>

          <NotificationsAndFeedsPanel />
        </div>
      ) : (
        <div role="tabpanel" id="connect-panel-ssh" aria-labelledby="connect-tab-ssh" className="min-w-0">
          <RemoteSshServersCard />
        </div>
      )}
    </Page>
  );
}
