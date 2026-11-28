import { useRef, useState } from 'react';
import { KeyRound, RefreshCw } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { currentRuntimeConfig } from '../../lib/runtime-config';
import { useWorkspace } from '../../state/workspace';

/** Shown when the daemon is up but rejects our credentials. No demo data stands in for it. */
export function UnlockCard() {
  const { state, unlockDaemon, refreshWorkspace } = useWorkspace();
  const inputRef = useRef<HTMLInputElement>(null);
  const [remember, setRemember] = useState(false);
  const [busy, setBusy] = useState(false);
  const withheld = currentRuntimeConfig().tokenWithheld;

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-4 md:p-6">
      <div className="mx-auto flex max-w-md flex-col gap-3 pt-4">
        <EmptyState title="Your daemon is locked" mascot="cozy" mood="NEEDS_YOU">
          Open OpenSUI from the address that <code className="md-inline-code">opensui serve</code> prints to sign in automatically,
          or paste the token from the <code className="md-inline-code">daemon.token</code> file in its data directory.
        </EmptyState>
        {withheld && (
          <p role="alert" className="rounded-lg bg-warn-soft px-3 py-2 text-xs text-warn">
            A token is configured, but this connection is not encrypted, so it was not sent. Use HTTPS or a loopback address.
          </p>
        )}
        <form
          className="card p-4"
          onSubmit={(event) => {
            event.preventDefault();
            const input = inputRef.current;
            if (!input?.value.trim()) return;
            const token = input.value;
            input.value = '';
            setBusy(true);
            void unlockDaemon(token, remember).finally(() => setBusy(false));
          }}
        >
          <label className="field-label">
            Daemon access token
            <input ref={inputRef} type="password" autoComplete="off" spellCheck={false} className="field font-mono" />
          </label>
          <label className="mt-3 flex items-start gap-2 text-xs text-ink-2">
            <input type="checkbox" checked={remember} onChange={(event) => setRemember(event.target.checked)} className="mt-0.5 size-4 accent-sky-600" />
            <span>Remember on this device. The token is saved in this browser’s storage.</span>
          </label>
          <div className="mt-4 flex flex-wrap gap-2">
            <button type="submit" disabled={busy} className="cute-button h-9 px-4">
              <KeyRound className="size-4" /> {busy ? 'Checking…' : 'Unlock'}
            </button>
            <button type="button" disabled={state.refreshing} onClick={() => void refreshWorkspace()} className="outline-button h-9">
              <RefreshCw className="size-4" /> Try again
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
