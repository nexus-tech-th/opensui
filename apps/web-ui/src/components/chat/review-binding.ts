import type { AttentionItem, ForgePrSummaryDto } from '../../types/protocol';

/**
 * What an in-chat review card is allowed to approve. It binds only through an explicit id in the
 * message metadata — never by guessing from titles or by taking "the first open approval".
 */
export type ReviewBinding =
  | { kind: 'attention'; item: AttentionItem }
  | { kind: 'pr'; pr: ForgePrSummaryDto }
  | { kind: 'settled'; label: string }
  | { kind: 'unbound' };

const CLOSED_PR_STATUSES = ['merged', 'closed', 'approved'];

export function isOpenPrStatus(status: string): boolean {
  return !CLOSED_PR_STATUSES.includes(status.toLowerCase());
}

/** A stored owner decision means this head no longer needs the owner's first review pass. */
export function hasRecordedOwnerDecision(pr: ForgePrSummaryDto): boolean {
  const decision = pr.review_decision?.toLowerCase()
    ?? (['approved', 'changes_requested'].includes(pr.status.toLowerCase()) ? pr.status.toLowerCase() : null);
  return decision === 'approved' || decision === 'changes_requested';
}

export function isPrAwaitingOwnerDecision(pr: ForgePrSummaryDto): boolean {
  return isOpenPrStatus(pr.status) && !hasRecordedOwnerDecision(pr);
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
    const settledState = hasRecordedOwnerDecision(pr)
      ? (pr.review_decision ?? pr.status).replaceAll('_', ' ')
      : pr.status.replaceAll('_', ' ');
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
