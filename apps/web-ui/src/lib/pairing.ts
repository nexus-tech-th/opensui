import type { AttentionItem } from '../types/protocol';

export const PAIRING_APPROVE_CHOICE = 'Approve pairing';
export const PAIRING_REJECT_CHOICE = 'Reject pairing';
export const PAIRING_APPROVAL_WINDOW_MS = 90_000;
export const KNOWN_PAIRING_SCOPES = new Set(['approval-required', 'full-access', 'read-only', 'task-delegate']);

export interface DevicePairingContext {
  type: 'device_pairing';
  pairing_session_id?: string;
  device_id: string;
  device_label: string;
  platform?: string;
  requested_scopes: string[];
  sas: string;
  expires_at: string;
}

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function parseDevicePairingContext(value: unknown): DevicePairingContext | null {
  if (!record(value) || value.type !== 'device_pairing') return null;
  const scopes = value.requested_scopes;
  if (
    typeof value.device_id !== 'string'
    || typeof value.device_label !== 'string'
    || typeof value.sas !== 'string'
    || typeof value.expires_at !== 'string'
    || !Array.isArray(scopes)
    || scopes.some((scope) => typeof scope !== 'string')
  ) return null;
  return {
    type: 'device_pairing',
    pairing_session_id: typeof value.pairing_session_id === 'string' ? value.pairing_session_id : undefined,
    device_id: value.device_id,
    device_label: value.device_label,
    platform: typeof value.platform === 'string' ? value.platform : undefined,
    requested_scopes: scopes,
    sas: value.sas,
    expires_at: value.expires_at,
  };
}

export function pairingContext(item: Pick<AttentionItem, 'context'>): DevicePairingContext | null {
  return parseDevicePairingContext(item.context);
}

function hasExactLegacyPairingOptions(item: Pick<AttentionItem, 'options'>): boolean {
  return item.options.length === 2 && item.options.includes(PAIRING_APPROVE_CHOICE) && item.options.includes(PAIRING_REJECT_CHOICE);
}

/** New items use the structured kind; the exact options match only legacy pre-contract rows. */
export function isPairingApprovalItem(item: Pick<AttentionItem, 'options' | 'kind' | 'context'>): boolean {
  return item.kind === 'DEVICE_PAIRING' || pairingContext(item) !== null || hasExactLegacyPairingOptions(item);
}

export function isLegacyPairingApprovalItem(item: Pick<AttentionItem, 'options' | 'kind' | 'context'>): boolean {
  return item.kind !== 'DEVICE_PAIRING' && pairingContext(item) === null && hasExactLegacyPairingOptions(item);
}

export interface PairingApprovalSummaryFields {
  label: string;
  deviceId: string;
  scopes: string;
  sas: string;
}

const PAIRING_SUMMARY_PATTERN = /^Remote device `([^`]+)` \(([^)\s]+)\) requests scopes ([^`]+)\. Compare SAS `([^`]+)` on both devices before approving\.$/;

/**
 * Legacy fallback only. Exactly four backticks and a fully anchored sentence are required;
 * anything else is malformed evidence and must never bind a device.
 */
export function parsePairingApprovalSummary(summary: string): PairingApprovalSummaryFields | null {
  if ((summary.match(/`/g) ?? []).length !== 4) return null;
  const match = PAIRING_SUMMARY_PATTERN.exec(summary);
  if (!match) return null;
  return { label: match[1], deviceId: match[2], scopes: match[3], sas: match[4] };
}

export function pairingDeviceId(item: Pick<AttentionItem, 'context' | 'summary'>): string | null {
  const structured = pairingContext(item);
  if (structured) return structured.device_id;
  return parsePairingApprovalSummary(item.summary)?.deviceId ?? null;
}

export function pairingApprovalDeadlineMs(item: Pick<AttentionItem, 'created_at' | 'context'>): number {
  const structured = pairingContext(item);
  if (structured) {
    const daemonDeadline = Date.parse(structured.expires_at);
    return Number.isFinite(daemonDeadline) ? daemonDeadline : Number.NaN;
  }
  const created = Date.parse(item.created_at);
  return Number.isFinite(created) ? created + PAIRING_APPROVAL_WINDOW_MS : Number.NaN;
}

export function pairingApprovalSecondsLeft(item: Pick<AttentionItem, 'created_at' | 'context'>, nowMs: number): number {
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
