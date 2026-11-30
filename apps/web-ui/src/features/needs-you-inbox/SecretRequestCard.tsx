import { useEffect, useRef, useState } from 'react';
import {
  ArrowUpRight,
  Clock3,
  KeyRound,
  Loader2,
  Lock,
  ShieldCheck,
} from 'lucide-react';
import { api, ApiError } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Agent, SecretRequestDto } from '../../types/protocol';
import { DropletView } from '../../components/sui-droplet-3d';
import { Markdown } from '../../components/ui/Markdown';

function byteLength(text: string): number {
  return new TextEncoder().encode(text).length;
}

/**
 * Fulfillment failures never echo raw server body text — even a long PEM key truncated by an
 * intermediary could otherwise partially survive into UI state or toasts.
 */
function opaqueFulfillError(error: unknown): string {
  const status = error instanceof ApiError ? error.status : 0;
  if (status === 400) return 'The daemon rejected the secret (check minimum length and format).';
  if (status === 401 || status === 403) return 'Daemon session is locked or unauthorized. Unlock and retry.';
  if (status === 404) return 'This secret request no longer exists on the daemon.';
  if (status === 409) return 'This secret request was already fulfilled or cancelled.';
  if (status === 410) return 'This secret request has expired.';
  if (status === 413) return 'The secret exceeds the daemon maximum size limit.';
  if (status === 0) return 'Unable to reach the daemon vault. Check the connection and retry.';
  return `The daemon could not store the secret in the vault (HTTP ${status}).`;
}

/** `secret_ref` may be the serialized vault handle; only the opaque `sec_…` id is a receipt. */
export function secretReceiptId(secretRef: string | null | undefined): string | null {
  if (!secretRef) return null;
  try {
    const parsed = JSON.parse(secretRef) as { id?: unknown };
    if (typeof parsed.id === 'string' && parsed.id.startsWith('sec_')) return parsed.id;
  } catch {
    // Older daemons may store the opaque id directly.
  }
  const match = /sec_[A-Za-z0-9_-]+/.exec(secretRef);
  return match ? match[0] : null;
}

export function expiryCountdown(expiresAt: string | null | undefined, nowMs: number): string | null {
  if (!expiresAt) return null;
  const expiresMs = Date.parse(expiresAt);
  if (!Number.isFinite(expiresMs)) return null;
  const remaining = Math.floor((expiresMs - nowMs) / 1000);
  if (remaining <= 0) return 'expired';
  const hours = Math.floor(remaining / 3600);
  const minutes = Math.floor((remaining % 3600) / 60);
  const seconds = remaining % 60;
  if (hours > 0) return `${hours}h ${minutes}m left`;
  if (minutes > 0) return `${minutes}m ${seconds}s left`;
  return `${seconds}s left`;
}

function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return undefined;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [active]);
  return now;
}

interface SecretRequestCardProps {
  request: SecretRequestDto;
  agent?: Agent;
  onUpdated?: (request: SecretRequestDto) => void;
  onDismiss?: (requestId: string) => void;
}

/**
 * High-trust private secret card. The plaintext value is never copied into React state:
 * the uncontrolled input is read exactly once during submit, cleared immediately, and only the
 * transient local variable crosses the vault API boundary.
 */
