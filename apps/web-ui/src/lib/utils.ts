import type { AgentStatus } from '../types/protocol';

export function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(' ');
}

export function timeAgo(iso: string | null | undefined): string {
  if (!iso) return 'just now';
  const then = new Date(iso).getTime();
  if (!Number.isFinite(then)) return 'just now';
  const delta = Math.max(0, Date.now() - then);
  const seconds = Math.floor(delta / 1000);
  if (seconds < 5) return 'just now';
  if (seconds < 60) return `${seconds}s ago`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  return `${Math.floor(hours / 24)}d ago`;
}

export function formatDurationSince(iso: string): string {
  const total = Math.max(0, Math.floor((Date.now() - new Date(iso).getTime()) / 1000)) || 0;
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  if (hours > 0) return `${hours}h ${minutes}m`;
  if (minutes > 0) return `${minutes}m ${seconds}s`;
  return `${seconds}s`;
}

const ACRONYMS: Record<string, string> = {
  acp: 'ACP', api: 'API', ci: 'CI', cli: 'CLI', mcp: 'MCP', pr: 'PR', prs: 'PRs', sas: 'SAS', ssh: 'SSH', url: 'URL',
};

/**
 * Turns a wire value such as `WAITING_FOR_CHILDREN` or `result_available` into chrome copy:
 * "Waiting for children", "Result available". Acronyms keep their capitals.
 */
export function sentenceCase(value: string): string {
  const words = value
    .trim()
    .toLowerCase()
    .split(/[_\s]+/)
    .filter(Boolean)
    .map((word, index) => {
      if (Object.hasOwn(ACRONYMS, word)) return ACRONYMS[word];
      return index === 0 ? word.charAt(0).toUpperCase() + word.slice(1) : word;
    });
  return words.join(' ');
}

export function statusLabel(status: AgentStatus): string {
  // "Needs You" is the name of a surface, so it keeps its capitals wherever it appears.
  return status === 'NEEDS_YOU' ? 'Needs You' : sentenceCase(status);
}

export function isActiveStatus(status: AgentStatus): boolean {
  return ['CODING', 'VERIFYING', 'SELF_HEALING', 'NEEDS_REVIEW', 'WAITING_FOR_CHILDREN', 'NEEDS_YOU'].includes(status);
}

export function hexToRgba(hex: string, alpha: number): string {
  const normalized = hex.replace('#', '');
  const full = normalized.length === 3 ? normalized.split('').map((c) => c + c).join('') : normalized;
  const value = Number.parseInt(full, 16);
  if (Number.isNaN(value) || full.length !== 6) return `rgba(92, 200, 255, ${alpha})`;
  const r = (value >> 16) & 255;
  const g = (value >> 8) & 255;
  const b = value & 255;
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

export function mixHex(hex: string, target: string, amount: number): string {
  const parse = (input: string) => {
    const normalized = input.replace('#', '');
    const value = Number.parseInt(normalized, 16);
    return [(value >> 16) & 255, (value >> 8) & 255, value & 255] as const;
  };
  const a = parse(hex);
  const b = parse(target);
  const mixed = a.map((channel, index) => Math.round(channel + (b[index] - channel) * amount));
  return `#${mixed.map((channel) => channel.toString(16).padStart(2, '0')).join('')}`;
}

export function percent(used: number, limit: number): number {
  if (!limit) return 0;
  return Math.min(100, Math.round((used / limit) * 100));
}

export function uid(prefix: string): string {
  return `${prefix}_${Math.random().toString(36).slice(2, 9)}_${Date.now().toString(36)}`;
}

export function isoNow(): string {
  return new Date().toISOString();
}

const CROCKFORD_ALPHABET = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';

export function crockfordBase32Code(length = 8): string {
  const cryptoApi = globalThis.crypto;
  if (cryptoApi?.getRandomValues) {
    const bytes = new Uint8Array(length);
    cryptoApi.getRandomValues(bytes);
    return Array.from(bytes, (byte) => CROCKFORD_ALPHABET[byte % CROCKFORD_ALPHABET.length]).join('');
  }
  return Array.from({ length }, () => CROCKFORD_ALPHABET[Math.floor(Math.random() * CROCKFORD_ALPHABET.length)]).join('');
}

export function formatCompactNumber(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}m`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
  return `${value}`;
}

export function formatUsd(value: number | null | undefined): string {
  if (typeof value !== 'number' || !Number.isFinite(value)) return '—';
  return new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 2 }).format(value);
}

/** At most one decimal and no trailing zero: `12.5%`, `64%`. Never a raw float. */
export function formatPct(value: number | null | undefined): string {
  if (typeof value !== 'number' || !Number.isFinite(value)) return '—';
  const rounded = Math.round(value * 10) / 10;
  return `${Number.isInteger(rounded) ? rounded : rounded.toFixed(1)}%`;
}

export function slugify(value: string, fallback = 'item'): string {
  const slug = value
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64);
  return slug || fallback;
}
