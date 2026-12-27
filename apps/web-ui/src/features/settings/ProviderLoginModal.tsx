import { useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { CheckCircle2, Clipboard, Copy, ExternalLink, KeyRound, Loader2, LogIn, RotateCcw, ShieldCheck, X, XCircle } from 'lucide-react';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { api } from '../../lib/api';
import { copyText } from '../../lib/clipboard';
import { openExternalUrl } from '../../lib/tauri';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { ProviderAuthSessionPublic, ProviderInstance } from '../../types/protocol';

const TERMINAL_STATUSES = new Set(['completed', 'failed', 'cancelled', 'expired']);
const ACTIVE_STATUSES = new Set(['starting', 'awaiting_user']);

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function statusLabel(status: ProviderAuthSessionPublic['status']): string {
  return status.replaceAll('_', ' ');
}

function normalizeSubmittedProof(raw: string): string {
  const trimmed = raw.trim();
  if (
    trimmed.length >= 2
    && ((trimmed.startsWith('"') && trimmed.endsWith('"'))
      || (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    return trimmed.slice(1, -1).trim();
  }
  return trimmed;
}

function normalizeCallbackUrlIfSchemeMissing(value: string): string {
  if (/^https?:\/\//i.test(value)) return value;
  if (/^(?:localhost|127\.0\.0\.1|\[::1\])(?::\d+)?(?:\/|[?#])/i.test(value)) {
    return `http://${value}`;
  }
  if (/^[a-z0-9.-]+\.[a-z]{2,}(?::\d+)?\/[^\s]*(?:[?&#](?:code|state|client_id|redirect_uri)=)/i.test(value)) {
    return `https://${value}`;
  }
  return value;
}

function looksLikeAuthorizationStartUrl(value: string, authUrl: string | null | undefined): boolean {
  if (authUrl && value === authUrl.trim()) return true;
  return /^https?:\/\/accounts\.google\.com\/o\/oauth2\/(?:v2\/)?auth\b/i.test(value);
}

function formatProviderOutputLines(
  lines: string[],
  authUrl: string | null | undefined,
  active: boolean,
): string {
  const trimmedAuthUrl = authUrl?.trim() || null;
  const placeholder = active ? '[sign-in link shown above]' : '[sign-in link redacted]';
  return lines
    .slice(-12)
    .map((line) => {
      if (trimmedAuthUrl && line.includes(trimmedAuthUrl)) {
        return line.replaceAll(trimmedAuthUrl, placeholder);
      }
      return line;
    })
    .join('\n');
}

export interface ProviderLoginModalProps {
  instance: ProviderInstance | null;
  onClose: () => void;
  onInstance: (instance: ProviderInstance) => void;
  autoStart?: boolean;
  onSignedIn?: (instance: ProviderInstance) => void;
}

export function ProviderLoginModal({
  instance,
  onClose,
  onInstance,
  autoStart = false,
  onSignedIn,
}: ProviderLoginModalProps) {
  const { notify } = useWorkspace();
  const [mode, setMode] = useState<'interactive' | 'api_key'>('interactive');
  const [session, setSession] = useState<ProviderAuthSessionPublic | null>(null);
  const [starting, setStarting] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [copied, setCopied] = useState<'device' | 'link' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const secretInputRef = useRef<HTMLInputElement>(null);
  const callbackInputRef = useRef<HTMLInputElement>(null);
  const outputRef = useRef<HTMLPreElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const sessionRef = useRef<ProviderAuthSessionPublic | null>(null);
  const cancelInFlightRef = useRef(false);
  const startInFlightRef = useRef(false);
  const submittingRef = useRef(false);
  const closeDuringStartRef = useRef(false);
  const autoStartedInstanceRef = useRef<string | null>(null);
  const signedInNotifiedSessionRef = useRef<string | null>(null);
  const onSignedInRef = useRef(onSignedIn);
  onSignedInRef.current = onSignedIn;
  sessionRef.current = session;

  const notifySignedIn = useCallback((nextSession: ProviderAuthSessionPublic, nextInstance: ProviderInstance) => {
    if (nextSession.status !== 'completed') return;
    if (signedInNotifiedSessionRef.current === nextSession.session_id) return;
    signedInNotifiedSessionRef.current = nextSession.session_id;
    onSignedInRef.current?.(nextInstance);
  }, []);

  const active = session ? ACTIVE_STATUSES.has(session.status) : false;
  const terminal = session ? TERMINAL_STATUSES.has(session.status) : false;
  const canRetry = Boolean(
    session && (session.status === 'failed' || session.status === 'expired' || session.status === 'cancelled'),
  );

  useEffect(() => {
    const pre = outputRef.current;
    if (pre) pre.scrollTop = pre.scrollHeight;
  }, [session?.output_tail, mode]);

  const cancelActiveSession = useCallback(async () => {
    const current = sessionRef.current;
    if (!current || !ACTIVE_STATUSES.has(current.status) || cancelInFlightRef.current) return;
    cancelInFlightRef.current = true;
    try {
      await api.submitProviderLogin(current.instance_id, current.session_id, { cancel: true });
    } catch {
      // Closing must never strand the person behind a cancellation network error.
    } finally {
      cancelInFlightRef.current = false;
    }
  }, []);

  const cancelActiveSessionRef = useRef(cancelActiveSession);
  cancelActiveSessionRef.current = cancelActiveSession;
  const unmountedRef = useRef(false);

  useEffect(() => {
    unmountedRef.current = false;
    return () => {
      unmountedRef.current = true;
      queueMicrotask(() => {
        if (!unmountedRef.current) return;
        if (startInFlightRef.current) closeDuringStartRef.current = true;
        void cancelActiveSessionRef.current();
      });
    };
  }, []);

  const requestClose = useCallback(() => {
    if (submittingRef.current) return;
    if (startInFlightRef.current) closeDuringStartRef.current = true;
    void cancelActiveSession().finally(onClose);
  }, [cancelActiveSession, onClose]);

  useDialogFocus(Boolean(instance), requestClose, dialogRef, closeRef);

  useEffect(() => {
    setSession(null);
    setError(null);
    setStarting(false);
    setSubmitting(false);
    setCopied(null);
    setMode(instance?.auth_method === 'api_key' ? 'api_key' : 'interactive');
    if (!instance) {
      autoStartedInstanceRef.current = null;
      signedInNotifiedSessionRef.current = null;
    } else if (autoStartedInstanceRef.current && autoStartedInstanceRef.current !== instance.id) {
      autoStartedInstanceRef.current = null;
      signedInNotifiedSessionRef.current = null;
    }
  }, [instance?.id, instance?.auth_method]);

  const startInteractive = useCallback(async () => {
    if (!instance || startInFlightRef.current) return;
    startInFlightRef.current = true;
    closeDuringStartRef.current = false;
    setStarting(true);
    setError(null);
    try {
      // The daemon registers the OAuth callback tunnel itself; the start body carries only the method.
      const reply = await api.startProviderLogin(instance.id);
      if (closeDuringStartRef.current || unmountedRef.current) {
        closeDuringStartRef.current = false;
        if (ACTIVE_STATUSES.has(reply.session.status)) {
          await api.submitProviderLogin(reply.session.instance_id, reply.session.session_id, { cancel: true }).catch(() => undefined);
        }
        return;
      }
      setSession(reply.session);
    } catch (startError) {
      if (!closeDuringStartRef.current && !unmountedRef.current) setError(errorMessage(startError, 'The sign-in session could not be started.'));
      closeDuringStartRef.current = false;
    } finally {
      startInFlightRef.current = false;
      setStarting(false);
    }
  }, [instance]);

  useEffect(() => {
    if (!autoStart || !instance || mode !== 'interactive' || session || starting || startInFlightRef.current) return;
    if (autoStartedInstanceRef.current === instance.id) return;
    autoStartedInstanceRef.current = instance.id;
    void startInteractive();
  }, [autoStart, instance, mode, session, startInteractive, starting]);

  useEffect(() => {
    if (!instance || !session || TERMINAL_STATUSES.has(session.status)) return;
    let cancelled = false;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const reply = await api.pollProviderLogin(instance.id, session.session_id);
        if (cancelled) return;
        setSession(reply.session);
        onInstance(reply.instance);
        notifySignedIn(reply.session, reply.instance);
        if (!TERMINAL_STATUSES.has(reply.session.status)) timer = window.setTimeout(() => void poll(), 1500);
      } catch (pollError) {
        if (!cancelled) {
          setError(errorMessage(pollError, 'Login status could not be refreshed.'));
          timer = window.setTimeout(() => void poll(), 1500);
        }
      }
    };
    timer = window.setTimeout(() => void poll(), 1500);
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [instance, notifySignedIn, onInstance, session]);

  if (!instance) return null;

  const copyValue = async (kind: 'device' | 'link', value: string) => {
    if (await copyText(value)) {
      setCopied(kind);
      window.setTimeout(() => setCopied((current) => (current === kind ? null : current)), 1400);
    } else {
      notify('Copy failed — select and copy the text manually.', 'error');
    }
  };

  const submitCallback = async (event: React.FormEvent) => {
    event.preventDefault();
    const input = callbackInputRef.current;
    if (!input || !session || submittingRef.current) return;
    const rawValue = normalizeSubmittedProof(input.value);
    if (!rawValue) return;
    const value = normalizeCallbackUrlIfSchemeMissing(rawValue);
    if (looksLikeAuthorizationStartUrl(rawValue, session.authorization_url) || looksLikeAuthorizationStartUrl(value, session.authorization_url)) {
      setError('That is the sign-in link itself — open it in your browser, finish signing in, then paste the authorization code or callback URL you receive back.');
      return;
    }
    input.value = '';
    submittingRef.current = true;
    setSubmitting(true);
    setError(null);
    try {
      const body = /^https?:\/\//i.test(value) ? { callback_url: value } : { code: value };
      const reply = await api.submitProviderLogin(instance.id, session.session_id, body);
      if (unmountedRef.current) return;
      setSession(reply.session);
      onInstance(reply.instance);
      notifySignedIn(reply.session, reply.instance);
    } catch (submitError) {
      if (!unmountedRef.current) {
        setError(errorMessage(submitError, 'The sign-in proof could not be submitted.'));
      }
    } finally {
      submittingRef.current = false;
      if (!unmountedRef.current) setSubmitting(false);
    }
  };

  const submitApiKey = async (event: React.FormEvent) => {
    event.preventDefault();
    const input = secretInputRef.current;
    if (!input || submittingRef.current) return;
    const value = input.value;
    input.value = '';
    if (!value.trim()) return;
    submittingRef.current = true;
    setSubmitting(true);
    setError(null);
    try {
      const reply = await api.updateProviderInstance(instance.id, { api_key: value, auth_method: 'api_key' });
      if (unmountedRef.current) return;
      await cancelActiveSession();
      if (unmountedRef.current) return;
      onInstance(reply.instance);
      notify(`${reply.instance.display_name} API key stored in the daemon vault.`, 'success');
      submittingRef.current = false;
      setSubmitting(false);
      if (onSignedInRef.current) {
        onSignedInRef.current(reply.instance);
      } else {
        onClose();
      }
      return;
    } catch (keyError) {
      if (!unmountedRef.current) {
        setError(errorMessage(keyError, 'The API key could not be stored in the vault.'));
      }
    } finally {
      submittingRef.current = false;
      if (!unmountedRef.current) setSubmitting(false);
    }
  };

  const signedInLabel = session?.account_label ?? instance.account_label;

  return createPortal(
    <div className="fixed inset-0 z-[96] flex items-center justify-center bg-slate-950/45 p-3 backdrop-blur-[3px]" role="presentation" onMouseDown={(event) => event.target === event.currentTarget && requestClose()}>
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="provider-login-title" tabIndex={-1} className="card flex max-h-[92vh] w-full max-w-lg flex-col overflow-hidden p-0 shadow-pop">
        <div className="flex items-start justify-between gap-3 border-b border-line px-4 py-3">
          <div className="min-w-0">
            <h2 id="provider-login-title" className="section-title flex items-center gap-2">
              <LogIn className="size-4 shrink-0 text-accent" /> <span className="min-w-0 break-words [overflow-wrap:anywhere]">Sign in to {instance.display_name}</span>
            </h2>
            <p className="hint mt-0.5">Browser sign-in, device code, or a write-only vault key — never a terminal scavenger hunt.</p>
          </div>
          <button ref={closeRef} type="button" onClick={requestClose} disabled={submitting} className="ghost-button size-9 shrink-0" aria-label="Close provider sign-in">
            <X className="size-4" />
          </button>
        </div>

        <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-4">
          <div className="segmented w-full" role="group" aria-label="Sign-in method">
            <button type="button" aria-pressed={mode === 'interactive'} onClick={() => setMode('interactive')} className="flex-1 pointer-coarse:min-h-11">
              Interactive login
            </button>
            <button type="button" aria-pressed={mode === 'api_key'} onClick={() => setMode('api_key')} className="flex-1 pointer-coarse:min-h-11">
              API key
            </button>
          </div>

          {error && <div role="alert" className="mt-3 rounded-xl bg-bad-soft px-3 py-2 text-[13px] text-bad">{error}</div>}

          {mode === 'interactive' ? (
            <div className="mt-4">
              {!session ? (
                <div className="inset p-4 text-center">
                  <p className="text-[13px] leading-relaxed text-ink-2">Start a hosted sign-in flow. OpenSUI will show a device code or browser link when the provider asks for one.</p>
                  <button type="button" onClick={() => void startInteractive()} disabled={starting} className="cute-button mx-auto mt-3 min-h-11 px-4">
                    {starting ? <Loader2 className="size-4 animate-spin" /> : <LogIn className="size-4" />}
                    {starting ? 'Starting…' : 'Start interactive login'}
                  </button>
                </div>
              ) : (
                <div className="grid gap-3">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="chip" data-tone={session.status === 'completed' ? 'good' : session.status === 'failed' || session.status === 'expired' ? 'bad' : 'accent'}>
                      {session.status === 'completed' ? <CheckCircle2 className="size-3" /> : session.status === 'failed' || session.status === 'expired' ? <XCircle className="size-3" /> : <Loader2 className={cx('size-3', active && 'animate-spin')} />}
                      {statusLabel(session.status)}
                    </span>
                    {session.status === 'completed' && <span className="chip whitespace-normal [overflow-wrap:anywhere]" data-tone="good">Signed in as {signedInLabel ?? 'provider account'}</span>}
                  </div>

                  {active && session.instructions && <p className="rounded-xl bg-accent-soft px-3 py-2 text-[13px] leading-relaxed text-ink-2">{session.instructions}</p>}

                  {active && session.device_code && (
                    <div className="inset flex flex-wrap items-center gap-2 p-3">
                      <span className="eyebrow">Device code</span>
                      <code className="min-w-0 flex-1 rounded-lg bg-surface px-3 py-2 text-center font-mono text-lg font-semibold tracking-[0.16em] text-ink">{session.device_code}</code>
                      <button type="button" onClick={() => void copyValue('device', session.device_code ?? '')} className="outline-button h-9 px-2.5">
                        {copied === 'device' ? <Clipboard className="size-3.5" /> : <Copy className="size-3.5" />}
                        {copied === 'device' ? 'Copied' : 'Copy'}
                      </button>
                    </div>
                  )}

                  {active && session.authorization_url && (
                    <div className="flex flex-wrap gap-2">
                      <button type="button" onClick={() => void openExternalUrl(session.authorization_url ?? '').catch(() => notify('This sign-in link is not a secure HTTPS or loopback URL.', 'error'))} className="cute-button min-h-11 px-4">
                        <ExternalLink className="size-4" /> Open in browser
                      </button>
                      <button type="button" onClick={() => void copyValue('link', session.authorization_url ?? '')} className="outline-button min-h-11 px-3">
                        {copied === 'link' ? <Clipboard className="size-4" /> : <Copy className="size-4" />}
                        {copied === 'link' ? 'Copied link' : 'Copy login link'}
                      </button>
                    </div>
                  )}

                  {active && (session.callback_port || session.oauth_tunnel_session_id) && (
                    <div className="inset flex items-start gap-2 p-3 text-[13px] text-ink-2">
                      <ShieldCheck className={cx('mt-0.5 size-4 shrink-0', session.oauth_tunnel_session_id ? 'text-good' : 'text-warn')} />
                      <span className="min-w-0 break-words">
                        {session.oauth_tunnel_session_id
                          ? <>Loopback relay ready{session.callback_port ? ` for port ${session.callback_port}` : ''}. If this device cannot reach the daemon’s 127.0.0.1 callback, paste the full callback URL below; OpenSUI replays it on the daemon host.</>
                          : <>This provider expects a loopback callback{session.callback_port ? ` on port ${session.callback_port}` : ''}. Paste the full callback URL or manual code below; the daemon validates the relay before completing sign-in.</>}
                      </span>
                    </div>
                  )}

                  {active && (
                    <form onSubmit={(event) => void submitCallback(event)} className="rounded-xl border border-line bg-surface p-3">
                      <p className="mb-2 text-[12.5px] leading-relaxed text-ink-2">
                        Open the link on your phone or another computer, sign in, then paste the code or callback URL here.
                      </p>
                      <label className="field-label">Paste callback URL or manual code
                        <input ref={callbackInputRef} autoComplete="off" spellCheck={false} placeholder="Paste authorization code or https://…/oauth-callback?code=…" className="field font-mono text-[12.5px] pointer-coarse:h-11" />
                      </label>
                      <div className="mt-2 flex flex-wrap items-center gap-2">
                        <button type="submit" disabled={submitting} className="cute-button h-9 px-3">
                          {submitting ? 'Submitting…' : 'Submit sign-in proof'}
                        </button>
                        <span className="hint">The field is cleared immediately; the value is never written to storage or logs.</span>
                      </div>
                    </form>
                  )}

                  {session.error && <div role="alert" className="rounded-xl bg-bad-soft px-3 py-2 text-[13px] leading-relaxed text-bad [overflow-wrap:anywhere]">{session.error}</div>}

                  {canRetry && (
                    <div className="flex flex-wrap items-center gap-2">
                      <button type="button" onClick={() => void startInteractive()} disabled={starting} className="cute-button min-h-11 px-4">
                        {starting ? <Loader2 className="size-4 animate-spin" /> : <RotateCcw className="size-4" />}
                        {starting ? 'Starting…' : 'Try again'}
                      </button>
                      <span className="hint">Starts a fresh sign-in link and code prompt.</span>
                    </div>
                  )}

                  {session.output_tail.length > 0 && (
                    <div>
                      <div className="eyebrow mb-1">Redacted provider output</div>
                      <pre ref={outputRef} className="max-h-36 overflow-auto whitespace-pre-wrap rounded-xl bg-sunken p-3 font-mono text-[11.5px] leading-relaxed text-ink-2 [overflow-wrap:anywhere]">{formatProviderOutputLines(session.output_tail, session.authorization_url, active)}</pre>
                    </div>
                  )}
                </div>
              )}
            </div>
          ) : (
            <form onSubmit={(event) => void submitApiKey(event)} className="mt-4 rounded-xl border border-line bg-surface p-4">
              <label className="field-label">
                <span className="flex items-center gap-1.5"><KeyRound className="size-3.5 text-accent" /> API key <span className="font-normal text-ink-3">write-only vault</span></span>
                <input ref={secretInputRef} type="password" autoComplete="off" spellCheck={false} placeholder="Paste once — OpenSUI never shows it again" className="field font-mono pointer-coarse:h-11" />
              </label>
              {instance.has_api_key && <p className="hint mt-2">A key is already stored. Submitting a new one rotates it; this form cannot read the old value back.</p>}
              <button type="submit" disabled={submitting} className="cute-button mt-3 min-h-11 px-4">
                {submitting ? 'Storing…' : 'Store in vault'}
              </button>
            </form>
          )}
        </div>

        <footer className="flex items-center justify-between gap-2 border-t border-line px-4 py-3">
          <span className="hint min-w-0 flex-1 leading-snug">{submitting ? 'Completing sign-in…' : active ? 'Sign-in is active. Closing cancels it safely.' : terminal ? 'This sign-in session has finished.' : 'Choose a sign-in method above.'}</span>
          <button type="button" onClick={requestClose} disabled={submitting} className="outline-button h-9 px-3">
            {active ? 'Cancel sign-in' : 'Close'}
          </button>
        </footer>
      </div>
    </div>,
    document.body,
  );
}
