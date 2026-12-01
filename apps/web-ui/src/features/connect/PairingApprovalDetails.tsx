import { useEffect, useState } from 'react';
import { ShieldAlert, Timer } from 'lucide-react';
import {
  formatMinuteSeconds,
  isLegacyPairingApprovalItem,
  PAIRING_APPROVE_CHOICE,
  PAIRING_REJECT_CHOICE,
  pairingApprovalSecondsLeft,
  KNOWN_PAIRING_SCOPES,
  pairingContext,
  parsePairingApprovalSummary,
} from '../../lib/pairing';
import { useWorkspace } from '../../state/workspace';
import type { AttentionItem } from '../../types/protocol';

function safeIdFragment(value: string): string {
  return value.replace(/[^A-Za-z0-9_-]+/g, '-');
}

/**
 * Structured pairing approvals render machine-readable daemon context as ordinary text. Legacy
 * rows are plain text only; their sentence is never a trusted container for the SAS or device id.
 */
export function PairingApprovalDetails({ item }: { item: AttentionItem }) {
  const { state, resolveAttention } = useWorkspace();
  const [now, setNow] = useState(() => Date.now());
  const busy = Boolean(state.busy[`attention:${item.id}`]);
  const secondsLeft = pairingApprovalSecondsLeft(item, now);
  const expired = secondsLeft <= 0;
  const guardId = `pairing-approval-guard-${safeIdFragment(item.id)}`;
  const context = pairingContext(item);
  const legacy = isLegacyPairingApprovalItem(item);
  const legacyParsed = legacy ? parsePairingApprovalSummary(item.summary) : null;
  const malformedLegacy = legacy && !legacyParsed;

  useEffect(() => {
    if (expired) return;
    const timer = window.setInterval(() => setNow(Date.now()), 500);
    return () => window.clearInterval(timer);
  }, [expired]);

  return (
    <div className="pairing-approval-details" data-pairing-approval-details={item.id}>
      {context ? (
        <div className="mt-1 grid gap-2 text-[13.5px] text-ink-2">
          <p className="leading-relaxed">
            The phone requests pairing access.
          </p>
          <dl className="grid gap-1.5 text-xs">
            <div className="flex flex-wrap gap-x-2 gap-y-1"><dt className="font-semibold text-ink-3">Name the phone reports</dt><dd className="break-all">{context.device_label}</dd></div>
            <div className="flex flex-wrap gap-x-2 gap-y-1"><dt className="font-semibold text-ink-3">Device id</dt><dd className="font-mono break-all">{context.device_id}</dd></div>
            {context.platform && <div className="flex flex-wrap gap-x-2 gap-y-1"><dt className="font-semibold text-ink-3">Platform</dt><dd>{context.platform}</dd></div>}
            <div className="flex flex-wrap gap-x-2 gap-y-1"><dt className="font-semibold text-ink-3">Scopes</dt><dd>{context.requested_scopes.filter((scope) => KNOWN_PAIRING_SCOPES.has(scope)).join(', ') || 'No recognized scopes'}</dd></div>
          </dl>
          <div className="rounded-xl border border-line bg-sunken px-3 py-2.5">
            <div className="eyebrow">Safety code from OpenSUI</div>
            <div className="mt-1 font-mono text-lg font-semibold tracking-[0.08em] break-all text-ink" data-testid="pairing-sas">{context.sas}</div>
          </div>
        </div>
      ) : (
        <>
          <p className="mt-1 text-[13.5px] leading-relaxed whitespace-pre-wrap text-ink-2">{item.summary}</p>
          {malformedLegacy && (
            <p className="mt-2 rounded-xl bg-bad-soft px-3 py-2 text-xs font-medium text-bad">
              The details of this request look malformed. Reject it unless you started this pairing.
            </p>
          )}
        </>
      )}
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
            About {formatMinuteSeconds(secondsLeft)} left
          </div>
          <div className="mt-3 flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={busy}
              aria-describedby={guardId}
              onClick={() => void resolveAttention(item, PAIRING_APPROVE_CHOICE)}
              className="outline-button min-h-11 max-w-full max-sm:w-full max-sm:justify-center whitespace-normal"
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
