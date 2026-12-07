import { useEffect, useId, useRef, useState, type FormEvent } from 'react';
import { Check, ChevronDown, Copy, KeyRound, RefreshCw, ShieldAlert } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { copyText } from '../../lib/clipboard';
import { currentRuntimeConfig } from '../../lib/runtime-config';
import { useSignInLinkProblem } from '../../lib/sign-in-link';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';

/** Shown when the daemon is up but rejects our credentials. No demo data stands in for it. */
export function UnlockCard() {
  const { state, unlockDaemon, refreshWorkspace } = useWorkspace();
  const inputRef = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [tokenOpen, setTokenOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const noteId = useId();
  const problemId = useId();
  const withheld = currentRuntimeConfig().tokenWithheld;
  const signInProblem = useSignInLinkProblem();

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1400);
    return () => window.clearTimeout(timer);
  }, [copied]);

  useEffect(() => {
    if (tokenOpen) inputRef.current?.focus();
  }, [tokenOpen]);

  const copyLinkCommand = () => {
    void copyText('opensui link').then((ok) => {
      if (ok) setCopied(true);
    });
  };

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const input = inputRef.current;
    if (!input || busy) return;
    if (!input.value.trim()) {
      setProblem('Paste your daemon token first.');
      input.focus();
      return;
    }
    // The token leaves the field before anything else happens, so it never lingers on screen.
    const token = input.value;
    input.value = '';
    setProblem(null);
    setBusy(true);
    void unlockDaemon(token, false)
      .then((unlocked) => {
        if (unlocked) return;
        setProblem('That didn’t unlock the daemon. Check the token, then paste it again.');
        inputRef.current?.focus();
      })
      .finally(() => setBusy(false));
  };

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto">
      {/* Centred when there is room; scrolls from the top when a short window cannot hold it. */}
      <div className="mx-auto flex min-h-full w-full max-w-md flex-col justify-center gap-3 px-4 py-4">
        <EmptyState title="Sign in to OpenSUI" mascot="cozy" mood="NEEDS_YOU" className="px-4 py-5">
          <div className="grid justify-items-center gap-2.5">
            {signInProblem === 'link_expired' && (
              <p role="alert" className="panel-error w-full px-3 py-2 text-[13px] font-medium text-ink">
                That sign-in link has expired or was already used. Run <code className="md-inline-code">opensui link</code> again for a fresh one.
              </p>
            )}
            <p>On the computer running OpenSUI, run</p>
            <div className="flex max-w-full flex-wrap items-center justify-center gap-2">
              <code className="rounded-lg border border-accent-line bg-accent-soft px-2.5 py-1.5 font-mono text-[13px] font-semibold text-accent">opensui link</code>
              <button type="button" onClick={copyLinkCommand} className="outline-button h-8 px-2.5 text-xs" aria-label="Copy opensui link command">
                {copied ? <Check className="size-3.5 text-good" aria-hidden /> : <Copy className="size-3.5" aria-hidden />}
                {copied ? 'Copied' : 'Copy'}
              </button>
            </div>
            <p>and open the link it prints. You’ll be signed in right away.</p>
            <p className="text-xs text-ink-3">Signed in on another device? Open <strong className="font-semibold text-ink-2">Connect → Open on another device</strong> there and scan the code.</p>
          </div>
        </EmptyState>

        {withheld && (
          <p role="alert" className="panel-error flex items-start gap-2 px-3 py-2.5 text-[13px] text-ink">
            <ShieldAlert className="mt-0.5 size-4 shrink-0 text-warn" aria-hidden />
            A token is configured, but this connection is not encrypted, so it was not sent. Use HTTPS, Tailscale, or a loopback address.
          </p>
        )}

        <section className="card p-3.5">
          <button
            type="button"
            aria-expanded={tokenOpen}
            aria-controls="token-sign-in-panel"
            onClick={() => setTokenOpen((open) => !open)}
            className="ghost-button min-h-9 w-full justify-between px-2 text-[13px] text-ink-2"
          >
            <span>Use an access token instead</span>
            <ChevronDown className={cx('size-4 transition-transform', tokenOpen && 'rotate-180')} aria-hidden />
          </button>
          {tokenOpen && (
            <form id="token-sign-in-panel" className="mt-3 border-t border-line pt-3" onSubmit={submit} noValidate>
              <label className="field-label">
                Daemon access token
                <input
                  ref={inputRef}
                  type="password"
                  name="daemon-token"
                  autoComplete="off"
                  autoCapitalize="none"
                  autoCorrect="off"
                  spellCheck={false}
                  aria-invalid={problem ? true : undefined}
                  aria-describedby={problem ? `${problemId} ${noteId}` : noteId}
                  onChange={() => problem && setProblem(null)}
                  className="field font-mono"
                />
              </label>
              {problem && <p id={problemId} role="alert" className="mt-2 text-xs font-medium text-bad">{problem}</p>}
              <p id={noteId} className="hint mt-2.5">
                The pasted token is exchanged once for an HttpOnly session cookie and is never saved in browser storage. A Linux{' '}
                <code className="md-inline-code">--system</code> service keeps it in <code className="md-inline-code">/var/lib/opensui/daemon.token</code> (read it with sudo).
              </p>
              <div className="mt-4 flex flex-wrap gap-2">
                <button type="submit" disabled={busy} aria-busy={busy} className="cute-button h-9 flex-1 px-4">
                  <KeyRound className="size-4" aria-hidden /> {busy ? 'Unlocking…' : 'Unlock'}
                </button>
                <button type="button" disabled={state.refreshing} aria-busy={state.refreshing} onClick={() => void refreshWorkspace()} className="outline-button h-9">
                  <RefreshCw className={cx('size-4', state.refreshing && 'animate-spin')} aria-hidden /> Try again
                </button>
              </div>
            </form>
          )}
        </section>
      </div>
    </div>
  );
}
