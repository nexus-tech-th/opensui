export function verifiableHeadsMatch(left: string | null | undefined, right: string | null | undefined): boolean {
  const a = left?.trim();
  const b = right?.trim();
  return Boolean(a && b && a.toLowerCase() !== 'unknown' && b.toLowerCase() !== 'unknown' && a === b);
}
