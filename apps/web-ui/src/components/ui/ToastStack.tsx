import { useEffect, useRef } from 'react';
import { CheckCircle2, CircleAlert, Info, X } from 'lucide-react';
import { cx } from '../../lib/utils';
import { useWorkspace, type Notice } from '../../state/workspace';
import { useDropletOccluder } from '../sui-droplet-3d';

const AUTO_DISMISS_MS = 5_200;

function Toast({ notice }: { notice: Notice }) {
  const { dismissNotice } = useWorkspace();
  const ref = useRef<HTMLDivElement>(null);
  useDropletOccluder(ref);

  useEffect(() => {
    // Failures stay until the viewer has seen them.
    if (notice.tone === 'error') return;
    const timer = window.setTimeout(() => dismissNotice(notice.id), AUTO_DISMISS_MS);
    return () => window.clearTimeout(timer);
  }, [notice.id, notice.tone, dismissNotice]);

  const Icon = notice.tone === 'error' ? CircleAlert : notice.tone === 'success' ? CheckCircle2 : Info;
  return (
    <div
      ref={ref}
      role={notice.tone === 'error' ? 'alert' : 'status'}
      data-tone={notice.tone}
      className="toast pointer-events-auto flex items-start gap-2.5 py-2.5 pr-2 pl-3 text-[13px] leading-snug text-ink"
    >
      <Icon
        aria-hidden
        className={cx(
          'mt-0.5 size-4 shrink-0',
          notice.tone === 'error' ? 'text-bad' : notice.tone === 'success' ? 'text-good' : 'text-accent',
        )}
      />
      <span className="min-w-0 flex-1 break-words">{notice.message}</span>
      <button type="button" onClick={() => dismissNotice(notice.id)} className="ghost-button -mt-0.5 size-6 shrink-0" aria-label="Dismiss notification">
        <X className="size-3.5" />
      </button>
    </div>
  );
}

export function ToastStack() {
  const { state } = useWorkspace();
  return (
    <div className="pointer-events-none fixed right-3 bottom-[calc(4.5rem+env(safe-area-inset-bottom))] z-[58] flex w-[min(23rem,calc(100vw-1.5rem))] flex-col gap-2 md:right-5 md:bottom-5">
      {state.notices.map((notice) => (
        <Toast key={notice.id} notice={notice} />
      ))}
    </div>
  );
}
