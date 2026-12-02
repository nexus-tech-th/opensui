import { verifiableHeadsMatch } from '../../lib/pr-guide-head';
import type { AttentionItem, ForgePrGuideDto, ForgePrSummaryDto } from '../../types/protocol';

/**
 * What an in-chat review card is allowed to approve. It binds only through an explicit id in the
 * message metadata — never by guessing from titles or by taking "the first open approval".
 */
export type ReviewBinding =
  | { kind: 'attention'; item: AttentionItem }
  | { kind: 'pr'; pr: ForgePrSummaryDto }
  | { kind: 'settled'; label: string }
  | { kind: 'unbound' };

const CLOSED_PR_STATUSES = ['merged', 'closed'];

export function isOpenPrStatus(status: string): boolean {
  return !CLOSED_PR_STATUSES.includes(status.toLowerCase());
}

export type OwnerReviewDecision = 'approved' | 'changes_requested';
export type OwnerDecisionHeadState = 'current' | 'stale' | 'unscoped' | 'unknown-current' | 'none';

function normalizedOwnerDecision(value: string | null | undefined): OwnerReviewDecision | null {
  const decision = value?.toLowerCase();
  return decision === 'approved' || decision === 'changes_requested' ? decision : null;
}

function normalizedSha(value: string | null | undefined): string | null {
  const sha = value?.trim();
  // Manual tracking can use the backend's placeholder before the first provider sync; it is
  // not a verifiable head and therefore cannot scope an owner decision.
  return sha && sha.toLowerCase() !== 'unknown' ? sha : null;
}

export function guideEvidenceMatchesPr(guide: ForgePrGuideDto, pr: ForgePrSummaryDto): boolean {
  const guideHead = guide.head_sha?.trim();
  const prHead = pr.head_sha?.trim();
  return verifiableHeadsMatch(guideHead, prHead);
}

export function ownerDecisionFor(pr: ForgePrSummaryDto): OwnerReviewDecision | null {
  return normalizedOwnerDecision(pr.owner_review_decision);
}

/** Whether the owner decision was recorded for the exact provider head currently summarized. */
export function ownerDecisionHeadState(pr: ForgePrSummaryDto): OwnerDecisionHeadState {
  if (!ownerDecisionFor(pr)) return 'none';
  const reviewedHead = normalizedSha(pr.owner_reviewed_head_sha);
  if (!reviewedHead) return 'unscoped';
  const currentHead = normalizedSha(pr.head_sha);
  if (!currentHead) return 'unknown-current';
  return reviewedHead === currentHead ? 'current' : 'stale';
}

/** A stored owner decision hides the PR only while it applies to the current head. */
export function hasOwnerDecisionForCurrentHead(pr: ForgePrSummaryDto): boolean {
  return ownerDecisionHeadState(pr) === 'current';
}

export function isPrAwaitingOwnerDecision(pr: ForgePrSummaryDto): boolean {
  return isOpenPrStatus(pr.status) && !hasOwnerDecisionForCurrentHead(pr);
}

function explicitId(value: unknown): string | null {
  return typeof value === 'string' && value.trim().length > 0 ? value.trim() : null;
}

export function resolveReviewBinding(
  metadata: Record<string, unknown>,
  attention: AttentionItem[],
  forgePrs: ForgePrSummaryDto[],
): ReviewBinding {
  const attentionId = explicitId(metadata.attention_id);
  const prId = explicitId(metadata.pr_id);

  if (attentionId) {
    const item = attention.find((candidate) => candidate.id === attentionId && !candidate.resolved_at);
    if (item) return { kind: 'attention', item };
  }
  if (prId) {
    const pr = forgePrs.find((candidate) => candidate.id === prId);
    if (!pr) return { kind: 'settled', label: 'The linked pull request is not tracked in this workspace. Track it in Needs You before deciding.' };
    if (isPrAwaitingOwnerDecision(pr)) return { kind: 'pr', pr };
    const settledState = (hasOwnerDecisionForCurrentHead(pr) ? ownerDecisionFor(pr) : null)
      ?.replaceAll('_', ' ') ?? pr.status.replaceAll('_', ' ');
    return { kind: 'settled', label: `PR #${pr.number} is already ${settledState}.` };
  }
  if (attentionId) return { kind: 'settled', label: 'The linked request is no longer open.' };
  return { kind: 'unbound' };
}

export function approvalOption(item: AttentionItem): string | null {
  return item.options.find((option) => /^\s*approve\b/i.test(option)) ?? null;
}

export function changesOption(item: AttentionItem): string | null {
  return item.options.find((option) => /request changes|reject|deny/i.test(option)) ?? null;
}
