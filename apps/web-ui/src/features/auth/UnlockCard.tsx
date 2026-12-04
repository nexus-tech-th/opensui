import { useId, useRef, useState, type FormEvent } from 'react';
import { KeyRound, RefreshCw, ShieldAlert } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { currentRuntimeConfig } from '../../lib/runtime-config';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';

/** Shown when the daemon is up but rejects our credentials. No demo data stands in for it. */
export function UnlockCard() {
  const { state, unlockDaemon, refreshWorkspace } = useWorkspace();
  const inputRef = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const noteId = useId();
  const problemId = useId();
  const withheld = currentRuntimeConfig().tokenWithheld;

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
      <div className="mx-auto flex min-h-full w-full max-w-md flex-col justify-center gap-3 px-4 py-5">
        <EmptyState title="Your daemon is locked" mascot="cozy" mood="NEEDS_YOU">
          On the daemon machine, run <code className="md-inline-code">opensui doctor</code>; it prints the exact{' '}
          <strong>Daemon token file</strong> path. Open that file and paste the token here. The usual file is{' '}
          <code className="md-inline-code">~/.opensui/daemon.token</code> (
          <code className="md-inline-code">%USERPROFILE%\.opensui\daemon.token</code> on Windows); a Linux{' '}
          <code className="md-inline-code">--system</code> service uses{' '}
          <code className="md-inline-code">/var/lib/opensui/daemon.token</code>.
        </EmptyState>
        {withheld && (
          <p role="alert" className="panel-error flex items-start gap-2 px-3 py-2.5 text-[13px] text-ink">
            <ShieldAlert className="mt-0.5 size-4 shrink-0 text-warn" aria-hidden />
            A token is configured, but this connection is not encrypted, so it was not sent. Use HTTPS or a loopback address.
          </p>
        )}
        <form className="card p-4" onSubmit={submit} noValidate>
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
            The pasted token is exchanged once for an HttpOnly session cookie and is never saved in browser storage.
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
      </div>
    </div>
  );
}
