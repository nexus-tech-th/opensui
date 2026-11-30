import { useEffect, useRef, useState } from 'react';
import { CheckCircle2, CircleAlert, Info, X } from 'lucide-react';
import { cx } from '../../lib/utils';
import { useWorkspace, type Notice } from '../../state/workspace';
import { useDropletOccluder } from '../sui-droplet-3d';

const AUTO_DISMISS_MS = 5_200;

const TONES = {
  success: { icon: CheckCircle2, className: 'bg-good-soft text-good' },
  info: { icon: Info, className: 'bg-accent-soft text-accent' },
  error: { icon: CircleAlert, className: 'bg-bad-soft text-bad' },
} as const;

function Toast({ notice }: { notice: Notice }) {
  const { dismissNotice } = useWorkspace();
  const ref = useRef<HTMLDivElement>(null);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const held = hovered || focused;
  useDropletOccluder(ref);

  useEffect(() => {
    // Failures stay until the viewer has seen them. Nothing vanishes while it is being read or used.
    if (notice.tone === 'error' || held) return;
    const timer = window.setTimeout(() => dismissNotice(notice.id), AUTO_DISMISS_MS);
    return () => window.clearTimeout(timer);
  }, [notice.id, notice.tone, held, dismissNotice]);

  const { icon: Icon, className: iconTone } = TONES[notice.tone];
  return (
    <div
      ref={ref}
      role={notice.tone === 'error' ? 'alert' : 'status'}
      data-tone={notice.tone}
      onPointerEnter={(event) => event.pointerType === 'mouse' && setHovered(true)}
      onPointerLeave={() => setHovered(false)}
      onFocus={() => setFocused(true)}
      onBlur={(event) => !event.currentTarget.contains(event.relatedTarget as Node | null) && setFocused(false)}
      className="toast pointer-events-auto flex items-center gap-2.5 py-2 pr-1.5 pl-2.5 text-[13px] leading-snug text-ink"
    >
      <span className={cx('grid size-6 shrink-0 place-items-center rounded-full', iconTone)}>
        <Icon aria-hidden className="size-3.5" />
      </span>
      <span className="chat-scroll max-h-28 min-w-0 flex-1 overflow-y-auto py-0.5 [overflow-wrap:anywhere]">{notice.message}</span>
      <button type="button" onClick={() => dismissNotice(notice.id)} className="ghost-button size-7 shrink-0 self-start pointer-coarse:-my-1 pointer-coarse:self-center" aria-label="Dismiss notification">
        <X className="size-3.5" />
      </button>
    </div>
  );
}

export function ToastStack() {
  const { state } = useWorkspace();
  // In a chat (and over the Studio dialog) the bottom edge holds the composer and the primary
  // actions, so notices drop in under the header. Everywhere else they rise above the phone tab bar.
  const fromTop = state.studioOpen || state.activeView === 'home';
  return (
    <section
      aria-label="Notifications"
      data-placement={fromTop ? 'top' : 'bottom'}
      className={cx(
        'pointer-events-none fixed right-3 z-[58] flex w-[min(23rem,calc(100vw-1.5rem))] flex-col gap-2 md:right-5',
        fromTop
          ? 'top-[calc(6.5rem+env(safe-area-inset-top))]'
          : 'bottom-[calc(4.5rem+env(safe-area-inset-bottom))] md:bottom-[calc(1.25rem+env(safe-area-inset-bottom))]',
      )}
    >
      {state.notices.map((notice) => (
        <Toast key={notice.id} notice={notice} />
      ))}
    </section>
  );
}
