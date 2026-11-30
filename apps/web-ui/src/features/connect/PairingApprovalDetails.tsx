import { useEffect, useState } from 'react';
import { ShieldAlert, Timer } from 'lucide-react';
import { Markdown } from '../../components/ui/Markdown';
import {
  formatMinuteSeconds,
  PAIRING_APPROVE_CHOICE,
  PAIRING_REJECT_CHOICE,
  pairingApprovalSecondsLeft,
} from '../../lib/pairing';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { AttentionItem } from '../../types/protocol';

function safeIdFragment(value: string): string {
  return value.replace(/[^A-Za-z0-9_-]+/g, '-');
}

/**
 * Shared body for remote-device pairing approvals. It renders only the daemon's summary and sends
 * the exact attention choice bytes; it never derives or re-computes a safety code client-side.
 */
export function PairingApprovalDetails({ item }: { item: AttentionItem }) {
  const { state, resolveAttention } = useWorkspace();
  const [now, setNow] = useState(() => Date.now());
  const busy = Boolean(state.busy[`attention:${item.id}`]);
  const secondsLeft = pairingApprovalSecondsLeft(item, now);
  const expired = secondsLeft <= 0;
  const guardId = `pairing-approval-guard-${safeIdFragment(item.id)}`;

  useEffect(() => {
    if (expired) return;
    const timer = window.setInterval(() => setNow(Date.now()), 500);
    return () => window.clearInterval(timer);
  }, [expired]);

  return (
    <div className="pairing-approval-details" data-pairing-approval-details={item.id}>
      <Markdown variant="chat" source={item.summary} className="mt-1 text-[13.5px] text-ink-2" />
      <p id={guardId} className="mt-2 flex items-start gap-1.5 rounded-xl bg-warn-soft px-3 py-2 text-xs font-medium text-warn">
        <ShieldAlert className="mt-0.5 size-3.5 shrink-0" aria-hidden />
        Approve only if the code on your phone matches exactly
      </p>
      {expired ? (
        <div className="mt-3 rounded-xl border border-line bg-sunken p-3" data-pairing-approval-expired="true">
          <p className="text-xs leading-relaxed text-ink-2">
            The daemon stopped waiting and rejected this pairing; start a new session to try again
          </p>
          <div className="mt-2.5 flex flex-wrap gap-2">
            <button
              type="button"
              disabled={busy}
              onClick={() => void resolveAttention(item, PAIRING_REJECT_CHOICE)}
              className="outline-button min-h-11 max-sm:w-full max-sm:justify-center"
            >
              Dismiss
            </button>
          </div>
        </div>
      ) : (
        <>
          <div className="mt-2 flex items-center gap-1.5 text-xs font-medium text-warn tabular-nums">
            <Timer className="size-3.5" aria-hidden />
            Approval window closes in {formatMinuteSeconds(secondsLeft)}
          </div>
          <div className="mt-3 flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={busy}
              aria-describedby={guardId}
              onClick={() => void resolveAttention(item, PAIRING_APPROVE_CHOICE)}
              className={cx('outline-button min-h-11 max-w-full max-sm:w-full max-sm:justify-center whitespace-normal')}
              data-tone="warn"
            >
              Approve pairing
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() => void resolveAttention(item, PAIRING_REJECT_CHOICE)}
              className="outline-button min-h-11 max-w-full max-sm:w-full max-sm:justify-center whitespace-normal"
              data-tone="bad"
            >
              Reject pairing
            </button>
          </div>
        </>
      )}
    </div>
  );
}
