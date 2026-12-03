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

const STALE_GUIDE_MESSAGE = "This guide doesn't match the PR head OpenSUI last loaded.";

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

function postingReasonText(reason: string | null | undefined): string {
  switch (reason) {
    case 'unauthorized':
      return 'GitHub rejected the configured credentials';
    case 'not_found':
      return 'GitHub could not find this pull request or repository';
    case 'forge_unavailable':
      return 'GitHub posting is unavailable on this daemon';
    case 'unsupported_forge':
      return 'only pull requests on github.com can be posted';
    case 'no_credentials':
      return 'no GitHub credential is configured';
    case 'head_moved':
      return 'the pull-request head moved before posting';
    case 'retries_exhausted':
      return 'GitHub did not accept the post after several tries';
    case 'rejected':
      return 'GitHub rejected the review';
    case 'review_listing_incomplete':
      return 'GitHub has too many reviews to check safely';
    default:
      return reason?.replaceAll('_', ' ') || 'an unknown error';
  }
}

interface PrDecisionProps {
  pr: ForgePrSummaryDto;
  onSettled?: (decision: ForgeReviewDecision) => void;
  evidence?: { headSha: string | null; generationSeq?: number | null; guideId?: string | null };
  staleEvidence?: boolean;
  onReloadEvidence?: () => void;
  evidenceReloading?: boolean;
}

