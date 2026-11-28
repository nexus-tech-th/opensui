import { useEffect, useMemo, useState } from 'react';
import QRCode from 'qrcode';
import {
  CheckCircle2,
  Copy,
  Fingerprint,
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
import { cx, hexToRgba, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { ConnectDeviceDto, SandboxTierCapabilityDto } from '../../types/protocol';

function PairingQrMatrix({ uri }: { uri: string }) {
  const modules = useMemo(() => {
    const qr = QRCode.create(uri, { errorCorrectionLevel: 'M' });
    const cells: Array<{ x: number; y: number }> = [];
    for (let y = 0; y < qr.modules.size; y += 1) {
      for (let x = 0; x < qr.modules.size; x += 1) {
        if (qr.modules.get(y, x)) cells.push({ x, y });
      }
    }
    return { cells, size: qr.modules.size };
  }, [uri]);

  const outerSize = modules.size + 4;
  return (
    <svg viewBox={`-2 -2 ${outerSize} ${outerSize}`} role="img" aria-label="Scannable OpenSUI device pairing QR code" className="aspect-square w-full rounded-3xl bg-white p-2 shadow-inner">
      <rect x="-2" y="-2" width={outerSize} height={outerSize} rx="3" fill="#ffffff" />
      {modules.cells.map((cell) => (
        <rect key={`${cell.x}:${cell.y}`} x={cell.x} y={cell.y} width="1" height="1" fill="#16456b" shapeRendering="crispEdges" />
      ))}
    </svg>
  );
}

function formatExpiry(expiresAt: string, now: number): string {
  const seconds = Math.max(0, Math.floor((new Date(expiresAt).getTime() - now) / 1000));
  const minutes = Math.floor(seconds / 60);
  return `${minutes}:${`${seconds % 60}`.padStart(2, '0')}`;
}

function groupedCode(code: string): string {
  return code.length === 8 ? `${code.slice(0, 4)}-${code.slice(4)}` : code;
}

function PlatformIcon({ platform }: { platform: string }) {
  const normalized = platform.toLowerCase();
  if (normalized.includes('ios') || normalized.includes('android') || normalized.includes('phone')) return <Smartphone className="size-5" />;
  if (normalized.includes('ipad') || normalized.includes('tablet')) return <Tablet className="size-5" />;
  if (normalized.includes('mac') || normalized.includes('linux') || normalized.includes('windows')) return <Laptop className="size-5" />;
  return <Monitor className="size-5" />;
}

function DeviceCard({ device, onRevoke }: { device: ConnectDeviceDto; onRevoke: (deviceId: string) => void }) {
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
              {device.revoked ? 'revoked' : 'trusted'}
            </span>
          </div>
          <div className="mt-1 flex flex-wrap gap-2 text-[11px] font-bold text-slate-500">
            <span className="rounded-full bg-white/60 px-2 py-0.5">{device.platform}</span>
            <span className="rounded-full bg-sky-50 px-2 py-0.5 text-sky-700">{device.access_level.replaceAll('-', ' ')}</span>
            <span>{device.last_seen_at ? `seen ${timeAgo(device.last_seen_at)}` : 'never seen'}</span>
          </div>
          <div className="mt-3 flex items-center gap-2 rounded-2xl bg-white/60 px-3 py-2 font-mono text-[11px] font-black text-slate-600">
            <Fingerprint className="size-4 text-violet-500" />
            <span className="truncate">{device.fingerprint}</span>
          </div>
        </div>
        <button
          type="button"
          disabled={device.revoked}
          onClick={() => onRevoke(device.device_id)}
          className="rounded-full border border-rose-200 bg-rose-50 px-3 py-2 text-xs font-black text-rose-600 transition hover:bg-rose-100 disabled:border-slate-200 disabled:bg-slate-50 disabled:text-slate-400"
        >
          <XCircle className="mr-1 inline size-4" />
          Revoke
        </button>
      </div>
    </article>
  );
}

function tierAccent(tier: SandboxTierCapabilityDto): string {
  if (!tier.available) return '#94a3b8';
  if (tier.tier.includes('Tier0')) return '#f59e0b';
  if (tier.tier.includes('Tier1')) return '#38bdf8';
  if (tier.tier.includes('Tier2')) return '#34d399';
  return '#a78bfa';
}

export function ConnectView() {
  const { state, pairDevice, revokeDevice } = useWorkspace();
  const [deviceName, setDeviceName] = useState('Thanakrit’s iPhone');
  const [relayUrl, setRelayUrl] = useState('');
  const [pairingBusy, setPairingBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const [now, setNow] = useState(Date.now());
  const pairing = state.activePairing;
  const sandbox = state.sandboxCapabilities;

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);

  const startPairing = async () => {
    setPairingBusy(true);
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
              <div className="flex items-center gap-2 text-2xl font-black text-slate-900"><Radio className="size-6 text-sky-500" /> OpenSUI Connect & Security</div>
              <p className="mt-1 max-w-2xl text-sm font-semibold text-slate-500">Pair your phone with a warm little QR ritual, verify the SAS fingerprint on both screens, and keep every device on the least privilege it needs.</p>
            </div>
            <div className="rounded-3xl bg-emerald-50 px-4 py-3 text-center">
              <div className="text-3xl font-black text-emerald-600">{activeDevices.length}</div>
              <div className="text-[10px] font-black text-emerald-500 uppercase">trusted devices</div>
            </div>
          </div>
        </header>

        <div className="grid gap-4 xl:grid-cols-[420px_1fr]">
          <section className="glass-panel rounded-[1.8rem] p-4">
            <div className="flex items-center gap-2 text-lg font-black text-slate-900"><QrCode className="size-5 text-sky-500" /> Pair Mobile / Companion Device</div>
            <p className="mt-1 text-xs font-semibold text-slate-500">One tap creates a short-lived accountless pairing session. The QR encodes only the pairing URI; verify the SAS fingerprint before trusting.</p>
            <div className="mt-4 grid gap-3">
              <label className="text-xs font-black text-slate-600">Device name
                <input value={deviceName} onChange={(event) => setDeviceName(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none focus:border-sky-300" />
              </label>
              <label className="text-xs font-black text-slate-600">Relay URL <span className="font-bold text-slate-400">(optional)</span>
                <input value={relayUrl} onChange={(event) => setRelayUrl(event.target.value)} placeholder="wss://relay.opensui.local" className="mt-1 w-full rounded-2xl border border-white/60 bg-white/65 px-3 py-2 outline-none focus:border-sky-300" />
              </label>
              <button type="button" disabled={pairingBusy} onClick={() => void startPairing()} className="cute-button rounded-full px-4 py-2.5 text-sm font-black">
                {pairingBusy ? 'Summoning pairing ripples…' : 'Pair Mobile / Companion Device'}
              </button>
            </div>

            {pairing ? (
              <div className="mt-4 rounded-[1.6rem] border border-sky-100 bg-sky-50/60 p-4">
                <div className="grid gap-4 sm:grid-cols-[170px_1fr]">
                  <PairingQrMatrix uri={pairing.qr_uri} />
                  <div className="min-w-0">
                    <div className="text-[10px] font-black tracking-wide text-sky-700 uppercase">8-character Crockford code</div>
                    <div className="mt-1 flex flex-wrap items-center gap-2">
                      <span className="rounded-2xl bg-white px-3 py-2 font-mono text-2xl font-black tracking-[0.16em] text-slate-900 shadow-inner">{groupedCode(pairing.short_code)}</span>
                      <button type="button" onClick={() => void copyCode()} className="icon-button size-9" aria-label="Copy pairing short code">
                        {copied ? <CheckCircle2 className="size-4 text-emerald-500" /> : <Copy className="size-4" />}
                      </button>
                    </div>
                    <div className="mt-3 inline-flex items-center gap-2 rounded-full border border-violet-200 bg-violet-50 px-3 py-1.5 text-xs font-black text-violet-700">
                      <Fingerprint className="size-4" /> SAS {pairing.sas_fingerprint} · Verify both screens match
                    </div>
                    <div className="mt-3 flex items-center gap-2 text-xs font-black text-slate-500">
                      <Timer className="size-4 text-sky-500" /> expires in {formatExpiry(pairing.expires_at, now)}
                    </div>
                    <div className="mt-2 truncate font-mono text-[10px] font-bold text-slate-400" title={pairing.qr_uri}>{pairing.qr_uri}</div>
                  </div>
                </div>
              </div>
            ) : (
              <div className="mt-4 rounded-[1.6rem] border border-dashed border-sky-200 bg-white/45 p-5 text-center text-sm font-bold text-slate-500">
                Your QR raindrop will appear here after you tap pair. 💧
              </div>
            )}
          </section>

          <div className="space-y-4">
            <section className="glass-panel rounded-[1.8rem] p-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <div className="flex items-center gap-2 text-lg font-black text-slate-900"><Link2 className="size-5 text-sky-500" /> Paired Devices</div>
                  <div className="text-xs font-semibold text-slate-500">Least-privilege scopes, visible fingerprints, instant revocation.</div>
                </div>
                <span className="rounded-full bg-sky-50 px-3 py-1 text-xs font-black text-sky-700">{state.connectDevices.length} total</span>
              </div>
              <div className="mt-4 grid gap-3">
                {state.connectDevices.map((device) => <DeviceCard key={device.device_id} device={device} onRevoke={(deviceId) => void revokeDevice(deviceId)} />)}
                {state.connectDevices.length === 0 && <div className="rounded-3xl bg-white/45 p-5 text-center text-sm font-bold text-slate-500">No paired devices yet — your phone can join with the QR card.</div>}
              </div>
            </section>

            <section className="glass-panel rounded-[1.8rem] p-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <div className="flex items-center gap-2 text-lg font-black text-slate-900"><ShieldCheck className="size-5 text-emerald-500" /> Sandbox & Trust Tier</div>
                  <div className="text-xs font-semibold text-slate-500">Honest local capability probe — never a security theater badge.</div>
                </div>
                {sandbox && (
                  <span className="rounded-full bg-emerald-50 px-3 py-1 text-xs font-black text-emerald-700">active: {sandbox.tiers.find((tier) => tier.tier === sandbox.active_tier)?.label ?? sandbox.active_tier}</span>
                )}
              </div>
              {sandbox ? (
                <>
                  <div className="mt-4 grid gap-3 md:grid-cols-2 xl:grid-cols-4">
                    {sandbox.tiers.map((tier) => {
                      const color = tierAccent(tier);
                      return (
                        <div key={tier.tier} className="rounded-3xl border bg-white/55 p-4" style={{ borderColor: hexToRgba(color, 0.3) }}>
                          <div className="flex items-center justify-between gap-2">
                            {tier.available ? <ShieldCheck className="size-5" style={{ color }} /> : <ShieldAlert className="size-5 text-slate-400" />}
                            <span className={cx('rounded-full px-2 py-0.5 text-[10px] font-black uppercase', tier.available ? 'bg-emerald-50 text-emerald-700' : 'bg-slate-100 text-slate-500')}>
                              {tier.available ? 'available' : 'unavailable'}
                            </span>
                          </div>
                          <div className="mt-2 text-sm font-black text-slate-900">{tier.label}</div>
                          <div className="mt-1 font-mono text-[10px] font-bold text-slate-400">{tier.tier}</div>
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
                <div className="mt-4 rounded-3xl border border-dashed border-sky-200 bg-white/45 p-5 text-sm font-bold text-slate-500">Sandbox capabilities have not loaded yet. Tap refresh after the daemon comes online.</div>
              )}
            </section>
          </div>
        </div>
      </div>
    </div>
  );
}
