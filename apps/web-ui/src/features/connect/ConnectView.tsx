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
import { useSelectedInView } from '../../hooks/useSelectedInView';
import { handleHorizontalTabKeys } from '../../lib/tab-navigation';
import { PanelError } from '../../components/ui/PanelError';
import { Page, PageHeader, Stat } from '../../components/ui/primitives';
import { copyText } from '../../lib/clipboard';
import { cx, hexToRgba, timeAgo } from '../../lib/utils';
import { isPairingApprovalItem } from '../../lib/pairing';
import {
  activeSandboxTierLabel,
  normalizeSandboxTier,
  sandboxTierColor,
} from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import { OpenOnAnotherDevicePanel } from '../access/OpenOnAnotherDevice';
import type { ConnectDeviceDto } from '../../types/protocol';
import { NotificationWebhooksCard, PrivateIcsFeedsCard } from './NotificationsAndFeedsPanel';
import { PairingApprovalDetails } from './PairingApprovalDetails';
import { RemoteSshServersCard } from './RemoteSshServersCard';
import { LinkedMachinesCard } from './LinkedMachinesCard';

export const DEFAULT_DEVICE_NAME = 'My Companion Phone';
const PLATFORM_LABELS: Record<string, string> = {
  ios: 'iOS',
  android: 'Android',
  ipados: 'iPadOS',
  macos: 'macOS',
  linux: 'Linux',
  windows: 'Windows',
};
const TIER_GUIDANCE: Record<string, string> = {
  tier0: 'Least isolation — for code the operator already trusts.',
  tier1: 'OS-level isolation for everyday agent work.',
  tier2: 'Strongest isolation — a rootless container for untrusted work.',
};

type ConnectTab = 'companion' | 'ssh';

const CONNECT_TABS: Array<{ key: ConnectTab; label: string }> = [
  { key: 'companion', label: 'Companion devices' },
  { key: 'ssh', label: 'Remote SSH servers' },
];

const PAIRING_DEVICE_POLL_MS = 3_000;
const PAIRING_DEVICE_POLL_MAX_ATTEMPTS = 200;

function platformLabel(platform: string): string {
  return PLATFORM_LABELS[platform.toLowerCase()] ?? platform;
}

function accessLevelLabel(accessLevel: string): string {
  return accessLevel.replace(/[-_]+/g, ' ');
}

function pairingStageChip(stage: ConnectDeviceDto['pairing_stage']): { label: string; tone: 'warn' | 'good' } | null {
  if (stage === 'enrollment_committed') return { label: 'committed — awaiting phone', tone: 'warn' };
  if (stage === 'device_acknowledged') return { label: 'acknowledged', tone: 'good' };
  if (stage === 'ready') return { label: 'ready', tone: 'good' };
  return null;
}

function pairingOriginLabel(device: ConnectDeviceDto): string {
  const via = device.paired_via?.trim().toLowerCase();
  if (via === 'remote-noise-xxpsk3') return 'via relay QR';
  if (via === 'local-tofu') return 'via local approval';
  if (via === 'qr') return 'via QR pairing';
  if (via) return `via ${via.replace(/[-_]+/g, ' ')}`;
  return 'pairing origin unknown';
}

function tierGuidance(tier: string): string {
  return TIER_GUIDANCE[normalizeSandboxTier(tier)] ?? 'Availability reported by the daemon host.';
}

function relayUrlError(rawValue: string): string | null {
  const value = rawValue.trim();
  if (!value) return null;
  if (/\s/.test(value)) return 'Relay URLs cannot contain whitespace.';
  try {
    const url = new URL(value);
    if (url.username || url.password) return 'Do not embed credentials in the relay URL.';
    const hostname = url.hostname.replace(/^\[|\]$/g, '').toLowerCase();
    const ipv4 = hostname.split('.');
    const loopbackIpv4 = ipv4.length === 4
      && ipv4[0] === '127'
      && ipv4.every((part) => /^\d{1,3}$/.test(part) && Number(part) <= 255);
    const loopback = hostname === 'localhost' || hostname === '::1' || loopbackIpv4;
    if (url.protocol === 'wss:' || (url.protocol === 'ws:' && loopback)) return null;
    return 'Use wss:// for remote relays; ws:// is allowed only on loopback.';
  } catch {
    return 'Enter a valid ws:// or wss:// relay URL.';
  }
}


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