/** Approve or request changes on exactly one pull request, identified by its id. */
export function PrDecision({
  pr,
  onSettled,
  evidence,
  staleEvidence = false,
  onReloadEvidence,
  evidenceReloading = false,
}: PrDecisionProps) {
  const { state, reviewPullRequest, postPullRequestReview, announceStaleGuideEpisode } = useWorkspace();
  const [commenting, setCommenting] = useState(false);
  const [comment, setComment] = useState('');
  const [pendingDecision, setPendingDecision] = useState<ForgeReviewDecision | null>(null);
  const [postToForge, setPostToForge] = useState(true);
  const [feedback, setFeedback] = useState<{ tone: 'success' | 'error'; message: string } | null>(null);
  const requestButtonRef = useRef<HTMLButtonElement>(null);
  const wasCommenting = useRef(false);
  const cautionId = useId();
  const feedbackId = useId();
  const staleEvidenceId = useId();
  const postingToggleId = useId();
  const currentPr = state.forgePrs.find((item) => item.id === pr.id) ?? pr;
  const isGithubDotComPr =
    currentPr.provider?.toLowerCase() === 'github' && currentPr.host?.toLowerCase() === 'github.com';
  const posting = currentPr.owner_review_posting ?? null;
  const busy = Boolean(state.busy[`pr:${pr.id}`]) || pendingDecision !== null;
  const controlsDisabled = busy || staleEvidence;
  const caution = reviewDecisionCaution(pr);
  const describedBy = [
    caution ? cautionId : null,
    feedback ? feedbackId : null,
    staleEvidence ? staleEvidenceId : null,
  ].filter(Boolean).join(' ') || undefined;
  const cautionNotice = caution ? (
    <p id={cautionId} className={`flex items-start gap-1.5 rounded-lg px-2.5 py-2 text-xs leading-snug sm:max-w-md ${caution.tone === 'bad' ? 'bg-bad-soft text-bad' : 'bg-warn-soft text-warn'}`}>
      <CircleAlert className="mt-0.5 size-3.5 shrink-0" />
      <span>{caution.message}</span>
    </p>
  ) : null;
  const staleEvidenceNotice = staleEvidence ? (
    <div id={staleEvidenceId} className="flex w-full flex-col gap-2 rounded-xl bg-warn-soft px-2.5 py-2 text-xs font-medium text-warn">
      <div className="flex items-start gap-1.5">
        <CircleAlert className="mt-0.5 size-3.5 shrink-0" />
        <span>{STALE_GUIDE_MESSAGE}</span>
      </div>
      {onReloadEvidence && (
        <button type="button" disabled={evidenceReloading} onClick={onReloadEvidence} className="outline-button min-h-11 w-full bg-surface text-xs">
          {evidenceReloading ? <Loader2 className="size-4 animate-spin" /> : null}
          {evidenceReloading ? 'Refreshing PR + guide…' : 'Refresh PR + guide'}
        </button>
      )}
    </div>
  ) : null;

  useEffect(() => {
    setPostToForge(true);
  }, [pr.id]);

  useEffect(() => {
    if (!commenting && wasCommenting.current) requestButtonRef.current?.focus();
    wasCommenting.current = commenting;
  }, [commenting]);

  // Dedup lives in shared workspace state so every surface for the same episode announces once.
  const evidenceHeadSha = evidence?.headSha ?? null;
  const staleEpisodeKey = `${pr.id}\u0000${evidenceHeadSha ?? ''}\u0000${pr.head_sha ?? ''}`;
  useEffect(() => {
    if (staleEvidence) announceStaleGuideEpisode(staleEpisodeKey);
  }, [announceStaleGuideEpisode, staleEpisodeKey, staleEvidence]);

  const submitDecision = async (decision: ForgeReviewDecision, note?: string): Promise<boolean> => {
    if (controlsDisabled) return false;
    setPendingDecision(decision);
    setFeedback(null);
    try {
      const ok = await reviewPullRequest(pr.id, decision, note, evidence, postToForge);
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

  const postingToggle = isGithubDotComPr ? (
    <label htmlFor={postingToggleId} className="flex min-h-11 w-fit cursor-pointer items-center gap-2 rounded-xl px-1 text-sm font-medium text-ink-2">
      <input
        id={postingToggleId}
        type="checkbox"
        checked={postToForge}
        disabled={controlsDisabled}
        onChange={(event) => setPostToForge(event.target.checked)}
        className="size-4 accent-accent"
      />
      <span>Also post to GitHub</span>
    </label>
  ) : null;

  const queuePosting = async () => {
    if (!posting) return;
    await postPullRequestReview(pr.id, posting.generation);
  };

  const postingStatusLine = posting ? (() => {
    const link = posting.github_review_html_url ? (
      <a href={posting.github_review_html_url} target="_blank" rel="noreferrer" className="font-semibold underline underline-offset-2">
        Posted to GitHub
      </a>
    ) : (
      <span>Posted to GitHub</span>
    );
    if (posting.status === 'pending' || posting.status === 'posting') {
      return <p className="rounded-lg bg-accent-soft px-2.5 py-2 text-xs font-medium text-accent">Posting to GitHub…</p>;
    }
    if (posting.status === 'posted') {
      return <p className="rounded-lg bg-good-soft px-2.5 py-2 text-xs font-medium text-good">{link}</p>;
    }
    if (posting.status === 'posted_as_comment') {
      return (
        <p className="rounded-lg bg-warn-soft px-2.5 py-2 text-xs leading-snug text-warn">
          Posted as a comment because GitHub does not let you approve or request changes on your own pull request. GitHub does not count it as an approval or a blocking review.
          {posting.github_review_html_url ? <> <a href={posting.github_review_html_url} target="_blank" rel="noreferrer" className="font-semibold underline underline-offset-2">Open the comment</a>.</> : null}
        </p>
      );
    }
    if (posting.status === 'local_only') {
      return (
        <div className="flex flex-wrap items-center gap-2 rounded-lg bg-sunken px-2.5 py-2 text-xs font-medium text-ink-2">
          <span>Saved in OpenSUI only</span>
          {isGithubDotComPr && (
            <button type="button" disabled={busy} onClick={() => void queuePosting()} className="outline-button min-h-9 px-3 py-1 text-xs">
              Post to GitHub
            </button>
          )}
        </div>
      );
    }
    if (posting.status === 'not_posted' && posting.reason === 'no_reviewed_head') {
      return <p className="rounded-lg bg-warn-soft px-2.5 py-2 text-xs font-medium text-warn">Not posted: this decision isn&apos;t tied to a reviewed commit</p>;
    }
    if (posting.status === 'not_posted' || posting.status === 'failed') {
      return (
        <div className="flex flex-wrap items-center gap-2 rounded-lg bg-bad-soft px-2.5 py-2 text-xs font-medium text-bad">
          <span>Not posted to GitHub: {postingReasonText(posting.reason)}</span>
          {posting.status === 'failed' && isGithubDotComPr && (
            <button type="button" disabled={busy} onClick={() => void queuePosting()} className="outline-button min-h-9 bg-surface px-3 py-1 text-xs">
              Try again
            </button>
          )}
        </div>
      );
    }
    return null;
  })() : null;

  if (commenting) {
    return (
      <form
        className="w-full max-w-xl rounded-xl border border-line bg-sunken/70 p-3"
        onSubmit={(event) => {
          event.preventDefault();
          void requestChanges();
        }}
      >
        {cautionNotice}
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
        {staleEvidenceNotice}
        {postingToggle}
        <div className="mt-2 flex flex-wrap gap-2">
          <button type="submit" disabled={controlsDisabled} aria-describedby={describedBy} className="danger-solid min-h-11">
            {busy ? <Loader2 className="size-4 animate-spin" /> : null}
            {busy ? 'Sending…' : 'Send change request'}
          </button>
          <button type="button" onClick={() => setCommenting(false)} className="outline-button min-h-11">
            Back
          </button>
        </div>
        {postingStatusLine}
        {feedback && (
          <p id={feedbackId} role={feedback.tone === 'error' ? 'alert' : undefined} className={`mt-2 rounded-lg px-2.5 py-2 text-xs ${feedback.tone === 'error' ? 'bg-bad-soft text-bad' : 'bg-good-soft text-good'}`}>
            {feedback.message}
          </p>
        )}
      </form>
    );
  }

  return (
    <div className="flex w-full min-w-0 flex-col gap-2 sm:w-auto">
      {staleEvidenceNotice}
      {cautionNotice}
      <div className="flex w-full min-w-0 flex-col gap-2.5 sm:w-auto sm:flex-row">
        <button
          type="button"
          disabled={controlsDisabled}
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
          disabled={controlsDisabled}
          aria-describedby={describedBy}
          onClick={() => setCommenting(true)}
          className="outline-button min-h-11 justify-center"
          data-tone="bad"
        >
          Request changes
        </button>
      </div>
      {postingToggle}
      {postingStatusLine}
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
