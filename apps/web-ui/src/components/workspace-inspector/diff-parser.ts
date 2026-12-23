import type { AttentionItem, DelegatedTask, TurnCheckpoint } from '../../types/protocol';

export type DiffLineKind = 'add' | 'remove' | 'context' | 'meta';
export type DiffFileStatus = 'modified' | 'added' | 'deleted' | 'renamed';

export interface ParsedDiffLine {
  kind: DiffLineKind;
  /** Raw line content without the leading `+`, `-`, or ` ` prefix (meta lines keep full text). */
  text: string;
}

export interface ParsedDiffHunk {
  id: string;
  header: string;
  lines: ParsedDiffLine[];
}

export interface ParsedDiffFile {
  path: string;
  oldPath: string | null;
  status: DiffFileStatus;
  additions: number;
  deletions: number;
  hunks: ParsedDiffHunk[];
}

export interface ActiveDiffSource {
  label: string;
  unifiedDiff: string;
  files: ParsedDiffFile[];
  totalAdditions: number;
  totalDeletions: number;
  attentionItem: AttentionItem | null;
}

export type TouchedFileSource = 'diff' | 'checkpoint' | 'target';

export interface TouchedFileEntry {
  path: string;
  sources: TouchedFileSource[];
  status: DiffFileStatus | null;
  additions: number | null;
  deletions: number | null;
  diffFile: ParsedDiffFile | null;
}

export interface VerificationOutputEntry {
  id: string;
  label: string;
  status: string | null;
  command: string | null;
  output: string;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function stripGitPath(raw: string): string | null {
  let path = raw.trim();
  if (!path || path === '/dev/null') return null;
  if ((path.startsWith('"') && path.endsWith('"')) || (path.startsWith("'") && path.endsWith("'"))) {
    path = path.slice(1, -1);
  }
  if (path.startsWith('a/') || path.startsWith('b/')) {
    path = path.slice(2);
  }
  return path || null;
}

function parseDiffGitHeader(line: string): { oldPath: string | null; newPath: string | null } {
  const match = /^diff --git (\S+) (\S+)$/.exec(line);
  if (!match) return { oldPath: null, newPath: null };
  return {
    oldPath: stripGitPath(match[1]),
    newPath: stripGitPath(match[2]),
  };
}

function inferFileStatus(oldPath: string | null, newPath: string | null, renamed: boolean): DiffFileStatus {
  if (renamed) return 'renamed';
  if (!oldPath && newPath) return 'added';
  if (oldPath && !newPath) return 'deleted';
  return 'modified';
}

function formatUnknownOutput(value: unknown): string | null {
  if (typeof value === 'string') {
    const trimmed = value.trim();
    return trimmed.length > 0 ? value : null;
  }
  if (Array.isArray(value)) {
    const lines = value.filter((item): item is string => typeof item === 'string');
    if (lines.length === value.length && lines.length > 0) {
      return lines.join('\n');
    }
  }
  if (value !== null && value !== undefined) {
    try {
      const json = JSON.stringify(value, null, 2);
      return json && json !== '{}' && json !== '[]' ? json : null;
    } catch {
      return null;
    }
  }
  return null;
}

function firstStringField(record: Record<string, unknown>, keys: readonly string[]): string | null {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === 'string' && value.trim().length > 0) {
      return value;
    }
  }
  return null;
}

/**
 * Parses a git unified diff into per-file sections with hunk lines and exact `+`/`-` counts.
 * Respects hunk line budgets so body lines beginning with `+++` or `---` are never misread
 * as file headers.
 */