function CopyValueButton({ value, label }: { value: string; label: string }) {
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1200);
    return () => window.clearTimeout(timer);
  }, [copied]);

  return (
    <button
      type="button"
      onClick={() => void copyText(value).then((ok) => { if (ok) setCopied(true); })}
      className="icon-button size-8 max-md:size-11 shrink-0"
      aria-label={label}
      title={label}
    >
      {copied ? <CheckCircle2 className="size-3.5 text-good" /> : <Copy className="size-3.5" />}
    </button>
  );
}

function DeviceCard({ device, highlighted = false }: { device: ConnectDeviceDto; highlighted?: boolean }) {
  const { state, revokeDevice } = useWorkspace();
  const [confirming, setConfirming] = useState(false);
  const confirmButtonRef = useRef<HTMLButtonElement>(null);
  const revokeButtonRef = useRef<HTMLButtonElement>(null);
  const wasConfirmingRef = useRef(false);
  const busy = Boolean(state.busy[`device:${device.device_id}`]);
  const showHighlight = highlighted && !device.revoked;

  useEffect(() => {
    if (confirming) confirmButtonRef.current?.focus();
    else if (wasConfirmingRef.current) revokeButtonRef.current?.focus();
    wasConfirmingRef.current = confirming;
  }, [confirming]);

  const confirmRevoke = async () => {
    const revoked = await revokeDevice(device.device_id);
    if (revoked) setConfirming(false);
  };

  return (
    <article
      className={cx(
        'px-3.5 py-3',
        device.revoked && 'bg-sunken',
        showHighlight && 'bg-accent-soft/25 shadow-[inset_4px_0_0_var(--accent)]',
      )}
      data-newly-paired={showHighlight ? 'true' : undefined}
    >
      <div className="flex flex-wrap items-start gap-3">
        <div className={cx('grid size-10 shrink-0 place-items-center rounded-xl', device.revoked ? 'bg-surface text-ink-3' : 'bg-accent-soft text-accent')}>
          <PlatformIcon platform={device.platform} />
        </div>
        <div className="min-w-0 flex-1 basis-48">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <h3 className="min-w-0 break-words text-[13.5px] font-semibold text-ink">{device.name}</h3>
            <span className="chip" data-tone={device.revoked ? undefined : 'good'}>{device.revoked ? 'revoked' : 'paired'}</span>
            {!device.revoked && pairingStageChip(device.pairing_stage) && (
              <span className="chip" data-tone={pairingStageChip(device.pairing_stage)!.tone}>
                {pairingStageChip(device.pairing_stage)!.label}
              </span>
            )}
            {showHighlight && <span className="chip" data-tone="accent">Just paired</span>}
          </div>
          <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-[11.5px] text-ink-3">
            <span>{platformLabel(device.platform)}</span>
            <span className="chip">{accessLevelLabel(device.access_level)}</span>
            <span>{device.last_seen_at ? `seen ${timeAgo(device.last_seen_at)}` : 'never seen'}</span>
            <span title={device.pairing_session_id ? `pairing session ${device.pairing_session_id}` : 'legacy pairing provenance is not recorded'}>{pairingOriginLabel(device)}</span>
            {device.enrolled_at && <span>paired {timeAgo(device.enrolled_at)}</span>}
            {device.revoked && <span className="font-medium text-bad">access disabled</span>}
          </div>
          <div className="mt-2 flex items-start gap-1.5 font-mono text-[11px] leading-relaxed text-ink-2">
            <Fingerprint className="mt-0.5 size-3.5 shrink-0 text-iris" />
            <span className="min-w-0 break-all">{device.fingerprint}</span>
            <CopyValueButton value={device.fingerprint} label={`Copy device fingerprint for ${device.name}`} />
          </div>
          {showHighlight && (
            <div className="mt-2 rounded-xl border border-accent-line bg-surface px-2.5 py-2">
              <div className="text-xs font-semibold text-ink">Just paired — fingerprint audit aid</div>
              <p className="mt-1 text-xs leading-relaxed text-ink-2">
                This is the daemon-reported device fingerprint kept for audit. It is not the safety code you already compared during approval. Revoke is one confirmed tap away if this is not your phone.
              </p>
            </div>
          )}
        </div>
        {!device.revoked && !confirming && (
          <button ref={revokeButtonRef} type="button" onClick={() => setConfirming(true)} className="outline-button ml-auto max-md:min-h-11" data-tone="bad">
            Revoke
          </button>
        )}
      </div>
      {!device.revoked && confirming && (
        <div
          className="mt-3 rounded-xl border border-line bg-bad-soft p-3"
          onKeyDown={(event) => {
            if (event.key === 'Escape') setConfirming(false);
          }}
        >
          <div className="text-[13px] font-semibold text-bad">Revoke {device.name}?</div>
          <p className="mt-1 text-xs leading-relaxed text-ink-2">
            This device immediately loses access to the control plane. You can pair it again later with a fresh QR code.
          </p>
          <div className="mt-2.5 flex flex-wrap gap-2">
            <button ref={confirmButtonRef} type="button" disabled={busy} onClick={() => void confirmRevoke()} className="danger-solid max-md:min-h-11">
              {busy ? 'Revoking…' : 'Revoke device'}
            </button>
            <button type="button" disabled={busy} onClick={() => setConfirming(false)} className="outline-button max-md:min-h-11">
              Cancel
            </button>
          </div>
        </div>
      )}
    </article>
  );
}

