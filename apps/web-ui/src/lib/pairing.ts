import type { AttentionItem } from '../types/protocol';

export const PAIRING_APPROVE_CHOICE = 'Approve pairing';
export const PAIRING_REJECT_CHOICE = 'Reject pairing';
export const PAIRING_APPROVAL_WINDOW_MS = 90_000;

/** Pairing is deliberately detected by the daemon's exact choices, never by the attention kind. */
export function isPairingApprovalItem(item: Pick<AttentionItem, 'options'>): boolean {
  return item.options.length === 2 && item.options.includes(PAIRING_APPROVE_CHOICE) && item.options.includes(PAIRING_REJECT_CHOICE);
}

export interface PairingApprovalSummaryFields {
  label: string;
  deviceId: string;
  scopes: string;
  sas: string;
}

const PAIRING_SUMMARY_PATTERN = /^Remote device `([^`]+)` \(([^)\s]+)\) requests scopes (.+)\. Compare SAS `([^`]+)` on both devices before approving\.$/;

/**
 * Reads the daemon's one exact pairing summary shape. Anything else is not evidence and callers
 * must treat it as unparseable rather than guessing at device ownership.
 */
export function parsePairingApprovalSummary(summary: string): PairingApprovalSummaryFields | null {
  const match = PAIRING_SUMMARY_PATTERN.exec(summary);
  if (!match) return null;
  return { label: match[1], deviceId: match[2], scopes: match[3], sas: match[4] };
}

export function parsePairingDeviceId(summary: string): string | null {
  return parsePairingApprovalSummary(summary)?.deviceId ?? null;
}

export function pairingApprovalDeadlineMs(item: Pick<AttentionItem, 'created_at'>): number {
  const created = Date.parse(item.created_at);
  return Number.isFinite(created) ? created + PAIRING_APPROVAL_WINDOW_MS : Number.NaN;
}

export function pairingApprovalSecondsLeft(item: Pick<AttentionItem, 'created_at'>, nowMs: number): number {
  const deadline = pairingApprovalDeadlineMs(item);
  if (!Number.isFinite(deadline)) return 0;
  return Math.max(0, Math.ceil((deadline - nowMs) / 1000));
}

export function formatMinuteSeconds(totalSeconds: number): string {
  return `${Math.floor(totalSeconds / 60)}:${`${totalSeconds % 60}`.padStart(2, '0')}`;
}

/** Local wall-clock HH:MM, used when the UI must speak about a daemon-owned expiry instant. */
export function formatHourMinute(iso: string): string {
  const date = new Date(iso);
  if (!Number.isFinite(date.getTime())) return '--:--';
  return `${`${date.getHours()}`.padStart(2, '0')}:${`${date.getMinutes()}`.padStart(2, '0')}`;
}
