import { useState } from 'react';
import { Check } from 'lucide-react';
import { useWorkspace } from '../../state/workspace';
import type { ForgePrSummaryDto } from '../../types/protocol';

/** Approve or request changes on exactly one pull request, identified by its id. */
export function PrDecision({ pr }: { pr: ForgePrSummaryDto }) {
  const { state, reviewPullRequest } = useWorkspace();
  const [commenting, setCommenting] = useState(false);
  const [comment, setComment] = useState('');
  const busy = Boolean(state.busy[`pr:${pr.id}`]);

  const requestChanges = async () => {
    if (await reviewPullRequest(pr.id, 'request_changes', comment)) {
      setCommenting(false);
      setComment('');
    }
  };

  if (commenting) {
    return (
      <form
        className="w-full rounded-xl border border-line bg-bad-soft p-3"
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
            rows={2}
            className="field resize-none"
          />
        </label>
        <div className="mt-2 flex flex-wrap gap-2">
          <button type="submit" disabled={busy} className="danger-solid min-h-11">
            {busy ? 'Sending…' : 'Send change request'}
          </button>
          <button type="button" onClick={() => setCommenting(false)} className="outline-button min-h-11">
            Back
          </button>
        </div>
      </form>
    );
  }

  return (
    <div className="flex w-full min-w-0 flex-col gap-2.5 sm:w-auto sm:flex-row">
      <button type="button" disabled={busy} onClick={() => void reviewPullRequest(pr.id, 'approve')} className="cute-button min-h-11 justify-center">
        <Check className="size-4" /> {busy ? 'Sending…' : `Approve PR #${pr.number}`}
      </button>
      <button type="button" disabled={busy} onClick={() => setCommenting(true)} className="outline-button min-h-11 justify-center" data-tone="bad">
        Request changes
      </button>
    </div>
  );
}
