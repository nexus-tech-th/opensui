import type { ForgePrGuideDto } from '../../types/protocol';

/** Runtime guide payloads are forward-compatible: the simple DTO is guaranteed, while newer
 * daemons may include the rich Rust `ReviewGuide` projection and diff-hunk evidence. */
type RecordValue = Record<string, unknown>;

function isRecord(value: unknown): value is RecordValue {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function asArray(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function asString(value: unknown): string | null {
  return typeof value === 'string' && value.trim() ? value : null;
}

function asNumber(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

function asBoolean(value: unknown): boolean | null {
  return typeof value === 'boolean' ? value : null;
}

function firstString(record: RecordValue, keys: string[]): string | null {
  for (const key of keys) {
    const value = asString(record[key]);
    if (value) return value;
  }
  return null;
}

function firstNumber(record: RecordValue, keys: string[]): number | null {
  for (const key of keys) {
    const value = asNumber(record[key]);
    if (value !== null) return value;
  }
  return null;
}

function firstNonNegativeNumber(record: RecordValue, keys: string[]): number | null {
  const value = firstNumber(record, keys);
  return value !== null && value >= 0 ? value : null;
}

/** Counts (files, lines, checks) are exact facts: only non-negative safe integers qualify. */
function firstCount(record: RecordValue, keys: string[]): number | null {
  const value = firstNumber(record, keys);
  return value !== null && Number.isSafeInteger(value) && value >= 0 ? value : null;
}

/** A review estimate must be a real, positive duration; zero or nonsense reads as unknown. */
export function reviewSeconds(value: unknown): number | null {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) return null;
  const rounded = Math.round(value);
  return rounded > 0 && Number.isSafeInteger(rounded) ? rounded : null;
}

function firstReviewSeconds(record: RecordValue, keys: string[]): number | null {
  for (const key of keys) {
    const value = reviewSeconds(asNumber(record[key]));
    if (value !== null) return value;
  }
  return null;
}

export interface GuideCoverageView {
  complete: boolean | null;
  changedFiles: number | null;
  coveredFiles: number | null;
  generatedExcluded: number | null;
  generatedExcludedFiles: string[];
}

export interface GuideEvidenceView {
  status: 'ready' | 'degraded';
  hasInlineHunks: boolean;
  hasCitations: boolean;
  coverage: GuideCoverageView;
  evidenceState: string | null;
  stale: boolean;
  headSha: string | null;
  generatedAt: string | null;
  guideVersion: number | null;
  summary: string;
  mergeRecommendation: string | null;
  confidence: string | null;
  estimatedReviewSeconds: number | null;
  riskLevel: string;
}

export type DiffLineKind = 'add' | 'remove' | 'context' | 'meta';

export interface GuideDiffLineView {
  kind: DiffLineKind;
  text: string;
  oldLine?: number;
  newLine?: number;
}

export interface GuideDiffHunkView {
  id: string;
  header: string;
  lines: GuideDiffLineView[];
}

export interface GuideCitationView {
  side: string | null;
  start: number | null;
  end: number | null;
  caption: string;
}

export interface GuideNoteView {
  line: number | null;
  title: string;
  body: string;
}

export interface GuideFileStepView {
  order: number | null;
  title: string;
  explanation: string;
  riskNote: string | null;
}

export interface GuideFileView {
  key: string;
  path: string;
  order: number;
  risk: string | null;
  riskWhy: string | null;
  status: string | null;
  additions: number | null;
  deletions: number | null;
  rationale: string | null;
  mechanical: boolean;
  steps: GuideFileStepView[];
  hunks: GuideDiffHunkView[];
  citations: GuideCitationView[];
  notes: GuideNoteView[];
}

export interface RiskHeatmapView {
  area: string;
  risk: string;
  why: string;
  files: string[];
}

export interface VerificationCommandView {
  cmd: string;
  status: string;
  evidence: string;
}

export interface VerificationView {
  commands: VerificationCommandView[];
  ciPassing: number | null;
  ciPending: number | null;
  ciFailed: number | null;
  coverageNotes: string | null;
  visualEvidence: Array<{ kind: string; path: string; caption: string }>;
}

export interface MechanicalGroupView {
  title: string;
  pattern: string;
  files: string[];
}

export interface NormalizedPrGuide {
  evidence: GuideEvidenceView;
  files: GuideFileView[];
  riskHeatmap: RiskHeatmapView[];
  architectureFlow: string[];
  verification: VerificationView;
  mechanicalGroups: MechanicalGroupView[];
  unresolvedQuestions: string[];
}

function lineFromPrefix(raw: string): GuideDiffLineView {
  if (raw.startsWith('+')) return { kind: 'add', text: raw.slice(1) };
  if (raw.startsWith('-')) return { kind: 'remove', text: raw.slice(1) };
  if (raw.startsWith('\\')) return { kind: 'meta', text: raw };
  if (raw.startsWith(' ')) return { kind: 'context', text: raw.slice(1) };
  return { kind: 'context', text: raw };
}

function normalizeDiffLine(value: unknown): GuideDiffLineView | null {
  if (typeof value === 'string') return lineFromPrefix(value);
  if (!isRecord(value)) return null;
  const raw = firstString(value, ['text', 'content', 'line', 'value', 'code']);
  if (raw === null) return null;
  const explicit = (firstString(value, ['kind', 'type', 'change', 'line_kind']) ?? '').toLowerCase();
  let line = lineFromPrefix(raw);
  if (explicit.includes('add') || explicit === 'plus') line = { ...line, kind: 'add' };
  else if (explicit.includes('remov') || explicit.includes('delet') || explicit === 'minus') line = { ...line, kind: 'remove' };
  else if (explicit.includes('context') || explicit.includes('unchanged')) line = { ...line, kind: 'context' };
  else if (explicit.includes('meta') || explicit.includes('header')) line = { ...line, kind: 'meta' };
  const oldLine = firstNumber(value, ['old_line', 'oldLine', 'old_lineno', 'oldLineNumber']);
  const newLine = firstNumber(value, ['new_line', 'newLine', 'new_lineno', 'newLineNumber']);
  return {
    ...line,
    ...(oldLine !== null ? { oldLine } : {}),
    ...(newLine !== null ? { newLine } : {}),
  };
}

function synthesizedHunkHeader(record: RecordValue): string | null {
  const oldStart = firstNumber(record, ['old_start', 'oldStart']);
  const oldLines = firstNumber(record, ['old_lines', 'oldLines']);
  const newStart = firstNumber(record, ['new_start', 'newStart']);
  const newLines = firstNumber(record, ['new_lines', 'newLines']);
  if (oldStart === null || newStart === null) return null;
  const oldCount = oldLines ?? 1;
  const newCount = newLines ?? 1;
  const section = firstString(record, ['section', 'context', 'caption']);
  return `@@ -${oldStart},${oldCount} +${newStart},${newCount} @@${section ? ` ${section}` : ''}`;
}

function normalizeHunks(value: unknown): GuideDiffHunkView[] {
  return asArray(value).flatMap((entry, index): GuideDiffHunkView[] => {
    if (typeof entry === 'string') {
      const rows = entry.split(/\r?\n/).filter(Boolean);
      const hunks: GuideDiffHunkView[] = [];
      let header: string | null = null;
      let lines: GuideDiffLineView[] = [];
      const flush = () => {
        if (!header) return;
        hunks.push({ id: `hunk-${index}-${hunks.length}`, header, lines });
        header = null;
        lines = [];
      };
      for (const row of rows) {
        if (row.startsWith('@@')) {
          flush();
          header = row;
        } else if (header) {
          const line = normalizeDiffLine(row);
          if (line) lines.push(line);
        }
      }
      flush();
      return hunks;
    }
    if (!isRecord(entry)) return [];
    const nested = entry.lines ?? entry.diff_lines ?? entry.hunk_lines ?? entry.changes;
    const embeddedPatch = firstString(entry, ['patch', 'diff', 'unified_diff', 'unifiedDiff', 'hunk']);
    if (!Array.isArray(nested) && embeddedPatch) {
      return normalizeHunks([embeddedPatch]).map((hunk, patchIndex) => ({
        ...hunk,
        id: `${firstString(entry, ['id']) ?? `hunk-${index}`}-${patchIndex}`,
      }));
    }
    if (typeof nested === 'string') {
      return normalizeHunks([nested]).map((hunk, patchIndex) => ({
        ...hunk,
        id: `${firstString(entry, ['id']) ?? `hunk-${index}`}-${patchIndex}`,
      }));
    }
    const rawLines = asArray(nested);
    let header = firstString(entry, ['header', 'hunk_header', 'range', 'heading']) ?? synthesizedHunkHeader(entry);
    const hasInlineHeader = !header && typeof rawLines[0] === 'string' && rawLines[0].startsWith('@@');
    const contentRows = hasInlineHeader ? rawLines.slice(1) : rawLines;
    if (!header && hasInlineHeader) header = rawLines[0] as string;
    const lines = contentRows
      .map(normalizeDiffLine)
      .filter((line): line is GuideDiffLineView => line !== null);
    if (!header && lines.length === 0) return [];
    return [{
      id: firstString(entry, ['id']) ?? `hunk-${index}`,
      header: header ?? '@@ diff hunk @@',
      lines,
    }];
  });
}

function hunksFromContainer(record: RecordValue): GuideDiffHunkView[] {
  const direct = record.diff_hunks ?? record.diffHunks ?? record.hunks;
  if (Array.isArray(direct)) return normalizeHunks(direct);
  if (isRecord(direct)) return normalizeHunks([direct]);
  return normalizeHunks(record.diff_hunk ? [record.diff_hunk] : []);
}

function collectHunksByPath(value: unknown): Map<string, GuideDiffHunkView[]> {
  const out = new Map<string, GuideDiffHunkView[]>();
  const add = (path: string, hunks: GuideDiffHunkView[]) => {
    if (!path || hunks.length === 0) return;
    out.set(path, [...(out.get(path) ?? []), ...hunks]);
  };

  if (Array.isArray(value)) {
    for (const entry of value) {
      if (!isRecord(entry)) continue;
      const path = firstString(entry, ['path', 'file_path', 'file', 'filename']);
      if (!path) continue;
      add(path, normalizeHunks([entry]));
    }
    return out;
  }

  if (!isRecord(value)) return out;
  for (const [path, entry] of Object.entries(value)) {
    if (Array.isArray(entry)) {
      if (entry.every((line) => typeof line === 'string')) add(path, normalizeHunks([entry.join('\n')]));
      else add(path, normalizeHunks(entry));
    } else if (isRecord(entry)) add(path, normalizeHunks([entry]));
  }
  return out;
}

function stripGitPath(raw: string): string | null {
  let path = raw.trim();
  if (!path || path === '/dev/null') return null;
  if ((path.startsWith('"') && path.endsWith('"')) || (path.startsWith("'") && path.endsWith("'"))) {
    path = path.slice(1, -1);
  }
  if (path.startsWith('a/') || path.startsWith('b/')) path = path.slice(2);
  return path || null;
}

/** Parse a unified diff into per-file hunk lines without ever inventing missing evidence. */
export function parseUnifiedDiffHunks(diff: string): Map<string, GuideDiffHunkView[]> {
  const out = new Map<string, GuideDiffHunkView[]>();
  let currentPath: string | null = null;
  let oldPath: string | null = null;
  let hunk: GuideDiffHunkView | null = null;
  let hunkIndex = 0;

  const flushHunk = () => {
    if (!currentPath || !hunk) return;
    const existing = out.get(currentPath) ?? [];
    existing.push(hunk);
    out.set(currentPath, existing);
    hunk = null;
  };

  // Remaining old/new rows of the open hunk, from its "@@ -a,b +c,d @@" header.
  let oldLeft = 0;
  let newLeft = 0;

  for (const raw of diff.split(/\r?\n/)) {
    const prefix = raw[0];
    if (hunk && prefix === '\\') {
      hunk.lines.push(lineFromPrefix(raw));
      continue;
    }
    // Inside a hunk body every row is classified by its first column, so "---x" is a removed "--x"
    // and "+++x" an added "++x" (decrements, increments, SQL comments), never a file header.
    const bodyRow = prefix === ' ' || prefix === '+' || prefix === '-' || raw === '';
    if (hunk && bodyRow && (oldLeft > 0 || newLeft > 0)) {
      if (prefix === '-') oldLeft -= 1;
      else if (prefix === '+') newLeft -= 1;
      else {
        oldLeft -= 1;
        newLeft -= 1;
      }
      hunk.lines.push(lineFromPrefix(raw));
      continue;
    }
    if (raw.startsWith('diff --git ')) {
      flushHunk();
      currentPath = null;
      oldPath = null;
      continue;
    }
    if (raw.startsWith('--- ')) {
      flushHunk();
      oldPath = stripGitPath(raw.slice(4));
      continue;
    }
    if (raw.startsWith('+++ ')) {
      flushHunk();
      currentPath = stripGitPath(raw.slice(4)) ?? oldPath;
      continue;
    }
    if (raw.startsWith('@@')) {
      flushHunk();
      const counts = /^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@/.exec(raw);
      // A header without counts cannot bound its body; read until the next header instead.
      oldLeft = counts ? (counts[1] === undefined ? 1 : Number(counts[1])) : Number.POSITIVE_INFINITY;
      newLeft = counts ? (counts[2] === undefined ? 1 : Number(counts[2])) : Number.POSITIVE_INFINITY;
      if (currentPath) hunk = { id: `unified-${hunkIndex++}`, header: raw, lines: [] };
      continue;
    }
  }
  flushHunk();
  return out;
}

function normalizeRiskHeatmap(value: unknown): RiskHeatmapView[] {
  return asArray(value).flatMap((entry) => {
    if (!isRecord(entry)) return [];
    const area = firstString(entry, ['area', 'title']) ?? 'Unknown area';
    const risk = firstString(entry, ['risk', 'risk_level']) ?? 'unknown';
    const why = firstString(entry, ['why', 'reason', 'note']) ?? '';
    const files = asArray(entry.files).filter((file): file is string => typeof file === 'string');
    return [{ area, risk, why, files }];
  });
}

function riskFromText(text: string | null): string | null {
  if (!text) return null;
  const match = /\b(high|medium|low)\s+risk\b/i.exec(text);
  return match ? match[1].toLowerCase() : null;
}

/**
 * Rust guide stops compress per-file facts into notes such as
 * "high risk parser core; status modified; +2/-1". Recover those measured facts instead of
 * leaving the mobile file tour looking unmeasured even though the daemon supplied them.
 */
function fileFactsFromText(text: string | null): { status: string | null; additions: number | null; deletions: number | null } {
  if (!text) return { status: null, additions: null, deletions: null };
  const match = /\bstatus\s+([a-z0-9_ -]+?)\s*;\s*\+(\d+)\s*\/\s*[−-](\d+)\b/i.exec(text);
  if (!match) return { status: null, additions: null, deletions: null };
  const additions = Number(match[2]);
  const deletions = Number(match[3]);
  return {
    status: match[1].trim() || null,
    // Hundreds of digits parse to Infinity or lose precision; that is not a measured fact.
    additions: Number.isSafeInteger(additions) ? additions : null,
    deletions: Number.isSafeInteger(deletions) ? deletions : null,
  };
}

function applyFileFacts(file: GuideFileView, text: string | null) {
  const facts = fileFactsFromText(text);
  file.status ??= facts.status;
  file.additions ??= facts.additions;
  file.deletions ??= facts.deletions;
}

function normalizeCitation(value: unknown): GuideCitationView | null {
  if (!isRecord(value)) return null;
  // A citation is evidence only when it points at real lines on a real side of the diff. A bare
  // path, an open-ended range or a side other than the guide engine's `old`/`new` must not count
  // towards a "ready" guide.
  const rawSide = firstString(value, ['side'])?.trim().toLowerCase();
  const side = rawSide === 'old' || rawSide === 'new' ? rawSide : null;
  const start = firstCount(value, ['start', 'start_line', 'startLine']);
  const end = firstCount(value, ['end', 'end_line', 'endLine']) ?? start;
  if (!side || start === null || start < 1 || end === null || end < start) return null;
  return {
    side,
    start,
    end,
    caption: firstString(value, ['caption', 'title', 'note']) ?? 'Diff citation',
  };
}

function normalizeNote(value: unknown): GuideNoteView | null {
  if (!isRecord(value)) return null;
  const body = firstString(value, ['body', 'text', 'note', 'evidence']);
  if (!body) return null;
  return {
    line: firstNumber(value, ['line', 'line_number', 'lineNumber']),
    title: firstString(value, ['title', 'kind']) ?? 'Diff evidence',
    body,
  };
}

function createFile(path: string, order: number): GuideFileView {
  return {
    key: path || 'general-review-step',
    path,
    order,
    risk: null,
    riskWhy: null,
    status: null,
    additions: null,
    deletions: null,
    rationale: null,
    mechanical: false,
    steps: [],
    hunks: [],
    citations: [],
    notes: [],
  };
}

function appendHunks(file: GuideFileView, hunks: GuideDiffHunkView[]) {
  const identity = (hunk: GuideDiffHunkView) => `${hunk.header}\u001f${hunk.lines.map((line) => `${line.kind}:${line.text}`).join('\u001f')}`;
  const seen = new Set(file.hunks.map(identity));
  for (const candidate of hunks) {
    const key = identity(candidate);
    if (seen.has(key)) continue;
    seen.add(key);
    file.hunks.push({ ...candidate, id: `${file.key}-${file.hunks.length}-${candidate.id}` });
  }
}

function pushUnique<T>(items: T[], item: T, key: (value: T) => string) {
  if (items.some((existing) => key(existing) === key(item))) return;
  items.push(item);
}

function normalizeVerification(value: unknown): VerificationView {
  const proof = isRecord(value) ? value : {};
  const ci = isRecord(proof.ci_summary) ? proof.ci_summary : isRecord(proof.ciSummary) ? proof.ciSummary : {};
  return {
    commands: asArray(proof.commands).flatMap((entry) => {
      if (!isRecord(entry)) return [];
      const cmd = firstString(entry, ['cmd', 'command']);
      if (!cmd) return [];
      return [{
        cmd,
        status: firstString(entry, ['status', 'state']) ?? 'unknown',
        evidence: firstString(entry, ['evidence', 'output', 'summary']) ?? '',
      }];
    }),
    ciPassing: firstCount(ci, ['required_passing', 'requiredPassing', 'passing']),
    ciPending: firstCount(ci, ['required_pending', 'requiredPending', 'pending']),
    ciFailed: firstCount(ci, ['required_failed', 'requiredFailed', 'failed']),
    coverageNotes: firstString(proof, ['coverage_notes', 'coverageNotes']),
    visualEvidence: asArray(proof.visual_evidence ?? proof.visualEvidence).flatMap((entry) => {
      if (!isRecord(entry)) return [];
      const path = firstString(entry, ['path', 'url', 'artifact']);
      if (!path) return [];
      return [{
        kind: firstString(entry, ['kind', 'type']) ?? 'artifact',
        path,
        caption: firstString(entry, ['caption', 'title', 'label']) ?? '',
      }];
    }),
  };
}

function normalizeMechanicalGroups(value: unknown): MechanicalGroupView[] {
  return asArray(value).flatMap((entry) => {
    if (!isRecord(entry)) return [];
    const files = asArray(entry.files).filter((file): file is string => typeof file === 'string');
    return [{
      title: firstString(entry, ['title', 'label']) ?? 'Mechanical files',
      pattern: firstString(entry, ['pattern', 'reason']) ?? 'generated or mechanical change',
      files,
    }];
  });
}

function riskWeight(risk: string | null): number {
  const normalized = risk?.toLowerCase() ?? '';
  if (normalized.includes('high') || normalized.includes('critical')) return 0;
  if (normalized.includes('medium') || normalized.includes('moderate')) return 1;
  if (normalized.includes('low')) return 2;
  return 3;
}

function normalizeFiles(container: RecordValue, heatmap: RiskHeatmapView[]): GuideFileView[] {
  const files = new Map<string, GuideFileView>();
  let order = 0;
  const ensure = (rawPath: string | null): GuideFileView => {
    const path = rawPath?.trim() ?? '';
    const key = path || 'general-review-step';
    const existing = files.get(key);
    if (existing) return existing;
    const created = createFile(path, order++);
    files.set(key, created);
    return created;
  };

  const riskByPath = new Map<string, { risk: string; why: string }>();
  for (const entry of heatmap) {
    for (const path of entry.files) riskByPath.set(path, { risk: entry.risk, why: entry.why });
  }

  const fillRisk = (file: GuideFileView) => {
    if (file.risk) return;
    const heat = riskByPath.get(file.path);
    if (heat) {
      file.risk = heat.risk;
      file.riskWhy = heat.why;
    }
  };

  const fillCommon = (file: GuideFileView, record: RecordValue) => {
    file.status ??= firstString(record, ['status', 'change_status']);
    file.risk ??= firstString(record, ['risk', 'risk_level']);
    file.riskWhy ??= firstString(record, ['risk_note', 'riskNote', 'why']);
    file.rationale ??= firstString(record, ['rationale', 'summary', 'explanation', 'note']);
    file.additions ??= firstCount(record, ['additions', 'added', 'added_lines']);
    file.deletions ??= firstCount(record, ['deletions', 'removed', 'removed_lines']);
    applyFileFacts(file, firstString(record, ['rationale', 'summary', 'explanation', 'note']) ?? file.rationale);
    file.risk ??= riskFromText(file.rationale) ?? riskFromText(file.riskWhy);
    appendHunks(file, hunksFromContainer(record));
    fillRisk(file);
  };

  const explicitFiles = container.files;
  if (Array.isArray(explicitFiles)) {
    for (const entry of explicitFiles) {
      if (!isRecord(entry)) continue;
      const file = ensure(firstString(entry, ['path', 'file_path', 'file', 'filename']));
      fillCommon(file, entry);
    }
  } else if (isRecord(explicitFiles)) {
    for (const [path, entry] of Object.entries(explicitFiles)) {
      if (!isRecord(entry)) continue;
      const file = ensure(firstString(entry, ['path', 'file_path', 'file', 'filename']) ?? path);
      fillCommon(file, entry);
    }
  }

  asArray(container.stops).forEach((stopEntry, stopIndex) => {
    if (!isRecord(stopEntry)) return;
    const stopTitle = firstString(stopEntry, ['title']) ?? `Review stop ${stopIndex + 1}`;
    const stopSummary = firstString(stopEntry, ['summary', 'explanation']) ?? '';
    const attention = isRecord(stopEntry.attention) ? stopEntry.attention : null;
    const attentionNote = attention ? firstString(attention, ['note', 'body']) : null;
    const idText = firstString(stopEntry, ['id']) ?? '';
    const idOrder = /(\d+)/.exec(idText)?.[1];
    const order = idOrder ? Number(idOrder) : stopIndex + 1;
    const paths = new Set<string>();

    asArray(stopEntry.files).forEach((fileEntry) => {
      if (!isRecord(fileEntry)) return;
      const path = firstString(fileEntry, ['path', 'file_path', 'file', 'filename']);
      if (!path) return;
      paths.add(path);
      const file = ensure(path);
      file.rationale ??= firstString(fileEntry, ['note', 'summary', 'rationale']);
      file.risk ??= riskFromText(file.rationale);
      fillCommon(file, fileEntry);
    });

    asArray(stopEntry.excerpts).forEach((excerptEntry) => {
      if (!isRecord(excerptEntry)) return;
      const path = firstString(excerptEntry, ['path', 'file_path', 'file']);
      if (!path) return;
      paths.add(path);
      const citation = normalizeCitation(excerptEntry);
      const excerptFile = ensure(path);
      if (citation) pushUnique(excerptFile.citations, citation, (item) => `${item.side}:${item.start}:${item.end}:${item.caption}`);
      appendHunks(excerptFile, hunksFromContainer(excerptEntry));
    });

    asArray(stopEntry.notes).forEach((noteEntry) => {
      if (!isRecord(noteEntry)) return;
      const path = firstString(noteEntry, ['path', 'file_path', 'file']);
      if (!path) return;
      paths.add(path);
      const note = normalizeNote(noteEntry);
      if (note) pushUnique(ensure(path).notes, note, (item) => `${item.line}:${item.title}:${item.body}`);
    });

    if (paths.size === 0) paths.add('');
    for (const path of paths) {
      const file = ensure(path);
      file.rationale ??= stopSummary || null;
      file.risk ??= riskFromText(attentionNote);
      file.riskWhy ??= attentionNote;
      appendHunks(file, hunksFromContainer(stopEntry));
      pushUnique(file.steps, {
        order,
        title: stopTitle,
        explanation: stopSummary,
        riskNote: attentionNote,
      }, (item) => `${item.order}:${item.title}:${item.explanation}`);
      fillRisk(file);
    }
  });

  asArray(container.walkthrough_steps).forEach((stepEntry) => {
    if (!isRecord(stepEntry)) return;
    const file = ensure(firstString(stepEntry, ['file_path', 'filePath', 'path']));
    const stepOrder = firstNumber(stepEntry, ['order']);
    const explanation = firstString(stepEntry, ['explanation', 'summary']) ?? '';
    const riskNote = firstString(stepEntry, ['risk_note', 'riskNote']);
    pushUnique(file.steps, {
      order: stepOrder,
      title: firstString(stepEntry, ['title']) ?? 'Review step',
      explanation,
      riskNote,
    }, (item) => `${item.order}:${item.title}:${item.explanation}`);
    file.rationale ??= explanation || null;
    file.riskWhy ??= riskNote;
    file.risk ??= riskFromText(riskNote) ?? riskFromText(explanation);
    appendHunks(file, hunksFromContainer(stepEntry));
    fillRisk(file);
  });

  const directHunks = collectHunksByPath(container.diff_hunks ?? container.diffHunks ?? container.hunks);
  for (const [path, hunks] of directHunks) appendHunks(ensure(path), hunks);

  const unifiedDiff = firstString(container, ['unified_diff', 'unifiedDiff', 'diff']);
  if (unifiedDiff) {
    for (const [path, hunks] of parseUnifiedDiffHunks(unifiedDiff)) appendHunks(ensure(path), hunks);
  }

  const mechanicalGroups = normalizeMechanicalGroups(container.mechanical_groups ?? container.mechanicalGroups);
  for (const group of mechanicalGroups) {
    for (const path of group.files) {
      const file = ensure(path);
      file.mechanical = true;
      file.rationale ??= `${group.title}: ${group.pattern}`;
      file.risk ??= 'low';
    }
  }

  const coverage = isRecord(container.coverage) ? container.coverage : {};
  asArray(coverage.generated_excluded_files ?? coverage.generatedExcludedFiles).forEach((entry) => {
    if (typeof entry !== 'string') return;
    const file = ensure(entry);
    file.mechanical = true;
    file.rationale ??= 'Generated or lockfile output explicitly excluded from the semantic review tour.';
    file.risk ??= 'low';
  });

  const normalized = Array.from(files.values());
  normalized.forEach((file) => {
    fillRisk(file);
    file.steps.sort((a, b) => (a.order ?? 999) - (b.order ?? 999));
  });
  normalized.sort((a, b) =>
    (a.mechanical ? 10 : 0) - (b.mechanical ? 10 : 0)
    || riskWeight(a.risk) - riskWeight(b.risk)
    || a.order - b.order,
  );
  return normalized;
}

/** Project both the simple wire DTO and the rich Rust guide shape into one honest view model. */
export function normalizePrGuide(guide: ForgePrGuideDto): NormalizedPrGuide {
  const container = guide as unknown as RecordValue;
  const riskHeatmap = normalizeRiskHeatmap(container.risk_heatmap ?? container.riskHeatmap);
  const decision = isRecord(container.decision_summary) ? container.decision_summary : isRecord(container.decisionSummary) ? container.decisionSummary : {};
  const coverageRecord = isRecord(container.coverage) ? container.coverage : {};
  const changedFiles = firstCount(coverageRecord, ['changed_files', 'changedFiles']);
  const coveredFiles = firstCount(coverageRecord, ['covered_files', 'coveredFiles']);
  const explicitCoverageComplete = asBoolean(container.coverage_complete ?? container.coverageComplete);
  const coverageComplete = explicitCoverageComplete ?? (
    changedFiles !== null && coveredFiles !== null ? coveredFiles === changedFiles : null
  );
  const evidenceState = firstString(container, ['evidence_state', 'evidenceState'])?.toLowerCase() ?? null;
  const explicitStatus = (firstString(container, ['status']) ?? '').toLowerCase();
  const files = normalizeFiles(container, riskHeatmap);
  const hasInlineHunks = files.some((file) => file.hunks.some((hunk) => hunk.lines.length > 0));
  const hasCitations = files.some((file) => file.citations.length > 0);
  const ready = (explicitStatus === 'ready' || (!explicitStatus && evidenceState === 'diff_grounded'))
    && coverageComplete !== false
    && evidenceState !== 'insufficient_diff_evidence'
    && (hasInlineHunks || hasCitations);
  const firstHeatRisk = riskHeatmap[0]?.risk;

  return {
    evidence: {
      status: ready ? 'ready' : 'degraded',
      hasInlineHunks,
      hasCitations,
      coverage: {
        complete: coverageComplete,
        changedFiles,
        coveredFiles,
        generatedExcluded: firstCount(coverageRecord, ['generated_excluded', 'generatedExcluded']),
        generatedExcludedFiles: asArray(coverageRecord.generated_excluded_files ?? coverageRecord.generatedExcludedFiles)
          .filter((file): file is string => typeof file === 'string'),
      },
      evidenceState,
      stale: container.stale === true,
      headSha: firstString(container, ['head_sha', 'headSha']),
      generatedAt: firstString(container, ['generated_at', 'generatedAt']),
      guideVersion: firstNumber(container, ['guide_version', 'guideVersion']),
      summary: firstString(decision, ['one_liner', 'oneLiner']) ?? firstString(container, ['summary']) ?? guide.summary ?? '',
      mergeRecommendation: firstString(decision, ['merge_recommendation', 'mergeRecommendation']),
      confidence: firstString(decision, ['confidence']),
      estimatedReviewSeconds: firstReviewSeconds(decision, ['estimated_review_seconds', 'estimatedReviewSeconds'])
        ?? firstReviewSeconds(container, ['estimated_review_seconds', 'estimatedReviewSeconds'])
        ?? reviewSeconds(guide.estimated_review_seconds),
      riskLevel: firstString(container, ['risk_level', 'riskLevel']) ?? firstHeatRisk ?? 'unknown',
    },
    files,
    riskHeatmap,
    architectureFlow: asArray(container.architecture_flow ?? container.architectureFlow)
      .filter((step): step is string => typeof step === 'string'),
    verification: normalizeVerification(container.verification_proof ?? container.verificationProof ?? container.verification),
    mechanicalGroups: normalizeMechanicalGroups(container.mechanical_groups ?? container.mechanicalGroups),
    unresolvedQuestions: asArray(container.unresolved_questions ?? container.unresolvedQuestions)
      .filter((question): question is string => typeof question === 'string'),
  };
}

export function shortSha(sha: string | null): string {
  return sha ? sha.slice(0, 10) : 'unknown';
}
