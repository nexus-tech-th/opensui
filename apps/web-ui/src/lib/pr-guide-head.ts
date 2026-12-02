export function verifiableHeadsMatch(left: string | null | undefined, right: string | null | undefined): boolean {
  const a = left?.trim();
  const b = right?.trim();
  return Boolean(a && b && a.toLowerCase() !== 'unknown' && b.toLowerCase() !== 'unknown' && a === b);
}

type SeqCarrying = { generation_seq?: number | null; head_sha?: string | null };

function seqOf(guide: SeqCarrying): number {
  return typeof guide.generation_seq === 'number' && Number.isFinite(guide.generation_seq) ? guide.generation_seq : 0;
}

/**
 * The one monotonic acceptance rule for every cached-guide write path (initial load, manual
 * refresh, automatic invalidation, 409 recovery, regeneration): evidence is ordered by the
 * server-allocated generation sequence, never by client arrival timing or wall clocks.
 *
 * - An empty cache accepts anything; head staleness rendering handles mismatches honestly.
 * - Same-head writes replace only when the incoming sequence is newer-or-equal (equal is a
 *   harmless rewrite of the same generation).
 * - A cached guide that matches the canonical PR head is NEVER replaced by a guide for a
 *   different head, no matter how new: evidence for the wrong head is not an improvement.
 *
 * Documented edge (fail-closed, deliberate): a cached WRONG-head generation with a higher
 * sequence is likewise not displaced by current-head evidence carrying a lower sequence —
 * the sequence comparison wins once neither copy is canonical-protected. This is fail-closed
 * by choice: sequence regression is the one unforgivable outcome (it silently rewinds the
 * server's ordering), while a wrong-head cache is always surfaced honestly by the staleness
 * UI and healed by the next advertised generation, which is monotonic and therefore newer.
 * - Otherwise the newer generation wins, so healed current-head evidence displaces a stale
 *   cached copy.
 */
export function shouldReplaceCachedGuide(
  cached: SeqCarrying | undefined,
  incoming: SeqCarrying,
  canonicalHead?: string | null,
): boolean {
  if (!cached) return true;
  const incomingSeq = seqOf(incoming);
  const cachedSeq = seqOf(cached);
  const sameHead = Boolean(incoming.head_sha) && incoming.head_sha === cached.head_sha;
  if (sameHead) return incomingSeq >= cachedSeq;
  const cachedIsCanonical = verifiableHeadsMatch(cached.head_sha, canonicalHead);
  if (cachedIsCanonical && !verifiableHeadsMatch(incoming.head_sha, canonicalHead)) return false;
  return incomingSeq >= cachedSeq;
}
