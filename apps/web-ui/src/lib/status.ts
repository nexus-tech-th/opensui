import type { AgentStatus, AttentionItem, AttentionKind } from '../types/protocol';

/** Maps onto `.status-dot[data-tone]` and `.chip[data-tone]`. */
export type Tone = 'good' | 'accent' | 'warn' | 'bad' | 'iris' | 'sleep' | 'idle';

const STATUS_TONES: Record<AgentStatus, { tone: Tone; pulse: boolean }> = {
  IDLE: { tone: 'good', pulse: false },
  PAUSED: { tone: 'sleep', pulse: false },
  ROUTINE_CHECKING: { tone: 'accent', pulse: true },
  PLANNING: { tone: 'accent', pulse: true },
  CODING: { tone: 'accent', pulse: true },
  VERIFYING: { tone: 'accent', pulse: true },
  SELF_HEALING: { tone: 'warn', pulse: true },
  COMPACTING: { tone: 'accent', pulse: true },
  WAITING_FOR_CHILDREN: { tone: 'accent', pulse: true },
  WAITING_TEAMMATE: { tone: 'accent', pulse: false },
  FAILOVER_SWITCHING: { tone: 'warn', pulse: true },
  RATE_LIMIT_WAITING: { tone: 'warn', pulse: false },
  NEEDS_YOU: { tone: 'warn', pulse: true },
  NEEDS_REVIEW: { tone: 'iris', pulse: false },
  HUMAN_TAKEOVER: { tone: 'iris', pulse: false },
};

export function statusTone(status: AgentStatus): { tone: Tone; pulse: boolean } {
  return STATUS_TONES[status] ?? { tone: 'idle', pulse: false };
}

/** Lower is more urgent: a held command or a finished diff blocks real work right now. */
const ATTENTION_PRIORITY: Record<AttentionKind, number> = {
  DEVICE_PAIRING: 0,
  COMMAND_APPROVAL: 0,
  PLAYBOOK_GATE: 0,
  DIFF_APPROVAL: 1,
  SECRET_REQUEST: 2,
  BUILD_BLOCKER: 3,
  ARCHITECTURE_QUESTION: 4,
};

/** Most urgent first; ties keep the daemon's order. Unknown kinds sit mid-queue, never last. */
export function sortAttention(items: AttentionItem[]): AttentionItem[] {
  const rank = (item: AttentionItem) => ATTENTION_PRIORITY[item.kind] ?? 2.5;
  return items
    .map((item, index) => ({ item, index }))
    .sort((a, b) => rank(a.item) - rank(b.item) || a.index - b.index)
    .map((entry) => entry.item);
}

export function riskTone(risk: string): Tone {
  const normalized = risk.toLowerCase();
  if (normalized.includes('high') || normalized.includes('critical')) return 'bad';
  if (normalized.includes('medium') || normalized.includes('moderate')) return 'warn';
  if (normalized.includes('low')) return 'good';
  return 'idle';
}

export function checksTone(checks: string): Tone {
  const normalized = checks.toLowerCase();
  if (normalized.includes('pass') || normalized.includes('success')) return 'good';
  if (normalized.includes('fail') || normalized.includes('error')) return 'bad';
  return 'accent';
}