export function SecretRequestCard({ request, agent, onUpdated, onDismiss }: SecretRequestCardProps) {
  const { notify, selectThread } = useWorkspace();
  const inputRef = useRef<HTMLInputElement>(null);
  const [tooShort, setTooShort] = useState(false);
  const [busy, setBusy] = useState<'fulfill' | 'cancel' | null>(null);
  const [inlineError, setInlineError] = useState<string | null>(null);
  const [override, setOverride] = useState<SecretRequestDto | null>(null);

  useEffect(() => setOverride(null), [request]);

  const effective = override ?? request;
  const now = useNow(effective.status === 'PENDING' && Boolean(effective.expires_at));
  const countdown = expiryCountdown(effective.expires_at, now);
  const expired = countdown === 'expired';
  const receipt = secretReceiptId(effective.secret_ref);

  const fulfill = async (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const input = inputRef.current;
    if (!input || busy || expired) return;
    const value = input.value;
    input.value = '';
    setInlineError(null);
    setTooShort(false);
    if (byteLength(value.trim()) < 6) {
      setTooShort(true);
      input.focus();
      return;
    }

    setBusy('fulfill');
    try {
      const updated = await api.fulfillSecretRequest(request.id, value);
      setBusy(null);
      setOverride(updated);
      onUpdated?.(updated);
      notify(`Delivered “${request.label}” to the encrypted daemon vault. Only the opaque receipt is visible.`, 'success');
    } catch (error) {
      const message = opaqueFulfillError(error);
      setBusy(null);
      setInlineError(message);
      notify(`Secret was not delivered: ${message}`, 'error');
    }
  };

  const cancel = async () => {
    if (busy) return;
    setInlineError(null);
    setBusy('cancel');
    try {
      const updated = await api.cancelSecretRequest(request.id);
      setBusy(null);
      setOverride(updated);
      onUpdated?.(updated);
      notify(`Cancelled secret request “${request.label}”.`, 'info');
    } catch (error) {
      const status = error instanceof ApiError ? error.status : 0;
      const message = status === 401 || status === 403
        ? 'Daemon session is locked or unauthorized. Unlock and retry.'
        : status === 404
          ? 'This secret request no longer exists on the daemon.'
          : status === 409
            ? 'This secret request was already fulfilled or cancelled.'
            : status === 410
              ? 'This secret request has expired.'
              : status === 0
                ? 'Unable to reach the daemon vault. Check the connection and retry.'
                : `The daemon could not cancel the secret request (HTTP ${status}).`;
      setBusy(null);
      setInlineError(message);
      notify(`Could not cancel the secret request: ${message}`, 'error');
    }
  };

  return (
    <article className="card inbox-card overflow-hidden p-3.5 md:p-4" aria-label={`Private secret request ${effective.label}`} data-secret-request-id={effective.id} data-inbox-card={`secret:${effective.id}`} tabIndex={-1}>
      <div className="flex items-start gap-3">
        {agent ? (
          <div className="relative size-11 shrink-0">
            <DropletView size="sm" config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} secret request`} />
          </div>
        ) : (
          <div className="chip grid size-11 shrink-0 place-items-center rounded-[12px]! p-0!" data-tone="warn">
            <KeyRound className="size-5" />
          </div>
        )}
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className="chip" data-tone="warn"><Lock className="size-3" /> private secret</span>
            {countdown && effective.status === 'PENDING' && (
              <span className="chip tabular-nums" data-tone={expired ? 'bad' : 'accent'}>
                <Clock3 className="size-3" /> {countdown}
              </span>
            )}
            <span className="text-xs text-ink-3">{agent ? `${agent.name} · ` : ''}{timeAgo(effective.created_at)}</span>
          </div>
          <h3 className="mt-1.5 text-[15px] leading-snug font-semibold tracking-[-0.005em] break-words text-ink">{effective.label}</h3>
          <Markdown variant="chat" source={effective.reason} className="mt-1 text-[13.5px] text-ink-2" />
        </div>
      </div>

      <p className="mt-3 flex items-start gap-1.5 rounded-xl bg-good-soft px-3 py-2 text-xs font-medium text-good">
        <ShieldCheck className="mt-0.5 size-3.5 shrink-0" />
        Write-only delivery to the encrypted daemon vault — never shown back, stored in SQLite, transcripts, or browser storage.
      </p>

      {effective.status === 'FULFILLED' ? (
        <div className="mt-3 rounded-xl border border-line bg-sunken p-3" role="status">
          <div className="flex flex-wrap items-start gap-2">
            <ShieldCheck className="mt-0.5 size-4 shrink-0 text-good" />
            <div className="min-w-0 flex-1 text-[13px] break-words text-ink-2">
              <b className="font-semibold text-ink">Delivered to the vault.</b>{' '}
              {receipt ? (
                <>Receipt <code className="font-mono text-[12px] break-all text-ink">{receipt}</code>. Plaintext is not shown or stored here.</>
              ) : (
                'The daemon confirmed delivery without exposing plaintext.'
              )}
            </div>
            {onDismiss && (
              <button type="button" onClick={() => onDismiss(effective.id)} className="outline-button min-h-11 px-3">
                Dismiss receipt
              </button>
            )}
          </div>
        </div>
      ) : effective.status !== 'PENDING' ? (
        <div className="mt-3 rounded-xl border border-line bg-sunken p-3" role="status">
          <div className="text-[13px] text-ink-2">
            <b className="font-semibold text-ink">Request {effective.status.toLowerCase()}.</b> Nothing is waiting on you for this secret.
          </div>
        </div>
      ) : (
        <>
          <form className="mt-3 flex flex-col gap-2 sm:flex-row" onSubmit={(event) => void fulfill(event)}>
            <div className="relative min-w-0 flex-1">
              <label htmlFor={`secret-value-${effective.id}`} className="sr-only">Secret value for {effective.label}</label>
              <Lock className="absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-ink-3" aria-hidden />
              <input
                id={`secret-value-${effective.id}`}
                ref={inputRef}
                type="password"
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                data-1p-ignore="true"
                data-lpignore="true"
                disabled={busy !== null || expired}
                placeholder="Write-only secret — paste once"
                aria-describedby={`secret-help-${effective.id}`}
                className="field min-h-11 pl-9!"
              />
            </div>
            <div className="flex gap-2 max-sm:flex-col sm:items-center">
              <button type="submit" disabled={busy !== null || expired} className="cute-button min-h-11 justify-center">
                {busy === 'fulfill' ? <Loader2 className="size-4 animate-spin" /> : <ShieldCheck className="size-4" />}
                {busy === 'fulfill' ? 'Delivering…' : 'Deliver to vault'}
              </button>
              <button type="button" disabled={busy !== null} onClick={() => void cancel()} className="outline-button min-h-11 justify-center" data-tone="bad">
                {busy === 'cancel' ? <Loader2 className="size-4 animate-spin" /> : null}
                {busy === 'cancel' ? 'Declining…' : 'Decline request'}
              </button>
            </div>
          </form>
          <div id={`secret-help-${effective.id}`} className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-ink-3">
            <span>Minimum 6 non-whitespace bytes. Write-only input: this page cannot show the value back, and clears it before the network call finishes.</span>
            {expired && <span className="font-medium text-bad">This request expired; ask the agent to request it again.</span>}
          </div>
          {tooShort && (
            <p role="alert" className="mt-2 rounded-lg bg-warn-soft px-2.5 py-2 text-xs font-medium text-warn">
              Secrets must be at least 6 non-whitespace bytes so the daemon can redact them safely. Nothing was sent.
            </p>
          )}
        </>
      )}

      {inlineError && (
        <p role="alert" className="mt-2 rounded-lg bg-bad-soft px-2.5 py-2 text-xs font-medium break-words text-bad">
          {inlineError}
        </p>
      )}

      <div className="mt-3 flex flex-wrap items-center gap-2">
        {effective.thread_id && (
          <button type="button" onClick={() => selectThread(effective.thread_id)} className="ghost-button min-h-11 px-2 font-normal text-ink-3 max-sm:w-full max-sm:justify-start">
            Open thread
            <ArrowUpRight className="size-3.5" />
          </button>
        )}
        <span className={cx('hint min-w-0 flex-1 break-words', busy && 'opacity-70')}>Never paste this secret into chat; the agent receives only an opaque vault reference.</span>
      </div>
    </article>
  );
}
