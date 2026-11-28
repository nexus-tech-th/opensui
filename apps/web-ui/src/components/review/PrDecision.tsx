import { useState } from 'react';
import { CheckCircle2, XCircle } from 'lucide-react';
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
        className="w-full rounded-3xl border border-rose-200 bg-rose-50/70 p-3"
        onSubmit={(event) => {
          event.preventDefault();
          void requestChanges();
        }}
      >
        <label className="block text-xs font-black text-rose-800">
          What should change on #{pr.number}? <span className="font-bold text-rose-500">(optional)</span>
          <textarea
            autoFocus
            value={comment}
            onChange={(event) => setComment(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Escape') setCommenting(false);
            }}
            rows={2}
            className="mt-1 w-full resize-none rounded-2xl border border-rose-200 bg-white/80 px-3 py-2 text-sm font-semibold text-slate-700"
          />
        </label>
        <div className="mt-2 flex flex-wrap gap-2">
          <button type="submit" disabled={busy} className="rounded-full bg-rose-500 px-3 py-2 text-xs font-black text-white hover:bg-rose-600">
            {busy ? 'Sending…' : 'Send change request'}
          </button>
          <button type="button" onClick={() => setCommenting(false)} className="icon-button h-8 rounded-full px-3 text-xs font-black">
            Back
          </button>
        </div>
      </form>
    );
  }

  return (
    <>
      <button
        type="button"
        disabled={busy}
        onClick={() => void reviewPullRequest(pr.id, 'approve')}
        className="cute-button flex h-9 items-center rounded-full px-3 text-xs font-black"
      >
        <CheckCircle2 className="mr-1 size-4" /> {busy ? 'Sending…' : `Approve PR #${pr.number}`}
      </button>
      <button
        type="button"
        disabled={busy}
        onClick={() => setCommenting(true)}
        className="flex h-9 items-center rounded-full border border-rose-200 bg-rose-50 px-3 text-xs font-black text-rose-600 transition hover:bg-rose-100"
      >
        <XCircle className="mr-1 size-4" /> Request Changes
      </button>
    </>
  );
}
