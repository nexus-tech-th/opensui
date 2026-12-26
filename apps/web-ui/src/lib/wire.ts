/**
 * Defensive normalisation for daemon payloads, plus the human labels that go with them.
 * Rule: never invent data. Partial responses are merged over what we already know, and
 * unrecognised enum values are surfaced as-is instead of being relabelled.
 */
import {
  MISSION_KINDS,
  MISSION_STATUSES,
  type AccessPolicy,
  type DelegationStrategy,
  type InstalledApplication,
  type UpdateApplicationRequest,
  type ConnectDeviceDto,
  type MissionKind,
  type MissionStatus,
  type MissionSummaryDto,
  type ProviderCapability,
  type SandboxCapabilitiesDto,
  type ThreadMessage,
} from '../types/protocol';

type ApplicationChanges = Omit<UpdateApplicationRequest, 'base_revision'>;

export function nextDemoApplicationRevision(previous: string): string {
  return new Date(Math.max(Date.now(), Date.parse(previous) + 1)).toISOString();
}

function applicationProcessChanged(app: InstalledApplication, patch: ApplicationChanges): boolean {
  const { args } = patch;
  return (patch.transport !== undefined && patch.transport !== app.transport)
    || (patch.command !== undefined && patch.command !== app.command)
    || (args !== undefined && (args.length !== app.args.length || args.some((arg, i) => arg !== app.args[i])));
}

export function applicationNetworkAfterPatch(app: InstalledApplication, patch: ApplicationChanges): boolean {
  return patch.allow_stdio_network ?? (Boolean(app.allow_stdio_network) && !applicationProcessChanged(app, patch));
}

