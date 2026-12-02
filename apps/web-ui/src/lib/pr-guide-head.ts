export function verifiableHeadsMatch(left: string | null | undefined, right: string | null | undefined): boolean {
  const a = left?.trim();
  const b = right?.trim();
  return Boolean(a && b && a.toLowerCase() !== 'unknown' && b.toLowerCase() !== 'unknown' && a === b);
}

/** Evidence ordering timestamp; a missing or unparseable generated_at counts as oldest. */
export function guideGeneratedAtMs(guide: { generated_at?: string | null }): number {
  const raw = guide.generated_at;
  if (!raw) return 0;
  const ms = Date.parse(raw);
  return Number.isFinite(ms) ? ms : 0;
}

/**
 * The one monotonic acceptance rule for every cached-guide write path (initial load, manual
 * refresh, automatic reconciliation, 409 recovery, regeneration): evidence is ordered by when
 * the server generated it, never by client arrival timing. A guide replaces the cached guide
 * only when its generated_at is newer than or equal to the cached one; rewriting equal evidence
 * is a harmless no-op.
 */
export function shouldReplaceCachedGuide(
  cached: { generated_at?: string | null } | undefined,
  incoming: { generated_at?: string | null },
): boolean {
  if (!cached) return true;
  return guideGeneratedAtMs(incoming) >= guideGeneratedAtMs(cached);
}
