import { useEffect, useId, useRef, useState } from 'react';
import { Check, CircleAlert, Loader2 } from 'lucide-react';
import { useWorkspace } from '../../state/workspace';
import type { ForgePrSummaryDto, ForgeReviewDecision } from '../../types/protocol';

function failingChecks(checksState: string): boolean {
  const normalized = checksState.toLowerCase();
  return normalized.includes('fail') || normalized.includes('error');
}

function passingChecks(checksState: string): boolean {
  const normalized = checksState.toLowerCase();
  return normalized.includes('pass') || normalized.includes('success');
}

function highRisk(riskLevel: string): boolean {
  const normalized = riskLevel.toLowerCase();
  return normalized.includes('high') || normalized.includes('critical');
}

/** The approve button is one tap, but it must never silently flatten away unsafe review context. */
export function reviewDecisionCaution(pr: ForgePrSummaryDto): { message: string; tone: 'bad' | 'warn' } | null {
  const failing = failingChecks(pr.checks_state);
  const high = highRisk(pr.risk_level);
  if (high && failing) {
    return { message: 'High risk and checks are failing — approval does not make this safe to merge.', tone: 'bad' };
  }
  if (failing) {
    return { message: 'Checks are failing — approval does not make this safe to merge.', tone: 'bad' };
  }
  if (high) {
    return { message: 'High risk — read the risk notes and evidence before approving.', tone: 'warn' };
  }
  if (!passingChecks(pr.checks_state)) {
    return { message: 'Checks are not confirmed passing — verify them before approving.', tone: 'warn' };
  }
  return null;
}

/** Approve or request changes on exactly one pull request, identified by its id. */
export function PrDecision({ pr, onSettled }: { pr: ForgePrSummaryDto; onSettled?: (decision: ForgeReviewDecision) => void }) {
  const { state, reviewPullRequest } = useWorkspace();
  const [commenting, setCommenting] = useState(false);
  const [comment, setComment] = useState('');
  const [pendingDecision, setPendingDecision] = useState<ForgeReviewDecision | null>(null);
  const [feedback, setFeedback] = useState<{ tone: 'success' | 'error'; message: string } | null>(null);
  const requestButtonRef = useRef<HTMLButtonElement>(null);
  const wasCommenting = useRef(false);
  const cautionId = useId();
  const feedbackId = useId();
  const busy = Boolean(state.busy[`pr:${pr.id}`]) || pendingDecision !== null;
  const caution = reviewDecisionCaution(pr);
  const describedBy = [caution ? cautionId : null, feedback ? feedbackId : null].filter(Boolean).join(' ') || undefined;

  useEffect(() => {
    if (!commenting && wasCommenting.current) requestButtonRef.current?.focus();
    wasCommenting.current = commenting;
  }, [commenting]);

  const submitDecision = async (decision: ForgeReviewDecision, note?: string): Promise<boolean> => {
    if (busy) return false;
    setPendingDecision(decision);
    setFeedback(null);
    try {
      const ok = await reviewPullRequest(pr.id, decision, note);
      setFeedback(ok
        ? { tone: 'success', message: decision === 'approve' ? 'Approval recorded.' : 'Change request recorded.' }
        : { tone: 'error', message: 'The review was not recorded. Try again.' });
      if (ok) onSettled?.(decision);
      return ok;
    } finally {
      setPendingDecision(null);
    }
  };

  const requestChanges = async () => {
    if (await submitDecision('request_changes', comment)) {
      setCommenting(false);
      setComment('');
    }
  };

  if (commenting) {
    return (
      <form
        className="w-full max-w-xl rounded-xl border border-line bg-sunken/70 p-3"
        onSubmit={(event) => {
          event.preventDefault();
          void requestChanges();
        }}
      >
        <label className="field-label text-ink!">
          <span>
            What should change on #{pr.number}? <span className="font-normal text-ink-3">(optional)</span>
          </span>
          <textarea
            autoFocus
            value={comment}
            onChange={(event) => setComment(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Escape') setCommenting(false);
            }}
            rows={3}
            className="field min-h-20 resize-y"
          />
        </label>
        <div className="mt-2 flex flex-wrap gap-2">
          <button type="submit" disabled={busy} className="danger-solid min-h-11">
            {busy ? <Loader2 className="size-4 animate-spin" /> : null}
            {busy ? 'Sending…' : 'Send change request'}
          </button>
          <button type="button" onClick={() => setCommenting(false)} className="outline-button min-h-11">
            Back
          </button>
        </div>
        {feedback && (
          <p role={feedback.tone === 'error' ? 'alert' : undefined} className={`mt-2 rounded-lg px-2.5 py-2 text-xs ${feedback.tone === 'error' ? 'bg-bad-soft text-bad' : 'bg-good-soft text-good'}`}>
            {feedback.message}
          </p>
        )}
      </form>
    );
  }

  return (
    <div className="flex w-full min-w-0 flex-col gap-2 sm:w-auto">
      {caution && (
        <p id={cautionId} className={`flex items-start gap-1.5 rounded-lg px-2.5 py-2 text-xs leading-snug sm:max-w-md ${caution.tone === 'bad' ? 'bg-bad-soft text-bad' : 'bg-warn-soft text-warn'}`}>
          <CircleAlert className="mt-0.5 size-3.5 shrink-0" />
          <span>{caution.message}</span>
        </p>
      )}
      <div className="flex w-full min-w-0 flex-col gap-2.5 sm:w-auto sm:flex-row">
        <button
          type="button"
          disabled={busy}
          aria-describedby={describedBy}
          onClick={() => void submitDecision('approve')}
          className="cute-button min-h-11 justify-center"
        >
          {busy ? <Loader2 className="size-4 animate-spin" /> : <Check className="size-4" />}
          {busy ? 'Sending review…' : `Approve PR #${pr.number}`}
        </button>
        <button
          ref={requestButtonRef}
          type="button"
          disabled={busy}
          aria-describedby={describedBy}
          onClick={() => setCommenting(true)}
          className="outline-button min-h-11 justify-center"
          data-tone="bad"
        >
          Request changes
        </button>
      </div>
      {feedback && (
        <p
          id={feedbackId}
          role={feedback.tone === 'error' ? 'alert' : undefined}
          className={`rounded-lg px-2.5 py-2 text-xs ${feedback.tone === 'error' ? 'bg-bad-soft text-bad' : 'bg-good-soft text-good'}`}
        >
          {feedback.message}
        </p>
      )}
    </div>
  );
}