export function parseUnifiedDiff(diff: string): ParsedDiffFile[] {
  if (!diff.trim()) return [];

  const files: ParsedDiffFile[] = [];
  let current: ParsedDiffFile | null = null;
  let currentHunk: ParsedDiffHunk | null = null;
  let pendingOldPath: string | null = null;
  let pendingNewPath: string | null = null;
  let pendingRenamed = false;
  let hasExplicitOldNull = false;
  let hasExplicitNewNull = false;
  let oldLeft = 0;
  let newLeft = 0;
  let hunkSeq = 0;

  const flushHunk = () => {
    if (current && currentHunk) {
      current.hunks.push(currentHunk);
      currentHunk = null;
    }
  };

  const flushFile = () => {
    flushHunk();
    if (!current) return;
    current.status = inferFileStatus(
      hasExplicitOldNull ? null : current.oldPath,
      hasExplicitNewNull ? null : current.path,
      pendingRenamed,
    );
    files.push(current);
    current = null;
    pendingOldPath = null;
    pendingNewPath = null;
    pendingRenamed = false;
    hasExplicitOldNull = false;
    hasExplicitNewNull = false;
    oldLeft = 0;
    newLeft = 0;
  };

  const ensureFile = (path: string, oldPath: string | null): ParsedDiffFile => {
    if (current && current.path === path) return current;
    if (current && current.path !== path && current.hunks.length === 0) {
      current.path = path;
      if (oldPath !== null) current.oldPath = oldPath;
      return current;
    }
    if (current) flushFile();
    current = {
      path,
      oldPath,
      status: 'modified',
      additions: 0,
      deletions: 0,
      hunks: [],
    };
    return current;
  };

  for (const raw of diff.split(/\r?\n/)) {
    const first = raw[0];

    if (currentHunk && first === '\\') {
      currentHunk.lines.push({ kind: 'meta', text: raw });
      continue;
    }

    const isBodyRow = first === '+' || first === '-' || first === ' ' || raw === '';
    if (current && currentHunk && isBodyRow && (oldLeft > 0 || newLeft > 0)) {
      if (first === '+') {
        newLeft -= 1;
        current.additions += 1;
        currentHunk.lines.push({ kind: 'add', text: raw.slice(1) });
      } else if (first === '-') {
        oldLeft -= 1;
        current.deletions += 1;
        currentHunk.lines.push({ kind: 'remove', text: raw.slice(1) });
      } else {
        oldLeft -= 1;
        newLeft -= 1;
        currentHunk.lines.push({ kind: 'context', text: raw.startsWith(' ') ? raw.slice(1) : raw });
      }
      continue;
    }

    if (raw.startsWith('diff --git ')) {
      flushFile();
      const header = parseDiffGitHeader(raw);
      pendingOldPath = header.oldPath;
      pendingNewPath = header.newPath;
      if (header.newPath ?? header.oldPath) {
        current = {
          path: header.newPath ?? header.oldPath ?? 'unknown',
          oldPath: header.oldPath,
          status: 'modified',
          additions: 0,
          deletions: 0,
          hunks: [],
        };
      }
      continue;
    }

    if (raw.startsWith('new file mode ')) {
      hasExplicitOldNull = true;
      continue;
    }

    if (raw.startsWith('deleted file mode ')) {
      hasExplicitNewNull = true;
      continue;
    }

    if (raw.startsWith('rename from ')) {
      pendingRenamed = true;
      pendingOldPath = raw.slice('rename from '.length).trim() || pendingOldPath;
      if (current) current.oldPath = pendingOldPath;
      continue;
    }

    if (raw.startsWith('rename to ')) {
      pendingRenamed = true;
      pendingNewPath = raw.slice('rename to '.length).trim() || pendingNewPath;
      if (current && pendingNewPath) current.path = pendingNewPath;
      continue;
    }

    if (raw.startsWith('--- ')) {
      flushHunk();
      const rawOld = raw.slice(4).trim();
      if (rawOld === '/dev/null') {
        hasExplicitOldNull = true;
        pendingOldPath = null;
      } else {
        pendingOldPath = stripGitPath(rawOld);
      }
      if (current) current.oldPath = hasExplicitOldNull ? null : pendingOldPath;
      continue;
    }

    if (raw.startsWith('+++ ')) {
      flushHunk();
      const rawNew = raw.slice(4).trim();
      if (rawNew === '/dev/null') {
        hasExplicitNewNull = true;
        pendingNewPath = null;
      } else {
        pendingNewPath = stripGitPath(rawNew);
      }
      const resolvedPath = pendingNewPath ?? pendingOldPath;
      if (resolvedPath) {
        ensureFile(resolvedPath, hasExplicitOldNull ? null : pendingOldPath);
      }
      continue;
    }

    if (raw.startsWith('@@')) {
      flushHunk();
      const counts = /^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@/.exec(raw);
      oldLeft = counts ? (counts[1] === undefined ? 1 : Number(counts[1])) : Number.POSITIVE_INFINITY;
      newLeft = counts ? (counts[2] === undefined ? 1 : Number(counts[2])) : Number.POSITIVE_INFINITY;
      if (!current) {
        const fallbackPath = pendingNewPath ?? pendingOldPath ?? 'patch';
        ensureFile(fallbackPath, pendingOldPath);
      }
      currentHunk = {
        id: `hunk-${hunkSeq++}`,
        header: raw,
        lines: [],
      };
      continue;
    }
  }

  flushFile();
  return files;
}

