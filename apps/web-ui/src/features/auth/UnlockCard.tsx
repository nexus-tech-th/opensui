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
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-lg pt-4">
        <EmptyState title="Your daemon is locked" mascot="cozy" mood="NEEDS_YOU">
          Open OpenSUI from the address that <code className="md-inline-code">opensui serve</code> prints to sign in automatically,
          or paste the token from the <code className="md-inline-code">daemon.token</code> file in its data directory.
        </EmptyState>
        {withheld && (
          <p role="alert" className="mt-3 rounded-2xl bg-amber-50 px-3 py-2 text-xs font-black text-amber-800">
            A token is configured, but this connection is not encrypted, so it was not sent. Use HTTPS or a loopback address.
          </p>
        )}
        <form
          className="soft-card mt-3 rounded-3xl p-4"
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
          <label className="block text-xs font-black text-slate-600">
            Daemon access token
            <input ref={inputRef} type="password" autoComplete="off" spellCheck={false} className="mt-1 w-full rounded-2xl border border-sky-100 bg-white px-3 py-2.5 font-mono text-sm" />
          </label>
          <label className="mt-3 flex items-start gap-2 text-xs font-bold text-slate-600">
            <input type="checkbox" checked={remember} onChange={(event) => setRemember(event.target.checked)} className="mt-0.5 size-4 accent-sky-500" />
            <span>Remember on this device. The token is saved in this browser’s storage.</span>
          </label>
          <div className="mt-3 flex flex-wrap gap-2">
            <button type="submit" disabled={busy} className="cute-button flex items-center gap-1.5 rounded-full px-4 py-2 text-xs font-black">
              <KeyRound className="size-4" /> {busy ? 'Checking…' : 'Unlock'}
            </button>
            <button type="button" disabled={state.refreshing} onClick={() => void refreshWorkspace()} className="icon-button h-9 rounded-full px-3 text-xs font-black">
              <RefreshCw className="mr-1 size-4" /> Try again
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
