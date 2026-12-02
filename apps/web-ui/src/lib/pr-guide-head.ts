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
 * - Head relevance ranks ahead of sequence: a guide whose head equals the canonical PR head
 *   ALWAYS replaces a cached guide for a different head, even with a lower sequence. This is
 *   safe because the server only ever serves current-head evidence and the decision
 *   transaction verifies the generation's head, so "current head" is never a downgrade in
 *   correctness — and it guarantees Refresh PR + guide can always recover from a wrong-head
 *   cache instead of being stranded behind a higher wrong-head sequence. Within the same
 *   head the sequence ordering still applies strictly and never rewinds.
 * - Otherwise the newer generation wins, so healed current-head evidence displaces a stale
 *   cached copy.
 */
export function shouldReplaceCachedGuide(
  cached: SeqCarrying | undefined,
  incoming: SeqCarrying,
  canonicalHead?: string | null,
): boolean {
  // There is deliberately no advertised-generation cap here. Foreign ordering is excluded at
  // the world boundary instead: the daemon boot id on every response provably distinguishes
  // worlds, and chain reads/regeneration writes whose captured boot id or epoch no longer
  // matches are discarded before acceptance. Within one provable world a read newer than the
  // client's lagging summary advertisement is legitimate current-head evidence — rejecting it
  // only ever delayed convergence to a manual refresh.
  if (!cached) return true;
  const incomingSeq = seqOf(incoming);
  const cachedSeq = seqOf(cached);
  const sameHead = Boolean(incoming.head_sha) && incoming.head_sha === cached.head_sha;
  if (sameHead) return incomingSeq >= cachedSeq;
  const cachedIsCanonical = verifiableHeadsMatch(cached.head_sha, canonicalHead);
  const incomingIsCanonical = verifiableHeadsMatch(incoming.head_sha, canonicalHead);
  if (cachedIsCanonical && !incomingIsCanonical) return false;
  if (incomingIsCanonical && !cachedIsCanonical) return true;
  return incomingSeq >= cachedSeq;
}
