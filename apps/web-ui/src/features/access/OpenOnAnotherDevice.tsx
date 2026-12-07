import { useCallback, useEffect, useRef, useState } from 'react';
import QRCode from 'qrcode';
import { Check, Copy, ExternalLink, LogOut, QrCode, RefreshCw, Smartphone, X } from 'lucide-react';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { api, ApiError } from '../../lib/api';
import { copyText } from '../../lib/clipboard';
import type { RemoteAccessStatus, SignInLink, SignInLinksResponse, TailscaleAccess } from '../../types/protocol';
import { useWorkspace } from '../../state/workspace';

const OPEN_EVENT = 'opensui:open-on-another-device';
const DEMO_ACCESS: RemoteAccessStatus = {
  local_url: 'http://127.0.0.1:4310',
  tailscale: { state: 'ready', url: 'http://100.80.42.103:4310', ipv4: '100.80.42.103', ipv6: null, dns_name: 'demo-mac.tailf7d9a2.ts.net', detail: null },
};

export function openOnAnotherDevice(): void {
  window.dispatchEvent(new CustomEvent(OPEN_EVENT));
}

function qrImage(url: string): string {
  const qr = QRCode.create(url, { errorCorrectionLevel: 'M' });
  const quiet = 4;
  const size = qr.modules.size + quiet * 2;
  let rects = '';
  for (let row = 0; row < qr.modules.size; row += 1) {
    for (let column = 0; column < qr.modules.size; column += 1) {
      if (qr.modules.get(row, column)) rects += `<rect x="${column + quiet}" y="${row + quiet}" width="1" height="1"/>`;
    }
  }
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${size} ${size}" shape-rendering="crispEdges"><rect width="${size}" height="${size}" fill="#fff"/><g fill="#111827">${rects}</g></svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

function truncateMiddle(value: string): string {
  if (value.length <= 58) return value;
  return `${value.slice(0, 31)}…${value.slice(-22)}`;
}

function linkFor(response: SignInLinksResponse, kind: SignInLink['kind']): SignInLink | null {
  return response.links.find((link) => link.kind === kind) ?? null;
}

function countdownText(ms: number): string {
  const total = Math.max(0, Math.ceil(ms / 1000));
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, '0')}`;
}

function tailscaleCopy(tailscale: TailscaleAccess): { title: string; body: string; tone: 'good' | 'warn' | 'bad' | 'neutral' } {
  switch (tailscale.state) {
    case 'ready': return { title: 'Tailscale is ready', body: 'Make a one-time sign-in link, then scan the QR code with your other device.', tone: 'good' };
    case 'off': return { title: 'Tailscale is off', body: tailscale.detail ?? 'Turn Tailscale on, then refresh this panel.', tone: 'warn' };
    case 'not_installed': return { title: 'Tailscale isn’t installed on this computer', body: 'Install Tailscale on this computer and sign in, then refresh this panel.', tone: 'warn' };
    case 'not_connected': return { title: 'Tailscale isn’t connected', body: tailscale.detail ?? 'Sign this computer into Tailscale, then refresh this panel.', tone: 'warn' };
    case 'error': return { title: 'Tailscale status couldn’t be checked', body: tailscale.detail ?? 'Try refreshing this panel.', tone: 'bad' };
  }
}

export function OpenOnAnotherDevicePanel() {
  const { state, signOut } = useWorkspace();
  const demo = state.connectionMode === 'demo';
  const [access, setAccess] = useState<RemoteAccessStatus | null>(null);
  const [loadState, setLoadState] = useState<'loading' | 'ready' | 'error' | 'unsupported'>(demo ? 'ready' : 'loading');
  const [minted, setMinted] = useState<{ url: string; qr: string; expiresAt: number } | null>(null);
  const [busy, setBusy] = useState<'mint' | 'copy' | 'revoke' | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [confirmRevoke, setConfirmRevoke] = useState(false);
  const [now, setNow] = useState(() => Date.now());

  const load = useCallback(() => {
    if (demo) {
      setAccess(DEMO_ACCESS);
      setLoadState('ready');
      return;
    }
    setLoadState('loading');
    void api.getRemoteAccess()
      .then((reply) => {
        setAccess(reply);
        setLoadState('ready');
      })
      .catch((error: unknown) => {
        setAccess(null);
        setLoadState(error instanceof ApiError && (error.status === 404 || error.status === 405) ? 'unsupported' : 'error');
      });
  }, [demo]);

  useEffect(load, [load]);
  useEffect(() => {
    if (!minted) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [minted]);

  const mintResponse = async (): Promise<SignInLinksResponse> => {
    if (demo) {
      return {
        expires_at: new Date(Date.now() + 15 * 60_000).toISOString(),
        ttl_seconds: 900,
        links: [
          { kind: 'tailscale', url: 'http://100.80.42.103:4310/#signin=demo_sign_in_code_012345' },
          { kind: 'local', url: 'http://127.0.0.1:4310/#signin=demo_sign_in_code_012345' },
        ],
        remote_access: DEMO_ACCESS,
      };
    }
    return api.createSignInLinks();
  };

  const showSignInCode = () => {
    if (busy) return;
    setBusy('mint');
    setNotice(null);
    void mintResponse()
      .then((reply) => {
        const link = linkFor(reply, 'tailscale') ?? reply.links[0];
        if (!link) throw new Error('missing sign-in link');
        setAccess(reply.remote_access);
        setMinted({ url: link.url, qr: qrImage(link.url), expiresAt: Date.parse(reply.expires_at) });
      })
      .catch((error: unknown) => {
        setNotice(error instanceof ApiError && (error.status === 404 || error.status === 405)
          ? 'This daemon is older and doesn’t know sign-in links yet. Update OpenSUI on this computer.'
          : 'Couldn’t create a sign-in code. Try again.');
      })
      .finally(() => setBusy(null));
  };

  const copyLocalLink = () => {
    if (busy) return;
    setBusy('copy');
    setNotice(null);
    void mintResponse()
      .then(async (reply) => {
        const link = linkFor(reply, 'local') ?? reply.links[0];
        if (!link) throw new Error('missing sign-in link');
        if (!(await copyText(link.url))) throw new Error('copy failed');
        setNotice('Sign-in link copied. It works once within 15 minutes.');
      })
      .catch((error: unknown) => {
        setNotice(error instanceof ApiError && (error.status === 404 || error.status === 405)
          ? 'This daemon is older and doesn’t know sign-in links yet. Update OpenSUI on this computer.'
          : 'Couldn’t copy a sign-in link. Try again.');
      })
      .finally(() => setBusy(null));
  };

  const revokeEverywhere = () => {
    if (!confirmRevoke) {
      setConfirmRevoke(true);
      return;
    }
    setBusy('revoke');
    setNotice(null);
    void api.revokeAllSessions()
      .then(() => signOut())
      .then((ok) => {
        if (!ok) setNotice('Browsers were signed out, but this window could not finish locking. Try again.');
      })
      .catch(() => setNotice('Couldn’t sign out everywhere. Try again.'))
      .finally(() => {
        setBusy(null);
        setConfirmRevoke(false);
      });
  };

  const tailscale = access?.tailscale ?? null;
  const copy = tailscale ? tailscaleCopy(tailscale) : null;
  const expired = minted ? now >= minted.expiresAt : false;
  const canTryMint = demo || loadState === 'ready' || loadState === 'error';

  return (
    <section className="card flex flex-col gap-4 p-4" aria-labelledby="open-another-device-title">
      <div className="flex items-start gap-3">
        <span className="grid size-10 shrink-0 place-items-center rounded-2xl bg-accent-soft text-accent"><Smartphone className="size-5" aria-hidden /></span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h2 id="open-another-device-title" className="text-base font-semibold text-ink">Open on another device</h2>
            {demo && <span className="chip" data-tone="neutral">Demo preview</span>}
            {copy && <span className="chip" data-tone={copy.tone === 'neutral' ? undefined : copy.tone}>{tailscale?.state === 'ready' ? 'Ready' : 'Needs setup'}</span>}
          </div>
          <p className="mt-1 text-sm text-ink-2">Use your tailnet address to open this same OpenSUI on a phone, tablet, or another computer.</p>
        </div>
      </div>

      {loadState === 'loading' && <div className="grid gap-2" aria-label="Loading remote access"><div className="h-4 animate-pulse rounded bg-sunken" /><div className="h-24 animate-pulse rounded-xl bg-sunken" /></div>}
      {loadState === 'unsupported' && (
        <p role="status" className="rounded-xl border border-line bg-sunken px-3 py-2.5 text-sm text-ink-2">
          This daemon is older and doesn’t know sign-in links yet. Update OpenSUI on this computer, then try again.
        </p>
      )}
      {loadState === 'error' && (
        <div role="alert" className="panel-error flex flex-wrap items-center justify-between gap-2 px-3 py-2.5 text-sm text-ink">
          <span>Couldn’t check remote access.</span>
          <button type="button" onClick={load} className="outline-button h-8 px-2.5 text-xs"><RefreshCw className="size-3.5" aria-hidden />Refresh</button>
        </div>
      )}
      {tailscale && copy && (
        <div className="rounded-2xl border border-line bg-sunken/60 p-3">
          <p className="text-sm font-semibold text-ink">{copy.title}</p>
          <p className="mt-1 text-sm text-ink-2">{copy.body}</p>
          {tailscale.state === 'not_installed' && (
            <a href="https://tailscale.com/download" target="_blank" rel="noreferrer" className="outline-button mt-3 h-9 px-3 text-sm">
              Get Tailscale <ExternalLink className="size-3.5" aria-hidden />
            </a>
          )}
          {tailscale.state === 'ready' && canTryMint && (
            <div className="mt-3">
              {!minted && <button type="button" onClick={showSignInCode} disabled={busy !== null} aria-busy={busy === 'mint'} className="cute-button h-10 px-4"><QrCode className="size-4" aria-hidden />{busy === 'mint' ? 'Making code…' : 'Show sign-in code'}</button>}
              {minted && !expired && (
                <div className="grid justify-items-center gap-3">
                  <div className="rounded-2xl bg-white p-2 shadow-sm ring-1 ring-black/10">
                    <img src={minted.qr} width="192" height="192" className="block size-48" alt="QR code for opening OpenSUI on another device" />
                  </div>
                  <div className="flex w-full min-w-0 items-center gap-2 rounded-xl border border-line bg-panel px-2.5 py-2">
                    <code className="min-w-0 flex-1 font-mono text-xs break-all text-ink-2">{truncateMiddle(minted.url)}</code>
                    <button
                      type="button"
                      aria-label="Copy sign-in link"
                      onClick={() => void copyText(minted.url).then((ok) => setNotice(ok ? 'Sign-in link copied. It works once within 15 minutes.' : 'Couldn’t copy the sign-in link.'))}
                      className="ghost-button size-8 shrink-0"
                    ><Copy className="size-4" aria-hidden /></button>
                  </div>
                  <p className="text-xs text-ink-3">Works once · expires in <span aria-hidden="true">{countdownText(minted.expiresAt - now)}</span></p>
                </div>
              )}
              {minted && expired && (
                <div className="grid justify-items-center gap-2 py-2 text-center">
                  <p role="status" className="text-sm font-medium text-ink">This sign-in code expired.</p>
                  <button type="button" onClick={showSignInCode} disabled={busy !== null} className="cute-button h-10 px-4"><RefreshCw className="size-4" aria-hidden />New code</button>
                </div>
              )}
            </div>
          )}
          {tailscale.state !== 'ready' && tailscale.state !== 'not_installed' && (
            <button type="button" onClick={load} className="outline-button mt-3 h-9 px-3 text-sm"><RefreshCw className="size-3.5" aria-hidden />Refresh</button>
          )}
        </div>
      )}

      <div className="grid gap-3 border-t border-line pt-3">
        <div>
          <h3 className="text-sm font-semibold text-ink">Another browser on this computer</h3>
          <div className="mt-2 flex flex-wrap items-center gap-2">
            <button type="button" onClick={copyLocalLink} disabled={busy !== null} aria-busy={busy === 'copy'} className="outline-button h-9 px-3 text-sm">
              {busy === 'copy' ? <RefreshCw className="size-4 animate-spin" aria-hidden /> : <Copy className="size-4" aria-hidden />}Copy sign-in link
            </button>
            <span className="text-xs text-ink-3">Works once within 15 minutes.</span>
          </div>
        </div>
        <div className="border-t border-line pt-3">
          <h3 className="text-sm font-semibold text-ink">Danger zone</h3>
          <p className="mt-1 text-xs text-ink-3">Sign out every browser, including this one.</p>
          <div className="mt-2 flex flex-wrap gap-2">
            <button type="button" onClick={revokeEverywhere} disabled={busy !== null} aria-busy={busy === 'revoke'} className={confirmRevoke ? 'cute-button h-9 px-3 text-sm' : 'outline-button h-9 px-3 text-sm'}>
              <LogOut className="size-4" aria-hidden />{confirmRevoke ? 'Yes, sign out everywhere' : 'Sign out of all browsers'}
            </button>
            {confirmRevoke && <button type="button" onClick={() => setConfirmRevoke(false)} className="ghost-button h-9 px-3 text-sm">Cancel</button>}
          </div>
        </div>
        {notice && <p role="status" className="flex items-center gap-1.5 text-xs font-medium text-ink-2"><Check className="size-3.5 text-good" aria-hidden />{notice}</p>}
      </div>
    </section>
  );
}

export function OpenOnAnotherDeviceModalHost() {
  const [open, setOpen] = useState(false);
  const dialogRef = useRef<HTMLDivElement>(null);
  const close = useCallback(() => setOpen(false), []);
  useDialogFocus(open, close, dialogRef);

  useEffect(() => {
    const listener = () => setOpen(true);
    window.addEventListener(OPEN_EVENT, listener);
    return () => window.removeEventListener(OPEN_EVENT, listener);
  }, []);

  if (!open) return null;
  return (
    <div className="fixed inset-0 z-[74] grid place-items-center overflow-y-auto bg-slate-950/35 p-3 backdrop-blur-[3px]" role="presentation" onPointerDown={(event) => event.target === event.currentTarget && close()}>
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-label="Open on another device" className="relative w-full max-w-lg">
        <button type="button" aria-label="Close open on another device" onClick={close} className="ghost-button absolute top-3 right-3 z-10 size-9 rounded-full bg-panel"><X className="size-4" aria-hidden /></button>
        <OpenOnAnotherDevicePanel />
      </div>
    </div>
  );
}
