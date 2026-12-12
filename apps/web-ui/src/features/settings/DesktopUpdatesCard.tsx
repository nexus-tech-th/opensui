import { useCallback, useEffect, useState } from 'react';
import { ArrowDownToLine, CircleCheck, RefreshCw, ShieldCheck } from 'lucide-react';
import { invokeTauri, isTauriRuntime, listenTauri } from '../../lib/tauri';

const problems = {
  feed: 'The release information doesn’t match this desktop build. Check again later.',
  network: 'Couldn’t reach the release server. Check your connection and try again.',
  too_large: 'This release exceeded the download limit. Check again later.',
  signature: 'The signature or version could not be verified. Nothing was installed.',
  active: 'Your droplets are busy. Finish active threads and pause missions before trying again.',
  daemon: 'Couldn’t confirm that the local daemon is idle. Check its connection and try again.',
  ssh: 'Finish SSH setup and disconnect desktop SSH tunnels before trying again.',
  install: 'Installation didn’t finish. Check disk space and app permissions, then try again.',
  worker: 'The update was interrupted. Try again.',
};

type Status = {
  current: string;
  version: string | null;
  phase: 'disabled' | 'idle' | 'checking' | 'current' | 'available' | 'downloading' | 'verifying' | 'ready' | 'installing' | 'installed' | 'restarting';
  problem: keyof typeof problems | null;
  revision: number;
  downloaded: number;
  total: number | null;
  windows: boolean;
};

type Action = 'check' | 'download' | 'install' | 'restart' | 'dismiss';

function message({ phase, version, windows }: Status) {
  switch (phase) {
    case 'disabled': return 'In-app updates are unavailable for this build. Use your original installation method to update.';
    case 'idle': return 'Check for a new release whenever you’re ready.';
    case 'checking': return 'Looking for a new desktop release…';
    case 'current': return 'You’re up to date.';
    case 'available': return `OpenSUI ${version} is available. Download it now and choose when to install.`;
    case 'downloading': return `Downloading OpenSUI ${version}…`;
    case 'verifying': return 'Verifying the package signature and release version…';
    case 'ready': return windows
      ? `OpenSUI ${version} is verified. Save your work. The installer will close OpenSUI, stop its local sidecar and reopen the app.`
      : `OpenSUI ${version} is verified. You can restart later.`;
    case 'installing': return 'Installing the update. Keep OpenSUI open and follow any system prompts.';
    case 'installed': return `OpenSUI ${version} is installed. Save your work before restarting. Restarting also restarts the app’s local sidecar.`;
    case 'restarting': return 'Restarting OpenSUI…';
  }
}

function UpdatePanel() {
  const [status, setStatus] = useState<Status>();
  const [disconnected, setDisconnected] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [pending, setPending] = useState(false);

  const accept = useCallback((next: Status) => {
    // A completion event can overtake the command response.
    setStatus((old) => !old || old.revision < next.revision ? next : old);
  }, []);

  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    // Subscribe before reading local state so re-opening Settings mid-download
    // recovers the current session. Neither operation checks the network.
    void listenTauri('opensui:desktop-update', (payload) => accept(payload as Status))
      .then(async (unlisten) => {
        if (disposed) return unlisten();
        stop = unlisten;
        const next = await invokeTauri<Status>('desktop_update', { request: { action: 'status' } });
        if (!disposed) {
          accept(next);
          setDisconnected(false);
        }
      })
      .catch(() => { if (!disposed) setDisconnected(true); });
    return () => { disposed = true; stop?.(); };
  }, [accept, attempt]);

  async function act(action: Action) {
    if (pending || !status) return;
    setPending(true);
    try {
      const request = action === 'check' ? { action } : { action, version: status.version };
      accept(await invokeTauri<Status>('desktop_update', { request }));
    } catch {
      setDisconnected(true);
    } finally {
      setPending(false);
    }
  }

  const phase = status?.phase;
  const verified = phase === 'ready' || phase === 'installed';
  const size = (bytes: number) => (bytes / 1048576).toFixed(1);
  return (
    <section id="desktop-updates" aria-labelledby="desktop-updates-heading" className="card min-w-0 p-4 lg:col-span-2">
      <div className="flex flex-wrap items-center gap-2">
        <h2 id="desktop-updates-heading" className="section-title flex items-center gap-2">
          {verified ? <ShieldCheck className="size-4 text-good" /> : <RefreshCw className="size-4 text-ink-3" />}
          Desktop updates
        </h2>
        {status && <span className="chip">Running {status.current}</span>}
      </div>
      {disconnected ? (
        <>
          <p className="mt-2 text-[13px] text-warn" role="alert">Couldn’t read the desktop update status.</p>
          <button type="button" className="outline-button btn-md mt-3" onClick={() => setAttempt(attempt + 1)}>Reload status</button>
        </>
      ) : status && (
        <>
          <p className="mt-2 text-[13px] text-ink-2" role="status">{message(status)}</p>
          {phase === 'downloading' && (
            <div className="mt-2 flex items-center gap-3">
              <progress className="h-2 min-w-0 flex-1 accent-[var(--primary)]" aria-label="Download progress"
                value={status.total ? status.downloaded : undefined} max={status.total || undefined} />
              <span className="hint tabular-nums">{size(status.downloaded)}{status.total ? ` / ${size(status.total)}` : ''} MiB</span>
            </div>
          )}
          {status.problem && <p className="mt-2 text-[13px] text-warn" role="alert">{problems[status.problem]}</p>}
          <div className="mt-3 flex flex-wrap items-center gap-2 empty:hidden">
            {(phase === 'idle' || phase === 'current') && (
              <button type="button" className="outline-button btn-md" disabled={pending} onClick={() => void act('check')}>Check for updates</button>
            )}
            {phase === 'available' && (
              <button type="button" className="cute-button btn-md" disabled={pending} onClick={() => void act('download')}>
                <ArrowDownToLine className="size-4" /> Download update
              </button>
            )}
            {phase === 'ready' && (
              <button type="button" className="cute-button btn-md" disabled={pending} onClick={() => void act('install')}>
                <CircleCheck className="size-4" /> {status.windows ? 'Install and restart' : 'Install update'}
              </button>
            )}
            {(phase === 'available' || phase === 'ready') && (
              <button type="button" className="ghost-button btn-md" disabled={pending} onClick={() => void act('dismiss')}>
                {phase === 'available' ? 'Not now' : 'Discard download'}
              </button>
            )}
            {phase === 'installed' && (
              <button type="button" className="cute-button btn-md" disabled={pending} onClick={() => void act('restart')}>Restart now</button>
            )}
          </div>
        </>
      )}
    </section>
  );
}

export function DesktopUpdatesCard() {
  return isTauriRuntime() ? <UpdatePanel /> : null;
}