/** Picks the newest checkpoint diff or falls back to an attention item carrying diff evidence. */
export function selectActiveDiffSource(
  checkpoints: TurnCheckpoint[],
  attentionItems: AttentionItem[],
): ActiveDiffSource | null {
  const orderedCheckpoints = [...checkpoints].sort(
    (a, b) => b.turn_seq - a.turn_seq || Date.parse(b.created_at) - Date.parse(a.created_at),
  );

  for (const checkpoint of orderedCheckpoints) {
    if (checkpoint.unified_diff && checkpoint.unified_diff.trim().length > 0) {
      const files = parseUnifiedDiff(checkpoint.unified_diff);
      const pendingDiffApproval = attentionItems.find(
        (item) => !item.resolved_at && item.kind === 'DIFF_APPROVAL',
      ) ?? null;
      return {
        label: `Turn ${checkpoint.turn_seq} checkpoint`,
        unifiedDiff: checkpoint.unified_diff,
        files,
        totalAdditions: files.reduce((sum, file) => sum + file.additions, 0),
        totalDeletions: files.reduce((sum, file) => sum + file.deletions, 0),
        attentionItem: pendingDiffApproval,
      };
    }
  }

  const orderedAttention = [...attentionItems].sort((a, b) => {
    const aOpen = a.resolved_at ? 1 : 0;
    const bOpen = b.resolved_at ? 1 : 0;
    if (aOpen !== bOpen) return aOpen - bOpen;
    return Date.parse(b.created_at) - Date.parse(a.created_at);
  });

  for (const item of orderedAttention) {
    if (!isRecord(item.context)) continue;
    const unifiedDiff = firstStringField(item.context, ['unified_diff', 'unifiedDiff', 'diff', 'patch']);
    if (!unifiedDiff) continue;
    const files = parseUnifiedDiff(unifiedDiff);
    return {
      label: item.kind === 'DIFF_APPROVAL' ? 'Pending diff approval' : item.title,
      unifiedDiff,
      files,
      totalAdditions: files.reduce((sum, file) => sum + file.additions, 0),
      totalDeletions: files.reduce((sum, file) => sum + file.deletions, 0),
      attentionItem: item.resolved_at ? null : item,
    };
  }

  return null;
}

/** Collects deduplicated touched file entries across parsed diffs, checkpoints, and delegated tasks. */
export function extractTouchedFiles(
  diffFiles: ParsedDiffFile[],
  checkpoints: TurnCheckpoint[],
  delegatedTasks: DelegatedTask[],
): TouchedFileEntry[] {
  const byPath = new Map<string, TouchedFileEntry>();

  const ensure = (rawPath: string): TouchedFileEntry | null => {
    const path = rawPath.trim();
    if (!path) return null;
    const existing = byPath.get(path);
    if (existing) return existing;
    const created: TouchedFileEntry = {
      path,
      sources: [],
      status: null,
      additions: null,
      deletions: null,
      diffFile: null,
    };
    byPath.set(path, created);
    return created;
  };

  const addSource = (entry: TouchedFileEntry, source: TouchedFileSource) => {
    if (!entry.sources.includes(source)) {
      entry.sources.push(source);
    }
  };

  for (const file of diffFiles) {
    const entry = ensure(file.path);
    if (!entry) continue;
    addSource(entry, 'diff');
    entry.status = file.status;
    entry.additions = file.additions;
    entry.deletions = file.deletions;
    entry.diffFile = file;
  }

  for (const checkpoint of checkpoints) {
    for (const filePath of checkpoint.changed_files) {
      const entry = ensure(filePath);
      if (entry) addSource(entry, 'checkpoint');
    }
  }

  for (const task of delegatedTasks) {
    for (const targetPath of task.target_paths) {
      const entry = ensure(targetPath);
      if (entry) addSource(entry, 'target');
    }
  }

  return Array.from(byPath.values());
}

/** Collects plain-text command/verification logs from delegated tasks and attention context payloads. */
export function extractVerificationOutputs(
  delegatedTasks: DelegatedTask[],
  attentionItems: AttentionItem[],
): VerificationOutputEntry[] {
  const outputs: VerificationOutputEntry[] = [];

  for (const task of delegatedTasks) {
    const command = task.verify_command?.trim() || null;
    const outputJson = formatUnknownOutput(task.output_json);
    if (!command && !outputJson) continue;
    outputs.push({
      id: `task:${task.id}`,
      label: task.title,
      status: task.work_state,
      command,
      output: outputJson ?? (command ? `$ ${command}\n(No stdout/stderr captured yet)` : ''),
    });
  }

  for (const item of attentionItems) {
    if (!isRecord(item.context)) continue;
    const command = firstStringField(item.context, ['command', 'verify_command', 'verifyCommand', 'cmd']);
    const parts: string[] = [];
    const stdout = formatUnknownOutput(item.context.stdout);
    const stderr = formatUnknownOutput(item.context.stderr);
    const output = formatUnknownOutput(item.context.output ?? item.context.logs ?? item.context.evidence);
    if (output) parts.push(output);
    if (stdout && stdout !== output) parts.push(stdout);
    if (stderr && stderr !== output) parts.push(stderr);
    const combined = parts.join('\n').trim();
    if (!command && !combined) continue;
    outputs.push({
      id: `attention:${item.id}`,
      label: item.title,
      status: item.resolved_at ? 'resolved' : item.kind,
      command,
      output: combined || (command ? `$ ${command}` : ''),
    });
  }

  return outputs;
}