export function applicationWiringChanged(app: InstalledApplication, patch: ApplicationChanges): boolean {
  const prefixes = patch.header_prefixes;
  return applicationProcessChanged(app, patch)
    || (patch.allow_stdio_network !== undefined && patch.allow_stdio_network !== Boolean(app.allow_stdio_network))
    || (patch.url !== undefined && patch.url !== app.url)
    || (patch.auth_kind !== undefined && patch.auth_kind !== app.auth_kind)
    || (prefixes !== undefined && (Object.keys(prefixes).length !== Object.keys(app.header_prefixes).length
      || Object.entries(prefixes).some(([key, prefix]) => app.header_prefixes[key] !== prefix)));
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function text(value: unknown): string | null {
  return typeof value === 'string' && value.trim().length > 0 ? value : null;
}

function finite(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

/* ---------------------------------------------------------------------------------------------- */
/* Missions                                                                                        */
/* ---------------------------------------------------------------------------------------------- */

export const MISSION_KIND_LABELS: Record<MissionKind, { label: string; hint: string }> = {
  GREENFIELD_BUILD: { label: '🌱 Greenfield build', hint: 'Build something new from a goal' },
  PARITY_SYNC: { label: '🪞 Parity sync', hint: 'Keep two platforms matching, e.g. iOS and Android' },
  BACKLOG_SWEEP: { label: '🧹 Backlog sweep', hint: 'Work through ready issues one by one' },
  PR_WATCH: { label: '👀 PR watch', hint: 'Watch pull requests and report what changed' },
  DEPENDENCY_UPGRADE: { label: '📦 Dependency upgrade', hint: 'Upgrade packages with verification' },
  RECURSIVE_SELF_IMPROVEMENT: { label: '🧬 Self-improvement (RSI)', hint: 'Evolve and verify changes against a pinned metric' },
  CUSTOM: { label: '✨ Custom outcome', hint: 'Describe your own goal' },
};

const LEGACY_MISSION_KINDS: Record<string, MissionKind> = {
  CROSS_PLATFORM_PARITY_SYNC: 'PARITY_SYNC',
  AUTONOMOUS_SDLC: 'GREENFIELD_BUILD',
  REPO_MAINTENANCE: 'BACKLOG_SWEEP',
  ZERO_TOKEN_WATCH: 'PR_WATCH',
  RSI: 'RECURSIVE_SELF_IMPROVEMENT',
};

/** `{id,status}`-only pause/resume replies from older daemons use `running` for an active mission. */
const LEGACY_MISSION_STATUSES: Record<string, MissionStatus> = {
  RUNNING: 'ACTIVE',
  COMPLETED: 'COMPLETE',
  CANCELED: 'CANCELLED',
};

function upperSnake(value: string): string {
  return value.trim().replace(/[\s-]+/g, '_').toUpperCase();
}

export function normalizeMissionStatus(value: unknown): MissionStatus | null {
  const raw = text(value);
  if (!raw) return null;
  const key = upperSnake(raw);
  if ((MISSION_STATUSES as readonly string[]).includes(key)) return key as MissionStatus;
  return LEGACY_MISSION_STATUSES[key] ?? 'UNKNOWN';
}

export function normalizeMissionKind(value: unknown): MissionSummaryDto['mode'] | null {
  const raw = text(value);
  if (!raw) return null;
  const key = upperSnake(raw);
  if ((MISSION_KINDS as readonly string[]).includes(key)) return key as MissionKind;
  return LEGACY_MISSION_KINDS[key] ?? key;
}

export function missionKindLabel(mode: string): string {
  if ((MISSION_KINDS as readonly string[]).includes(mode)) return MISSION_KIND_LABELS[mode as MissionKind].label;
  return titleCase(mode);
}

export function missionStatusLabel(status: MissionStatus): string {
  if (status === 'UNKNOWN') return 'status unknown';
  return status.toLowerCase().replaceAll('_', ' ');
}

export function isTerminalMissionStatus(status: MissionStatus): boolean {
  return status === 'COMPLETE' || status === 'FAILED' || status === 'CANCELLED';
}

/**
 * Accepts a full `MissionSummaryDto` or a partial reply and always yields a complete card:
 * every number is finite and a known title/progress is never overwritten by a missing one.
 */
export function normalizeMissionSummary(raw: unknown, previous?: MissionSummaryDto): MissionSummaryDto {
  const source = isRecord(raw) ? raw : {};
  const count = (key: 'progress_pct' | 'active_items' | 'completed_items' | 'blocked_items') =>
    finite(source[key]) ?? previous?.[key] ?? 0;
  return {
    id: text(source.id) ?? previous?.id ?? '',
    title: text(source.title) ?? previous?.title ?? 'Untitled mission',
    mode: normalizeMissionKind(source.mode) ?? previous?.mode ?? 'CUSTOM',
    status: normalizeMissionStatus(source.status) ?? previous?.status ?? 'UNKNOWN',
    progress_pct: Math.min(100, Math.max(0, count('progress_pct'))),
    active_items: count('active_items'),
    completed_items: count('completed_items'),
    blocked_items: count('blocked_items'),
    updated_at: text(source.updated_at) ?? new Date().toISOString(),
  };
}

/* ---------------------------------------------------------------------------------------------- */
/* Providers                                                                                       */
/* ---------------------------------------------------------------------------------------------- */

export function normalizeProviders(raw: unknown): ProviderCapability[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter(isRecord).flatMap((item) => {
    const providerId = text(item.provider_id);
    if (!providerId) return [];
    return [
      {
        provider_id: providerId,
        display_name: text(item.display_name) ?? providerId,
        binary_available: item.binary_available === true,
        installed: typeof item.installed === 'boolean' ? item.installed : item.binary_available === true,
        models: Array.isArray(item.models) ? item.models.filter((model): model is string => typeof model === 'string') : [],
        model_details: Array.isArray(item.model_details)
          ? item.model_details.flatMap((detail) => {
              if (!detail || typeof detail !== 'object') return [];
              const rec = detail as Record<string, unknown>;
              const id = text(rec.id);
              if (!id) return [];
              return [{
                id,
                name: text(rec.name) ?? null,
                description: text(rec.description) ?? null,
              }];
            })
          : [],
        models_source: text(item.models_source) ?? null,
        supports_mcp: item.supports_mcp === true,
        supports_resume: item.supports_resume === true,
        supports_native_compact: item.supports_native_compact === true,
      },
    ];
  });
}

/** First provider that is locally ready/installed on the daemon host (falling back to installable ACP entries). */
export function firstAvailableProvider(providers: ProviderCapability[]): ProviderCapability | null {
  return (
    providers.find((provider) => provider.binary_available && provider.installed !== false)
    ?? providers.find((provider) => provider.binary_available)
    ?? null
  );
}

const PROVIDER_COLORS: Array<[RegExp, string]> = [
  [/claude/i, '#ff9f68'],
  [/codex|gpt/i, '#41d3a6'],
  [/gemini/i, '#a98bff'],
  [/opencode/i, '#53c6f5'],
  [/local|ollama|vllm/i, '#f48fc8'],
];

export function providerColor(providerId: string | null | undefined): string {
  if (!providerId) return '#7ea9c4';
  return PROVIDER_COLORS.find(([pattern]) => pattern.test(providerId))?.[1] ?? '#38bdf8';
}

/* ---------------------------------------------------------------------------------------------- */
/* Sandbox and trust                                                                               */
/* ---------------------------------------------------------------------------------------------- */

/** Canonical lowercase `tierN` id. Older spellings such as `Tier1OsSandbox` also resolve. */
export function normalizeSandboxTier(value: string | null | undefined): string {
  if (!value) return 'unknown';
  const match = /^tier[\s_-]?(\d)/i.exec(value.trim());
  return match ? `tier${match[1]}` : value.trim().toLowerCase();
}

export function sandboxTierColor(tier: string, available = true): string {
  if (!available) return '#94a3b8';
  switch (normalizeSandboxTier(tier)) {
    case 'tier0':
      return '#f59e0b';
    case 'tier1':
      return '#38bdf8';
    case 'tier2':
      return '#34d399';
    default:
      return '#a78bfa';
  }
}

export function sandboxTierShortName(tier: string): string {
  const id = normalizeSandboxTier(tier);
  const match = /^tier(\d)$/.exec(id);
  return match ? `Tier ${match[1]}` : id;
}

export function activeSandboxTierLabel(capabilities: SandboxCapabilitiesDto): string {
  const active = normalizeSandboxTier(capabilities.active_tier);
  return capabilities.tiers.find((tier) => normalizeSandboxTier(tier.tier) === active)?.label ?? sandboxTierShortName(active);
}

export const ACCESS_POLICIES: AccessPolicy[] = ['WORKSPACE_ONLY', 'ASK_FIRST', 'AUTONOMOUS_PR', 'FULL_AUTO_MERGE'];

export const ACCESS_POLICY_LABELS: Record<AccessPolicy, { label: string; hint: string }> = {
  WORKSPACE_ONLY: { label: 'Workspace only', hint: 'Limited to its own workspace' },
  ASK_FIRST: { label: 'Ask first', hint: 'Checks with you before risky actions' },
  AUTONOMOUS_PR: { label: 'Autonomous PRs', hint: 'May open pull requests on its own' },
  FULL_AUTO_MERGE: { label: 'Full auto-merge', hint: 'May merge without asking — the widest permission' },
};

export function accessPolicyLabel(policy: AccessPolicy | string): string {
  return ACCESS_POLICY_LABELS[policy as AccessPolicy]?.label ?? titleCase(policy);
}

export const DELEGATION_STRATEGIES: DelegationStrategy[] = ['DELEGATE_FIRST', 'BALANCED', 'DIRECT'];
export const DEFAULT_MAX_CHILD_SUMMARY_CHARS = 1_200;
export const MIN_MAX_CHILD_SUMMARY_CHARS = 256;
export const MAX_MAX_CHILD_SUMMARY_CHARS = 16_384;

export const DELEGATION_STRATEGY_LABELS: Record<DelegationStrategy, { label: string; hint: string }> = {
  DELEGATE_FIRST: {
    label: 'Delegate First (Thin Orchestrator)',
    hint: 'Delegates exploration, multi-file edits, tests, and reviews to child workers by default so parent context stays clean.',
  },
  BALANCED: {
    label: 'Balanced',
    hint: 'Handles small or tightly coupled edits directly; delegates parallel, cross-provider, or large tasks.',
  },
  DIRECT: {
    label: 'Direct',
    hint: 'Prefers handling tasks directly unless explicitly asked to delegate.',
  },
};

export function normalizeDelegationStrategy(value: unknown): DelegationStrategy {
  if (value === 'BALANCED' || value === 'DIRECT' || value === 'DELEGATE_FIRST') return value;
  return 'DELEGATE_FIRST';
}

export function clampMaxChildSummaryChars(value: unknown): number {
  if (
    value === null
    || value === undefined
    || typeof value === 'boolean'
    || (typeof value === 'string' && value.trim() === '')
  ) {
    return DEFAULT_MAX_CHILD_SUMMARY_CHARS;
  }
  const num = typeof value === 'number' ? value : Number(value);
  if (!Number.isFinite(num)) return DEFAULT_MAX_CHILD_SUMMARY_CHARS;
  return Math.min(MAX_MAX_CHILD_SUMMARY_CHARS, Math.max(MIN_MAX_CHILD_SUMMARY_CHARS, Math.round(num)));
}

/* ---------------------------------------------------------------------------------------------- */
/* Pairing codes                                                                                   */
/* ---------------------------------------------------------------------------------------------- */

export const PAIRING_CODE_LENGTH = 12;

/** Uppercases, strips separators, and applies the Crockford look-alike mapping (I/L→1, O→0). */
export function normalizePairingCode(value: string): string {
  return value
    .toUpperCase()
    .replace(/[IL]/g, '1')
    .replace(/O/g, '0')
    .replace(/[^0-9A-HJKMNP-TV-Z]/g, '')
    .slice(0, PAIRING_CODE_LENGTH);
}

export function groupPairingCode(value: string): string {
  return normalizePairingCode(value).match(/.{1,4}/g)?.join('-') ?? '';
}

/**
 * `GET /api/connect/devices` usually sends a `ConnectDeviceDto`, but some daemon paths expose the
 * raw device record (`id`, `label`, `scopes`, `key_fingerprint`). Accept both without inventing
 * verification data the daemon did not report.
 */
export function normalizeConnectDevice(raw: unknown): ConnectDeviceDto | null {
  if (!isRecord(raw)) return null;
  const deviceId = text(raw.device_id) ?? text(raw.id);
  if (!deviceId) return null;
  const scopes = Array.isArray(raw.scopes) ? raw.scopes : [];
  const scoped = ['full-access', 'task-delegate', 'approval-required'].find((scope) => scopes.includes(scope)) ?? 'read-only';
  const pairedVia = text(raw.paired_via);
  const sasFingerprint = text(raw.sas_fingerprint) ?? text(raw.sas);
  const pairingGeneration = typeof raw.pairing_generation === 'number' && Number.isFinite(raw.pairing_generation)
    ? raw.pairing_generation
    : null;
  const pairingStage = text(raw.pairing_stage);
  return {
    device_id: deviceId,
    name: text(raw.name) ?? text(raw.label) ?? 'Paired device',
    platform: text(raw.platform) ?? 'unknown',
    access_level: text(raw.access_level) ?? scoped,
    fingerprint: text(raw.fingerprint) ?? text(raw.key_fingerprint) ?? 'not reported',
    ...(pairedVia ? { paired_via: pairedVia } : {}),
    ...(Object.prototype.hasOwnProperty.call(raw, 'enrolled_at') ? { enrolled_at: text(raw.enrolled_at) } : {}),
    ...(Object.prototype.hasOwnProperty.call(raw, 'pairing_session_id') ? { pairing_session_id: text(raw.pairing_session_id) } : {}),
    ...(pairingGeneration !== null ? { pairing_generation: pairingGeneration } : {}),
    ...(pairingStage ? { pairing_stage: pairingStage } : {}),
    ...(Object.prototype.hasOwnProperty.call(raw, 'acknowledged_at') ? { acknowledged_at: text(raw.acknowledged_at) } : {}),
    ...(Object.prototype.hasOwnProperty.call(raw, 'ready_at') ? { ready_at: text(raw.ready_at) } : {}),
    ...(sasFingerprint ? { sas_fingerprint: sasFingerprint } : {}),
    last_seen_at: text(raw.last_seen_at),
    trust_state: text(raw.trust_state) ?? 'pending',
    revoked: raw.revoked === true || Boolean(raw.revoked_at) || raw.trust_state === 'revoked',
  };
}

/* ---------------------------------------------------------------------------------------------- */
/* Messages and paths                                                                              */
/* ---------------------------------------------------------------------------------------------- */

/** `202 {queued: true, mailbox_id}`: accepted, but not in the conversation until its turn starts. */
export function isQueuedReply(value: unknown): value is { queued: true; mailbox_id?: string } {
  return isRecord(value) && value.queued === true;
}

export function isThreadMessage(value: unknown): value is ThreadMessage {
  return (
    isRecord(value) &&
    typeof value.id === 'string' &&
    typeof value.thread_id === 'string' &&
    typeof value.role === 'string' &&
    typeof value.content === 'string'
  );
}

/** The daemon does not expand `~`, so a workspace must be a real absolute path. */
export function isAbsoluteWorkspacePath(value: string): boolean {
  const trimmed = value.trim();
  return /^\/[^/]/.test(trimmed) || /^[A-Za-z]:[\\/]./.test(trimmed) || /^\\\\[^\\]+\\./.test(trimmed);
}

export function pathSegments(value: string): string[] {
  return value.split(/[\\/]+/).filter(Boolean);
}

function titleCase(value: string): string {
  return value
    .toLowerCase()
    .split(/[_\s-]+/)
    .filter(Boolean)
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join(' ');
}