export function ConnectView() {
  const { state, pairDevice, stopPairing, retryPanel, retryPairingPolling } = useWorkspace();
  const [deviceName, setDeviceName] = useState(DEFAULT_DEVICE_NAME);
  const [relayUrl, setRelayUrl] = useState('');
  const [relayTouched, setRelayTouched] = useState(false);
  const [pairingBusy, setPairingBusy] = useState(false);
  const [now, setNow] = useState(Date.now());
  const [connectTab, setConnectTab] = useState<ConnectTab>('companion');
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const tabListRef = useRef<HTMLDivElement>(null);
  useSelectedInView(tabListRef, connectTab);
  const pairingSession = state.activePairing;
  const pairing = pairingSession?.offer ?? null;
  const sandbox = state.sandboxCapabilities;
  const pairingExpiresAt = pairing ? new Date(pairing.expires_at).getTime() : 0;
  const secondsLeft = pairing && Number.isFinite(pairingExpiresAt) ? Math.max(0, Math.floor((pairingExpiresAt - now) / 1000)) : 0;
  const relayValidation = relayUrlError(relayUrl);
  const visibleRelayError = relayTouched ? relayValidation : null;
  const pairingApprovals = state.attention
    .filter((item) => !item.resolved_at && isPairingApprovalItem(item))
    .slice()
    .sort((a, b) => a.created_at.localeCompare(b.created_at));
  const justPairedDeviceId = state.pairingEnd?.reason === 'paired' ? state.pairingEnd.deviceId : null;
  const justPairedDevice = justPairedDeviceId
    ? state.connectDevices.find((device) => device.device_id === justPairedDeviceId) ?? null
    : null;

  useEffect(() => {
    if (!pairing) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [pairing]);

  const startPairing = async () => {
    if (relayUrlError(relayUrl)) {
      setRelayTouched(true);
      return;
    }
    setPairingBusy(true);
    try {
      await pairDevice({ device_name: deviceName.trim() || undefined, relay_url: relayUrl.trim() || undefined });
    } finally {
      setPairingBusy(false);
    }
  };

  const stopPairingSession = () => {
    if (!pairing) return;
    void stopPairing();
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
    handleHorizontalTabKeys(event, CONNECT_TABS.map((item) => item.key), connectTab, (next) => selectConnectTab(next, true));
  };

  return (
    <Page>
      <PageHeader
        title="Connect & security"
        subtitle="Pair a phone with a short-lived QR code. OpenSUI enrols it only after you approve the safety-code request."
        actions={<Stat value={state.panelErrors.devices ? '?' : activeDevices.length} label="paired devices" tone="good" />}
      />

      <OpenOnAnotherDevicePanel />

      <div ref={tabListRef} className="tab-bar" role="tablist" aria-label="Connect sections" onKeyDown={onConnectTabListKeyDown}>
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
              className="flex-1"
            >
              {item.label}
            </button>
          );
        })}
      </div>

      {connectTab === 'companion' ? (
        <div role="tabpanel" id="connect-panel-companion" aria-labelledby="connect-tab-companion" className="grid min-w-0 gap-4">
          <div className="grid items-start gap-4 xl:grid-cols-[minmax(340px,0.92fr)_minmax(0,1.08fr)]">
            <section className="card flex min-w-0 flex-col p-4">
              <h2 className="section-title flex items-center gap-2"><QrCode className="size-4 text-accent" /> Pair a companion device</h2>
              <p className="hint mt-0.5">Creates a short-lived, single-use pairing session. Never screenshot or share the QR.</p>
              <div className="mt-3 grid gap-2.5 sm:grid-cols-2">
                <label className="field-label">Device name
                  <input value={deviceName} onChange={(event) => setDeviceName(event.target.value)} className="field" />
                </label>
                <label className="field-label">
                  <span>Relay URL <span className="font-normal text-ink-3">(optional)</span></span>
                  <input
                    value={relayUrl}
                    onChange={(event) => setRelayUrl(event.target.value)}
                    onBlur={() => setRelayTouched(true)}
                    placeholder="wss://relay.example.com"
                    type="url"
                    autoComplete="off"
                    spellCheck={false}
                    aria-invalid={Boolean(visibleRelayError)}
                    aria-describedby={visibleRelayError ? 'relay-url-error' : undefined}
                    className="field"
                  />
                </label>
              </div>
              {visibleRelayError && <p id="relay-url-error" role="alert" className="mt-1.5 text-xs font-medium text-bad">{visibleRelayError}</p>}
              <button
                type="button"
                disabled={pairingBusy || Boolean(visibleRelayError)}
                onClick={() => void startPairing()}
                className={cx(pairing ? 'outline-button' : 'cute-button', 'mt-2.5 h-9 w-full max-md:h-11')}
              >
                {pairingBusy ? 'Creating secure pairing session…' : pairing ? 'Start a new pairing session' : 'Pair a companion device'}
              </button>

              {pairing && secondsLeft > 0 ? (
                <div className="mt-3" data-testid="pairing-waiting">
                  <div className="grid items-start gap-3.5 min-[420px]:grid-cols-[132px_minmax(0,1fr)]">
                    <div className="w-[132px] max-w-full max-[419px]:mx-auto">
                      <PairingQrMatrix uri={pairing.qr_uri} />
                    </div>
                    <div className="min-w-0">
                      <div className="eyebrow">Scan with the companion app</div>
                      <div className="mt-2 flex items-start gap-1.5 rounded-lg bg-accent-soft px-2.5 py-1.5 text-xs leading-snug text-accent" data-pairing-stage={pairingSession?.postCommitStage ?? 'pending'}>
                        <Hourglass className="mt-px size-3.5 shrink-0" />
                        <span>
                          {pairingSession?.postCommitStage === 'enrollment_committed'
                            ? 'Enrollment committed on host — waiting for cryptographic confirmation from your phone…'
                            : 'Waiting for your phone to connect. This browser never completes pairing or supplies device evidence.'}
                        </span>
                      </div>
                      <div className="mt-2 flex flex-wrap items-center gap-1.5 text-xs text-ink-3 tabular-nums">
                        <Timer className="size-3.5" /> QR expires in {formatExpiry(secondsLeft)}
                        {state.connectionMode === 'demo' && <span className="chip" data-tone="accent">offline demo — no real key material</span>}
                      </div>
                    </div>
                  </div>
                  <ol className="mt-3 grid gap-1.5 border-t border-line pt-3 text-xs leading-relaxed text-ink-2">
                    <li><b className="font-semibold text-ink">1.</b> Scan the QR with the OpenSUI companion app.</li>
                    <li><b className="font-semibold text-ink">2.</b> When the phone connects, OpenSUI asks you to approve it. Compare the safety code (SAS) on the phone with the one shown in the request, then approve. You have about 90 seconds.</li>
                    <li><b className="font-semibold text-ink">3.</b> After approval, the phone appears under Paired devices.</li>
                  </ol>
                  <button type="button" onClick={stopPairingSession} className="outline-button mt-3 min-h-11 w-full justify-center" data-tone="bad">
                    Stop pairing
                  </button>
                </div>
              ) : (
                <div className="mt-3 flex flex-1 flex-col items-center justify-center rounded-xl border border-dashed border-line-strong bg-sunken px-4 py-8 text-center">
                  <div className="grid size-12 place-items-center rounded-full bg-accent-soft text-accent">
                    {state.pairingEnd?.reason === 'paired' ? <CheckCircle2 className="size-6" /> : <QrCode className="size-6" />}
                  </div>
                  <div className="mt-3 text-[13.5px] font-semibold text-ink">
                    {state.pairingEnd?.reason === 'expired'
                      ? 'That pairing session expired'
                      : state.pairingEnd?.reason === 'cancelled'
                        ? 'Pairing cancelled'
                        : state.pairingEnd?.reason === 'stopped'
                          ? 'Pairing stopped locally'
                          : state.pairingEnd?.reason === 'disconnected' || state.pairingEnd?.reason === 'failed'
                          ? 'Approved, but not paired'
                          : state.pairingEnd?.reason === 'rejected'
                            ? 'Pairing rejected'
                            : state.pairingEnd?.reason === 'paired'
                              ? state.pairingEnd.postCommitStage === 'enrollment_committed'
                                ? 'Enrollment committed'
                                : state.pairingEnd.postCommitStage === 'device_acknowledged'
                                  ? 'Device paired — acknowledged'
                                  : 'Device paired'
                              : 'Ready to pair securely'}
                  </div>
                  <p className="hint mx-auto mt-1 max-w-sm">
                    {state.pairingEnd?.reason === 'expired'
                      ? 'The QR and pairing material were discarded. Start a new session when you are ready.'
                      : state.pairingEnd?.reason === 'cancelled'
                        ? 'The daemon invalidated this session. That QR and short code can no longer be used.'
                        : state.pairingEnd?.reason === 'stopped'
                          ? 'Offline demo pairing was cleared locally. No daemon session or real key material existed.'
                          : state.pairingEnd?.reason === 'disconnected'
                          ? 'Approved, but the phone disconnected before pairing finished. Start a new pairing session.'
                          : state.pairingEnd?.reason === 'failed'
                            ? 'Approved, but pairing could not be completed. Start a new pairing session.'
                            : state.pairingEnd?.reason === 'paired'
                              ? state.pairingEnd.postCommitStage === 'enrollment_committed'
                                ? `${justPairedDevice?.name ?? 'The approved device'} was saved as trusted on host, awaiting phone confirmation or first reconnect.`
                                : state.pairingEnd.postCommitStage === 'device_acknowledged'
                                  ? `${justPairedDevice?.name ?? 'The approved device'} confirmed key possession and appears under Paired devices.`
                                  : `${justPairedDevice?.name ?? 'The approved device'} is listed under Paired devices.`
                              : state.pairingEnd?.reason === 'rejected'
                                ? 'Pairing was rejected. Start a new pairing session to try again.'
                                : 'Tap pair and the QR appears here. It is single-use, short-lived, and never shown as text.'}
                  </p>
                  <div className="mt-3 flex flex-wrap justify-center gap-1.5">
                    <span className="chip">single-use</span>
                    <span className="chip">approval required</span>
                    <span className="chip">QR only</span>
                  </div>
                  <p className="mt-3 flex items-start justify-center gap-1.5 text-left text-xs leading-relaxed text-ink-3">
                    <ShieldCheck className="mt-0.5 size-3.5 shrink-0 text-good" />
                    <span>Never screenshot or share the QR. The approval request is the trust decision; a device fingerprint is only an audit aid afterwards.</span>
                  </p>
                </div>
              )}

              {pairingApprovals.length > 0 && (
                <div className="mt-3 grid gap-2">
                  {pairingApprovals.map((item) => (
                    <section key={item.id} className="rounded-xl border border-warn/45 bg-warn-soft/35 p-3" data-pairing-approval={item.id}>
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="chip" data-tone="warn"><Smartphone className="size-3" /> Device pairing</span>
                        {state.connectionMode === 'demo' && <span className="chip" data-tone="accent">offline demo</span>}
                      </div>
                      <h3 className="mt-2 text-sm font-semibold text-ink">{item.title}</h3>
                      <PairingApprovalDetails item={item} />
                    </section>
                  ))}
                </div>
              )}

            </section>

            <section className="card overflow-hidden">
              <div className="flex items-center justify-between gap-2 px-3.5 pt-3 pb-2.5">
                <div>
                  <h2 className="section-title flex items-center gap-2"><Link2 className="size-4 text-accent" /> Paired devices</h2>
                  <div className="hint mt-0.5">Scopes, fingerprints, and revocation.</div>
                </div>
                <button type="button" onClick={() => void retryPanel('devices')} className="ghost-button h-8 min-h-11 px-2.5 md:min-h-8">Refresh</button>
              </div>
              <PanelError panel="devices" className="mx-3.5 mb-3" />
              {state.pairingPollError && pairing && (
                <div className="mx-3.5 mb-3 flex flex-wrap items-center gap-2 rounded-xl border border-bad/35 bg-bad-soft px-3 py-2.5 text-xs text-ink" data-testid="pairing-poll-error">
                  <ShieldAlert className="size-4 shrink-0 text-bad" />
                  <span className="min-w-0 flex-1">
                    {state.pairingPollError === 'auth'
                      ? 'Paired devices could not be refreshed — sign in again.'
                      : 'Paired devices could not be refreshed after several tries.'}
                  </span>
                  <button type="button" onClick={retryPairingPolling} className="outline-button min-h-11 px-3">Retry</button>
                </div>
              )}
              <div className="divide-y divide-line border-t border-line">
                {state.connectDevices.map((device) => <DeviceCard key={device.device_id} device={device} highlighted={device.device_id === justPairedDeviceId} />)}
              </div>
              {state.connectDevices.length === 0 && !state.panelErrors.devices && (
                <EmptyState title="No companions yet" mascot="cozy" className="m-3 shadow-none!">Pair your phone with the QR card and it will show up here.</EmptyState>
              )}
            </section>

            <section className="card p-3.5">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div>
                  <h2 className="section-title flex items-center gap-2"><ShieldCheck className="size-4 text-good" /> Sandbox & trust tier</h2>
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
                  <div className="mt-3 grid gap-2">
                    {sandbox.tiers.map((tier) => {
                      const tierId = normalizeSandboxTier(tier.tier);
                      const active = normalizeSandboxTier(sandbox.active_tier) === tierId;
                      const color = sandboxTierColor(tier.tier, tier.available);
                      return (
                        <div
                          key={tier.tier}
                          data-tier={tierId}
                          className={cx('rounded-[10px] border p-3', tier.available ? 'bg-surface' : 'bg-sunken')}
                          style={{ borderColor: hexToRgba(color, 0.55), boxShadow: `inset 3px 0 0 ${hexToRgba(color, tier.available ? 0.85 : 0.35)}` }}
                        >
                          <div className="flex flex-wrap items-start gap-2.5">
                            {tier.available ? <ShieldCheck className="mt-0.5 size-4 shrink-0" style={{ color }} /> : <ShieldAlert className="mt-0.5 size-4 shrink-0 text-ink-3" />}
                            <div className="min-w-0 flex-1">
                              <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                                <div className="text-[12.5px] leading-snug font-semibold text-ink">{tier.label}</div>
                                <span className="chip" data-tone={tier.available ? 'good' : undefined}>{tier.available ? 'available' : 'unavailable'}</span>
                                {active && <span className="chip" data-tone="accent">{state.connectionMode === 'demo' ? 'sample active tier' : 'active host tier'}</span>}
                              </div>
                              <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1">
                                <span className="font-mono text-[10.5px] text-ink-3">{tierId}</span>
                                <span className="text-xs text-ink-3">{tierGuidance(tier.tier)}</span>
                              </div>
                            </div>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                  <div className="mt-3 grid gap-2 sm:grid-cols-2">
                    <div className="inset px-3 py-2 text-xs">
                      <span className="text-ink-3">bubblewrap</span>{' '}
                      <b className={cx('font-semibold', sandbox.bwrap_available ? 'text-good' : 'text-bad')}>{sandbox.bwrap_available ? 'available' : 'missing'}</b>
                    </div>
                    <div className="inset px-3 py-2 text-xs">
                      <span className="text-ink-3">container runtime</span>{' '}
                      <b className="font-semibold text-ink">{sandbox.container_runtime?.trim() || 'not detected'}</b>
                    </div>
                  </div>
                  <p className="hint mt-2.5">This probe describes the daemon host. It does not prove which tier any individual turn used.</p>
                </>
              ) : (
                !state.panelErrors.sandbox && <div className="hint mt-3 rounded-[10px] border border-dashed border-line-strong p-4">Sandbox capabilities have not been reported.</div>
              )}
            </section>

            <NotificationWebhooksCard />
            <div className="min-w-0 xl:col-span-2">
              <LinkedMachinesCard />
            </div>
            <div className="min-w-0 xl:col-span-2">
              <PrivateIcsFeedsCard />
            </div>
          </div>
        </div>
      ) : (
        <div role="tabpanel" id="connect-panel-ssh" aria-labelledby="connect-tab-ssh" className="min-w-0">
          <RemoteSshServersCard />
        </div>
      )}
    </Page>
  );
}
