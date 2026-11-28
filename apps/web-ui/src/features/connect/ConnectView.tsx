import { useEffect, useMemo, useState } from 'react';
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
  Radio,
  ShieldAlert,
  ShieldCheck,
  Smartphone,
  Tablet,
  Timer,
  XCircle,
} from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { PanelError } from '../../components/ui/PanelError';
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

export const DEFAULT_DEVICE_NAME = 'My Companion Phone';
const PLATFORMS = ['ios', 'android', 'ipados', 'macos', 'linux', 'windows'];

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
    <svg viewBox={`-2 -2 ${outerSize} ${outerSize}`} role="img" aria-label="Scannable OpenSUI device pairing QR code" className="aspect-square w-full rounded-3xl bg-white p-2 shadow-inner">
      <rect x="-2" y="-2" width={outerSize} height={outerSize} rx="3" fill="#ffffff" />
      <path d={matrix.path} fill="#16456b" shapeRendering="crispEdges" />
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
  const color = device.revoked ? '#94a3b8' : '#38bdf8';
  return (
    <article className="soft-card rounded-3xl p-4" style={{ borderColor: hexToRgba(color, 0.3), opacity: device.revoked ? 0.72 : 1 }}>
      <div className="flex flex-wrap items-start gap-3">
        <div className="grid size-11 shrink-0 place-items-center rounded-2xl text-white shadow-md" style={{ background: color }}>
          <PlatformIcon platform={device.platform} />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="truncate text-sm font-black text-slate-900">{device.name}</h3>
            <span className={cx('rounded-full px-2 py-0.5 text-[10px] font-black uppercase', device.revoked ? 'bg-slate-100 text-slate-500' : 'bg-emerald-50 text-emerald-700')}>
              {device.revoked ? 'revoked' : 'paired'}
            </span>
          </div>
          <div className="mt-1 flex flex-wrap gap-2 text-[11px] font-bold text-slate-500">
            <span className="rounded-full bg-white/60 px-2 py-0.5">{device.platform}</span>
            <span className="rounded-full bg-sky-50 px-2 py-0.5 text-sky-700">{device.access_level.replaceAll('-', ' ')}</span>
            <span>{device.last_seen_at ? `seen ${timeAgo(device.last_seen_at)}` : 'never seen'}</span>
          </div>
          <div className="mt-3 flex items-center gap-2 rounded-2xl bg-white/60 px-3 py-2 font-mono text-[11px] font-black text-slate-600">
            <Fingerprint className="size-4 shrink-0 text-violet-500" />
            <span className="truncate">{device.fingerprint}</span>
          </div>
        </div>
        {!device.revoked &&
          (confirming ? (
            <div className="flex gap-1">
              <button type="button" disabled={Boolean(state.busy[`device:${device.device_id}`])} onClick={() => void revokeDevice(device.device_id)} className="rounded-full bg-rose-500 px-3 py-2 text-xs font-black text-white">
                Confirm revoke
              </button>
              <button type="button" onClick={() => setConfirming(false)} className="icon-button h-8 rounded-full px-3 text-xs font-black">
                Keep
              </button>
            </div>
          ) : (
            <button type="button" onClick={() => setConfirming(true)} className="rounded-full border border-rose-200 bg-rose-50 px-3 py-2 text-xs font-black text-rose-600 transition hover:bg-rose-100">
              <XCircle className="mr-1 inline size-4" />
              Revoke
            </button>
          ))}
      </div>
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
      className="mt-3 rounded-[1.4rem] border border-white/70 bg-white/60 p-3"
      onSubmit={(event) => {
        event.preventDefault();
        if (ready) void completePairing({ shortCode: normalized, deviceName, platform });
      }}
    >
      <div className="text-sm font-black text-slate-800">Complete the handshake</div>
      <p className="text-xs font-semibold text-slate-500">After the other device joins, type the code it shows.</p>
      <div className="mt-2 grid gap-2 sm:grid-cols-[1fr_auto]">
        <label className="text-xs font-black text-slate-600">
          Code on the paired device
          <input
            value={code}
            onChange={(event) => setCode(groupPairingCode(event.target.value))}
            placeholder="XXXX-XXXX-XXXX"
            autoComplete="off"
            spellCheck={false}
            className="mt-1 w-full rounded-2xl border border-sky-100 bg-white px-3 py-2 font-mono text-sm tracking-wider uppercase"
          />
        </label>
        <label className="text-xs font-black text-slate-600">
          Platform
          <select value={platform} onChange={(event) => setPlatform(event.target.value)} className="mt-1 w-full rounded-2xl border border-sky-100 bg-white px-3 py-2 text-sm">
            {PLATFORMS.map((item) => (
              <option key={item} value={item}>{item}</option>
            ))}
          </select>
        </label>
      </div>
      {mismatch && <p className="mt-1 text-[11px] font-black text-amber-700">That differs from the code above — check for a typo.</p>}
      <button type="submit" disabled={!ready || busy} className="cute-button mt-3 rounded-full px-4 py-2 text-xs font-black">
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
    <div role="status" className="mt-4 rounded-[1.6rem] border border-emerald-200 bg-emerald-50/80 p-4">
      <div className="flex items-center gap-2 text-sm font-black text-emerald-800">
        <CheckCircle2 className="size-5" /> Handshake complete with {result.device.name}
      </div>
      <div className="mt-3 text-[10px] font-black tracking-wide text-emerald-700 uppercase">Safety code (SAS)</div>
      <div className="mt-1 rounded-2xl bg-white px-3 py-2 font-mono text-xl font-black tracking-wider break-all text-slate-900 shadow-inner">{result.sas_fingerprint}</div>
      <p className="mt-2 text-xs font-bold text-slate-700">
        Compare this with the paired device now. If the two differ, someone may be in the middle — revoke it.
      </p>
      <div className="mt-3 flex flex-wrap gap-2">
        <button type="button" onClick={clearPairingResult} className="cute-button rounded-full px-4 py-2 text-xs font-black">
          They match — done
        </button>
        <button type="button" onClick={() => void revokeDevice(result.device.device_id)} className="rounded-full border border-rose-200 bg-white px-4 py-2 text-xs font-black text-rose-600">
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

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-6xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div>
              <h1 className="flex items-center gap-2 text-2xl font-black text-slate-900"><Radio className="size-6 text-sky-500" /> OpenSUI Connect & Security</h1>
              <p className="mt-1 max-w-2xl text-sm font-semibold text-slate-500">Pair your phone with a warm little QR ritual, then compare the safety code once the handshake completes.</p>
            </div>
            <div className="rounded-3xl bg-emerald-50 px-4 py-3 text-center">
              <div className="text-3xl font-black text-emerald-600">{state.panelErrors.devices ? '?' : activeDevices.length}</div>
              <div className="text-[10px] font-black text-emerald-500 uppercase">paired devices</div>
            </div>
          </div>
        </header>

        <div className="grid gap-4 xl:grid-cols-[420px_1fr]">
          <section className="glass-panel rounded-[1.8rem] p-4">
            <h2 className="flex items-center gap-2 text-lg font-black text-slate-900"><QrCode className="size-5 text-sky-500" /> Pair a companion device</h2>
            <p className="mt-1 text-xs font-semibold text-slate-500">Creates a short-lived, single-use pairing session. Don’t screenshot or share the QR.</p>
            <div className="mt-4 grid gap-3">
              <label className="text-xs font-black text-slate-600">Device name
                <input value={deviceName} onChange={(event) => setDeviceName(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 focus:border-sky-300" />
              </label>
              <label className="text-xs font-black text-slate-600">Relay URL <span className="font-bold text-slate-400">(optional)</span>
                <input value={relayUrl} onChange={(event) => setRelayUrl(event.target.value)} placeholder="wss://relay.example.com" className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 focus:border-sky-300" />
              </label>
              <button type="button" disabled={pairingBusy} onClick={() => void startPairing()} className="cute-button rounded-full px-4 py-2.5 text-sm font-black">
                {pairingBusy ? 'Summoning pairing ripples…' : pairing ? 'Start a new pairing session' : 'Pair Mobile / Companion Device'}
              </button>
            </div>

            {pairing && secondsLeft > 0 ? (
              <div className="mt-4 rounded-[1.6rem] border border-sky-100 bg-sky-50/60 p-4">
                <div className="grid gap-4 sm:grid-cols-[170px_1fr]">
                  <PairingQrMatrix uri={pairing.qr_uri} />
                  <div className="min-w-0">
                    <div className="text-[10px] font-black tracking-wide text-sky-700 uppercase">12-character pairing code</div>
                    <div className="mt-1 flex flex-wrap items-center gap-2">
                      <span data-testid="pairing-code" className="rounded-2xl bg-white px-3 py-2 font-mono text-lg font-black tracking-wider whitespace-nowrap text-slate-900 shadow-inner">{groupPairingCode(pairing.short_code)}</span>
                      <button type="button" onClick={() => void copyCode()} className="icon-button size-9" aria-label="Copy pairing code">
                        {copied ? <CheckCircle2 className="size-4 text-emerald-500" /> : <Copy className="size-4" />}
                      </button>
                    </div>
                    <div className="mt-3 flex items-start gap-2 rounded-2xl border border-amber-200 bg-amber-50 px-3 py-2 text-xs font-black text-amber-800">
                      <Hourglass className="mt-0.5 size-4 shrink-0" />
                      <span>Safety code not verified yet. Compare SAS once paired device completes handshake.</span>
                    </div>
                    <div className="mt-3 flex items-center gap-2 text-xs font-black text-slate-500">
                      <Timer className="size-4 text-sky-500" /> expires in {formatExpiry(secondsLeft)}
                    </div>
                  </div>
                </div>
                <CompletePairingForm key={pairing.session_id} pairing={pairing} deviceName={deviceName} />
              </div>
            ) : (
              !state.pairingResult && (
                <div className="mt-4 rounded-[1.6rem] border border-dashed border-sky-200 bg-white/45 p-5 text-center text-sm font-bold text-slate-500">
                  {expired ? 'That pairing session expired. Start a new one when you’re ready. ⏳' : 'Your QR raindrop will appear here after you tap pair. 💧'}
                </div>
              )
            )}
            <PairingResultCard />
          </section>

          <div className="space-y-4">
            <section className="glass-panel rounded-[1.8rem] p-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h2 className="flex items-center gap-2 text-lg font-black text-slate-900"><Link2 className="size-5 text-sky-500" /> Paired Devices</h2>
                  <div className="text-xs font-semibold text-slate-500">Scopes, fingerprints, and revocation.</div>
                </div>
                <button type="button" onClick={() => void retryPanel('devices')} className="icon-button h-8 rounded-full px-3 text-xs font-black">Refresh</button>
              </div>
              <PanelError panel="devices" className="mt-3" />
              <div className="mt-4 grid gap-3">
                {state.connectDevices.map((device) => <DeviceCard key={device.device_id} device={device} />)}
                {state.connectDevices.length === 0 && !state.panelErrors.devices && (
                  <EmptyState title="No companions yet" mascot="cozy">Pair your phone with the QR card and it will show up here.</EmptyState>
                )}
              </div>
            </section>

            <section className="glass-panel rounded-[1.8rem] p-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h2 className="flex items-center gap-2 text-lg font-black text-slate-900"><ShieldCheck className="size-5 text-emerald-500" /> Sandbox & Trust Tier</h2>
                  <div className="text-xs font-semibold text-slate-500">A capability probe of the daemon host.</div>
                </div>
                {sandbox && (
                  <span className="rounded-full bg-emerald-50 px-3 py-1 text-xs font-black text-emerald-700">
                    {state.connectionMode === 'demo' ? 'demo sample' : `host: ${activeSandboxTierLabel(sandbox)}`}
                  </span>
                )}
              </div>
              <PanelError panel="sandbox" className="mt-3" />
              {sandbox ? (
                <>
                  <div className="mt-4 grid gap-3 md:grid-cols-3">
                    {sandbox.tiers.map((tier) => {
                      const color = sandboxTierColor(tier.tier, tier.available);
                      return (
                        <div key={tier.tier} data-tier={normalizeSandboxTier(tier.tier)} className="rounded-3xl border-2 bg-white/55 p-4" style={{ borderColor: hexToRgba(color, 0.45) }}>
                          <div className="flex items-center justify-between gap-2">
                            {tier.available ? <ShieldCheck className="size-5" style={{ color }} /> : <ShieldAlert className="size-5 text-slate-400" />}
                            <span className={cx('rounded-full px-2 py-0.5 text-[10px] font-black uppercase', tier.available ? 'bg-emerald-50 text-emerald-700' : 'bg-slate-100 text-slate-500')}>
                              {tier.available ? 'available' : 'unavailable'}
                            </span>
                          </div>
                          <div className="mt-2 text-sm font-black text-slate-900">{tier.label}</div>
                          <div className="mt-1 font-mono text-[10px] font-bold text-slate-400">{normalizeSandboxTier(tier.tier)}</div>
                        </div>
                      );
                    })}
                  </div>
                  <div className="mt-4 grid gap-2 text-xs font-bold text-slate-600 sm:grid-cols-2">
                    <div className="rounded-2xl bg-white/60 px-3 py-2">bubblewrap: <b className={sandbox.bwrap_available ? 'text-emerald-600' : 'text-rose-500'}>{sandbox.bwrap_available ? 'available' : 'missing'}</b></div>
                    <div className="rounded-2xl bg-white/60 px-3 py-2">container runtime: <b className="text-sky-700">{sandbox.container_runtime ?? 'not detected'}</b></div>
                  </div>
                </>
              ) : (
                !state.panelErrors.sandbox && (
                  <div className="mt-4 rounded-3xl border border-dashed border-sky-200 bg-white/45 p-5 text-sm font-bold text-slate-500">Sandbox capabilities have not been reported.</div>
                )
              )}
            </section>
          </div>
        </div>
      </div>
    </div>
  );
}
