import type { Tone } from '../../lib/status';
import type { HumanTakeoverDto, MissionDagDto, MissionDependencyDto, MissionItemDto } from '../../types/protocol';

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function readString(record: unknown, key: string): string | null {
  if (!isRecord(record)) return null;
  const value = record[key];
  return typeof value === 'string' && value.trim().length > 0 ? value : null;
}

function readNumber(record: unknown, key: string): number | null {
  if (!isRecord(record)) return null;
  const value = record[key];
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

function firstArray(...values: unknown[]): unknown[] | null {
  return values.find((value) => Array.isArray(value)) as unknown[] | null;
}

function objectRows(...values: unknown[]): Array<Record<string, unknown>> {
  const rows = firstArray(...values);
  return rows ? rows.filter(isRecord) : [];
}

/**
 * The canonical Wave 5 contract is `items`/`dependencies`, but older graph-shaped clients used
 * `nodes`/`edges`/`links`. Normalize at the panel boundary so neither spelling is ever rendered as demo data.
 */
export function normalizeMissionDagShape(dag: MissionDagDto): MissionDagDto {
  const record = dag as unknown as Record<string, unknown>;
  const items = objectRows(record.items, record.nodes) as unknown as MissionItemDto[];
  const dependencies = objectRows(record.dependencies, record.edges, record.links) as unknown as MissionDependencyDto[];
  const filePairs = objectRows(record.file_pairs, record.filePairs);
  const stuckSignals = objectRows(record.stuck_signals, record.stuckSignals);
  return { ...dag, items, dependencies, file_pairs: filePairs, stuck_signals: stuckSignals };
}

/** Optional layer labels supplied by graph-shaped DAG responses (`layers`), keyed by numeric rank. */
export function missionDagLayerLabels(dag: MissionDagDto): ReadonlyMap<number, string> {
  const layers = (dag as unknown as Record<string, unknown>).layers;
  const labels = new Map<number, string>();
  const add = (rank: number | null, label: string | null, fallbackRank: number) => {
    if (label) labels.set(rank ?? fallbackRank, label);
  };
  if (Array.isArray(layers)) {
    layers.forEach((layer, index) => {
      if (!isRecord(layer)) return;
      const rank = readNumber(layer, 'layer_index') ?? readNumber(layer, 'layer_rank') ?? readNumber(layer, 'index') ?? readNumber(layer, 'rank');
      add(rank, readString(layer, 'title') ?? readString(layer, 'name') ?? readString(layer, 'label'), index);
    });
  } else if (isRecord(layers)) {
    for (const [key, value] of Object.entries(layers)) {
      const rank = Number.parseInt(key, 10);
      if (!Number.isFinite(rank)) continue;
      const label = typeof value === 'string' ? value : readString(value, 'title') ?? readString(value, 'name') ?? readString(value, 'label');
      add(rank, label, rank);
    }
  }
  return labels;
}

export function humanizeWireStatus(value: string | null | undefined): string {
  if (!value) return 'Unknown';
  const humanized = value.toLowerCase().replaceAll('_', ' ');
  return humanized.charAt(0).toUpperCase() + humanized.slice(1);
}

/** Same wire text for the middle of a sentence, after a prefix such as “Verification”. */
export function humanizeWireStatusContinuation(value: string | null | undefined): string {
  const humanized = humanizeWireStatus(value);
  return humanized.charAt(0).toLowerCase() + humanized.slice(1);
}

export function itemLayerRank(item: MissionItemDto): number {
  if (typeof item.layer_rank === 'number' && Number.isFinite(item.layer_rank)) return item.layer_rank;
  const layerIndex = item['layer_index'];
  return typeof layerIndex === 'number' && Number.isFinite(layerIndex) ? layerIndex : 0;
}

export function isBlockedItemStatus(status: string | null | undefined): boolean {
  const normalized = (status ?? '').toUpperCase();
  return normalized.includes('BLOCKED') || normalized.includes('FAILED') || normalized.includes('STUCK') || normalized.includes('NEEDS_HUMAN');
}

export function isCompleteItemStatus(status: string | null | undefined): boolean {
  return (status ?? '').toUpperCase() === 'DONE';
}

export function isCancelledItemStatus(status: string | null | undefined): boolean {
  return (status ?? '').toUpperCase() === 'CANCELLED';
}

export function missionItemTone(status: string | null | undefined): Tone {
  const normalized = (status ?? '').toUpperCase();
  if (normalized === 'DONE') return 'good';
  if (isBlockedItemStatus(normalized)) return 'bad';
  if (normalized === 'CANCELLED') return 'idle';
  if (normalized.includes('VERIFY') || normalized.includes('REVIEW') || normalized.includes('HEAL') || normalized === 'REWORK') return 'iris';
  if (normalized === 'READY' || normalized === 'DISCOVERED' || normalized === 'CONTEXT_PREPARED' || normalized === 'OUT_OF_SYNC' || normalized === 'REPLANNING') return 'warn';
  return 'accent';
}

export function verificationTone(status: string | null | undefined): Tone {
  const normalized = (status ?? '').toUpperCase();
  if (normalized === 'PASSED' || normalized === 'WAIVED') return 'good';
  if (normalized === 'FAILED') return 'bad';
  if (normalized === 'RUNNING') return 'accent';
  return 'idle';
}

export interface MissionLayerGroup {
  rank: number;
  title: string;
  items: MissionItemDto[];
  completed: number;
  active: number;
  blocked: number;
  progress: number;
}

function layerTitle(rank: number, items: MissionItemDto[], suppliedLabel?: string): string {
  if (suppliedLabel) return /^layer\s/i.test(suppliedLabel) ? suppliedLabel : `Layer ${rank} · ${suppliedLabel}`;
  const parityLayer = items
    .map((item) => (isRecord(item.input) ? readString(item.input, 'parity_layer') : null))
    .find((value): value is string => Boolean(value));
  if (!parityLayer) return `Layer ${rank}`;
  const suffix = parityLayer
    .replace(/^LAYER_\d+_?/i, '')
    .toLowerCase()
    .split('_')
    .filter(Boolean)
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join(' ');
  return suffix ? `Layer ${rank} · ${suffix}` : `Layer ${rank}`;
}

/** Bottom-up means exactly what the runtime means: ascending layer rank, never visual convenience ordering. */
export function groupMissionItemsByLayer(items: MissionItemDto[], layerLabels: ReadonlyMap<number, string> = new Map()): MissionLayerGroup[] {
  const byRank = new Map<number, MissionItemDto[]>();
  for (const item of items) {
    const rank = itemLayerRank(item);
    byRank.set(rank, [...(byRank.get(rank) ?? []), item]);
  }
  return Array.from(byRank.entries())
    .sort(([a], [b]) => a - b)
    .map(([rank, layerItems]) => {
      const ordered = layerItems.slice().sort((a, b) => (b.priority ?? 0) - (a.priority ?? 0) || a.item_key.localeCompare(b.item_key));
      const completed = ordered.filter((item) => isCompleteItemStatus(item.status)).length;
      const blocked = ordered.filter((item) => isBlockedItemStatus(item.status)).length;
      const active = ordered.filter((item) => !isCompleteItemStatus(item.status) && !isCancelledItemStatus(item.status) && !isBlockedItemStatus(item.status)).length;
      return {
        rank,
        title: layerTitle(rank, ordered, layerLabels.get(rank)),
        items: ordered,
        completed,
        active,
        blocked,
        progress: ordered.length ? Math.round((completed / ordered.length) * 100) : 0,
      };
    });
}

export interface DependencyEntry {
  key: string;
  title: string | null;
  status: string;
  unresolved: boolean;
}

function dependencyChildKey(dependency: MissionDependencyDto): string | null {
  return (
    readString(dependency, 'item_key')
    ?? readString(dependency, 'mission_item_id')
    ?? readString(dependency, 'item_id')
    ?? readString(dependency, 'child_item_key')
    ?? readString(dependency, 'child_id')
    ?? readString(dependency, 'target_item_key')
    ?? readString(dependency, 'target')
  );
}

function dependencyParentKey(dependency: MissionDependencyDto): string | null {
  return (
    readString(dependency, 'depends_on_item_key')
    ?? readString(dependency, 'depends_on_mission_item_id')
    ?? readString(dependency, 'depends_on_item_id')
    ?? readString(dependency, 'depends_on')
    ?? readString(dependency, 'parent_item_key')
    ?? readString(dependency, 'parent_id')
    ?? readString(dependency, 'source_item_key')
    ?? readString(dependency, 'source')
  );
}

/** Merges the item's durable key list with explicit edge rows, then annotates each upstream blocker. */
export function dependencyEntries(
  item: MissionItemDto,
  items: MissionItemDto[],
  dependencies: MissionDependencyDto[],
): DependencyEntry[] {
  const keys = new Set((item.depends_on ?? []).filter((key) => typeof key === 'string' && key.trim().length > 0));
  for (const dependency of dependencies) {
    const child = dependencyChildKey(dependency);
    if (child !== item.item_key && child !== item.id) continue;
    const parent = dependencyParentKey(dependency);
    if (parent) keys.add(parent);
  }
  const byKey = new Map(items.map((candidate) => [candidate.item_key, candidate]));
  const byId = new Map(items.map((candidate) => [candidate.id, candidate]));
  return Array.from(keys)
    .sort((a, b) => a.localeCompare(b))
    .map((key) => {
      const upstream = byKey.get(key) ?? byId.get(key);
      const status = upstream?.status ?? 'UNKNOWN';
      return {
        key,
        title: upstream?.title ?? null,
        status,
        unresolved: !isCompleteItemStatus(status),
      };
    });
}

export interface SourceTargetPair {
  source: string;
  target: string;
}

function explicitPair(record: Record<string, unknown>): SourceTargetPair | null {
  const source = readString(record, 'source_path') ?? readString(record, 'source') ?? readString(record, 'from');
  const target = readString(record, 'target_path') ?? readString(record, 'target') ?? readString(record, 'to');
  return source && target ? { source, target } : null;
}

/** Prefers the daemon's exact file-pair ledger, with a conservative zip fallback for older DAG rows. */
export function filePairsForItem(item: MissionItemDto, filePairs: Array<Record<string, unknown>>): SourceTargetPair[] {
  const explicit = filePairs
    .filter((pair) => readString(pair, 'mission_item_id') === item.id || readString(pair, 'item_key') === item.item_key)
    .map(explicitPair)
    .filter((pair): pair is SourceTargetPair => Boolean(pair));
  if (explicit.length > 0) return explicit;

  const sources = item.source_paths ?? [];
  const targets = item.target_paths ?? [];
  if (sources.length === 0 || targets.length === 0) return [];
  if (sources.length === 1 || targets.length === 1) {
    return sources.flatMap((source) => targets.map((target) => ({ source, target })));
  }
  if (sources.length === targets.length) {
    return sources.map((source, index) => ({ source, target: targets[index] }));
  }
  return [];
}

export function describeEvidence(value: unknown): string {
  if (typeof value === 'string' && value.trim()) return value;
  if (isRecord(value)) {
    for (const key of ['message', 'reason', 'summary', 'detail', 'fingerprint']) {
      const text = readString(value, key);
      if (text) return text;
    }
  }
  if (value == null) return 'No reason recorded yet.';
  try {
    const encoded = JSON.stringify(value);
    return encoded.length > 180 ? `${encoded.slice(0, 177)}…` : encoded;
  } catch {
    return 'Unstructured blocker evidence.';
  }
}

export function takeoverIsActive(takeover: HumanTakeoverDto): boolean {
  return takeover.status === 'HANDOFF_PENDING' || takeover.status === 'HUMAN_CONTROL' || takeover.status === 'RESUME_RECONCILIATION';
}

export function compactJson(value: unknown): string {
  if (value == null) return 'null';
  if (typeof value === 'string') return value;
  try {
    const encoded = JSON.stringify(value, null, 2);
    return encoded.length > 1_200 ? `${encoded.slice(0, 1_197)}…` : encoded;
  } catch {
    return String(value);
  }
}
