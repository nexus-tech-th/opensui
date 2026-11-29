import { useEffect, useMemo, useState } from 'react';
import {
  Check,
  ChevronDown,
  ChevronUp,
  CircleAlert,
  Clock3,
  FileDiff,
  ListChecks,
  Loader2,
  RefreshCw,
  ShieldCheck,
} from 'lucide-react';
import { api } from '../../lib/api';
import { riskTone, type Tone } from '../../lib/status';
import { cx } from '../../lib/utils';
import type { ForgePrGuideDto } from '../../types/protocol';
import { Markdown } from '../ui/Markdown';
import { RiskBadge } from '../ui/primitives';
import {
  normalizePrGuide,
  shortSha,
  type GuideDiffHunkView,
  type GuideDiffLineView,
  type GuideFileView,
  type NormalizedPrGuide,
} from './guide-model';

const SEVERITY: Record<Tone, number> = { bad: 3, warn: 2, idle: 1, good: 0, accent: 0, iris: 0, sleep: 0 };

/**
 * The daemon rates a PR and its guide separately, and they can disagree. One badge must never
 * quietly say "low" beside another saying "medium", so the cautious rating wins and says why.
 */
export function reconcileRisk(guideRisk: string, prRisk?: string): { risk: string; note: string | null } {
  if (!prRisk || riskTone(prRisk) === riskTone(guideRisk)) return { risk: guideRisk, note: null };
  const risk = SEVERITY[riskTone(prRisk)] >= SEVERITY[riskTone(guideRisk)] ? prRisk : guideRisk;
  return { risk, note: `This guide rates the change ${guideRisk} risk, but the PR is tracked as ${prRisk}. Review it as ${risk} risk.` };
}

type NoticeTone = 'success' | 'info' | 'error';

interface PrGuideProps {
  guide: ForgePrGuideDto;
  prRisk?: string;
  /** Parents inside the workspace pass their toast pipeline; direct component tests still render without a provider. */
  onNotice?: (message: string, tone?: NoticeTone) => void;
  onRegenerated?: (guide: ForgePrGuideDto) => void;
}

function errorMessage(error: unknown): string {
  const message = error instanceof Error ? error.message : 'unknown error';
  return message.length > 220 ? `${message.slice(0, 220)}…` : message;
}

function embeddedGuide(receipt: unknown, prId: string): ForgePrGuideDto | null {
  if (typeof receipt !== 'object' || receipt === null) return null;
  const root = receipt as Record<string, unknown>;
  const candidate = (root.guide ?? root.review_guide ?? root.reviewGuide ?? (root.summary || root.stops || root.walkthrough_steps ? root : null)) as unknown;
  if (typeof candidate !== 'object' || candidate === null) return null;
  const record = candidate as Record<string, unknown>;
  const base: ForgePrGuideDto = {
    pr_id: prId,
    summary: '',
    risk_level: 'unknown',
    estimated_review_seconds: 60,
    walkthrough_steps: [],
  };
  return {
    ...base,
    ...(record as Partial<ForgePrGuideDto>),
    pr_id: typeof record.pr_id === 'string' ? record.pr_id : prId,
  };
}

/** Shared honest evidence badge. `ready` is never inferred from wishful UI defaults. */
export function GuideStatusBadge({ guide }: { guide: ForgePrGuideDto }) {
  const { status, hasInlineHunks } = normalizePrGuide(guide).evidence;
  if (status === 'ready') {
    return (
      <span className="chip whitespace-normal text-left" data-tone="good">
        <ShieldCheck className="size-3 shrink-0" />{' '}
        {hasInlineHunks ? 'ready · real git diff + citations' : 'ready · diff citations (no inline hunks)'}
      </span>
    );
  }
  return (
    <span className="chip whitespace-normal text-left" data-tone="warn">
      <CircleAlert className="size-3 shrink-0" /> degraded — real diff unavailable; inspect source before approving
    </span>
  );
}

function CoverageChip({ view }: { view: NormalizedPrGuide }) {
  const coverage = view.evidence.coverage;
  if (coverage.changedFiles === null || coverage.coveredFiles === null) {
    return <span className="chip">coverage unknown</span>;
  }
  const complete = coverage.complete === true;
  return (
    <span className="chip tabular-nums" data-tone={complete ? 'good' : 'warn'}>
      coverage {coverage.coveredFiles}/{coverage.changedFiles}
      {coverage.generatedExcluded ? ` · ${coverage.generatedExcluded} generated` : ''}
    </span>
  );
}

function linePrefix(line: GuideDiffLineView): string {
  if (line.kind === 'add') return '+';
  if (line.kind === 'remove') return '-';
  if (line.kind === 'context') return ' ';
  return '';
}

function lineClass(kind: GuideDiffLineView['kind']): string {
  if (kind === 'add') return 'bg-emerald-500/10 text-emerald-700';
  if (kind === 'remove') return 'bg-rose-500/10 text-rose-700';
  if (kind === 'meta') return 'text-ink-3 italic';
  return 'text-ink-2';
}

function DiffHunk({ hunk }: { hunk: GuideDiffHunkView }) {
  return (
    <div className="overflow-hidden rounded-lg border border-line bg-surface">
      <div className="max-w-full overflow-x-auto" data-testid="diff-hunk-scroll">
        <pre className="min-w-max py-1.5 font-mono text-[11px] leading-5 whitespace-pre">
          <span className="block px-2 text-iris">{hunk.header}</span>
          {hunk.lines.map((line, index) => (
            <span key={`${index}:${line.text}`} data-diff-line={line.kind} className={cx('block px-2 whitespace-pre', lineClass(line.kind))}>
              {linePrefix(line)}{line.text}
            </span>
          ))}
        </pre>
      </div>
      {hunk.lines.length === 0 && (
        <p className="border-t border-line px-2.5 py-2 text-[11.5px] text-ink-3">
          Hunk range is cited, but line text was not included in this guide payload.
        </p>
      )}
    </div>
  );
}

function FileSection({ file, defaultOpen }: { file: GuideFileView; defaultOpen: boolean }) {
  const [open, setOpen] = useState(defaultOpen);
  const label = file.path || 'General review step';
  const risk = file.risk ?? 'unknown';
  const hasMeasurements = file.additions !== null || file.deletions !== null;

  return (
    <section className="inset overflow-hidden" data-guide-file={file.path || undefined}>
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
        className="flex min-h-11 w-full min-w-0 items-start gap-2 px-3 py-2.5 text-left transition-colors hover:bg-hover/60"
      >
        <span className="mt-0.5 grid size-6 shrink-0 place-items-center rounded-lg bg-accent-soft text-accent">
          <FileDiff className="size-3.5" />
        </span>
        <span className="min-w-0 flex-1">
          <span className="flex flex-wrap items-center gap-1.5">
            <span className="chip capitalize" data-tone={riskTone(risk)}>{risk === 'unknown' ? 'risk unknown' : `${risk} risk`}</span>
            {file.mechanical && <span className="chip">mechanical</span>}
            {file.status && <span className="chip">{file.status}</span>}
            {hasMeasurements && (
              <span className="chip font-mono text-[10.5px] tabular-nums">
                                +{file.additions ?? 0}/−{file.deletions ?? 0}
              </span>
            )}
          </span>
          <span className="mt-1 block font-mono text-[11.5px] break-all text-ink">{label}</span>
          {file.steps[0]?.title && <span className="mt-0.5 block text-xs leading-snug text-ink-2">{file.steps[0].title}</span>}
        </span>
        {open ? <ChevronUp className="mt-1 size-4 shrink-0 text-ink-3" /> : <ChevronDown className="mt-1 size-4 shrink-0 text-ink-3" />}
      </button>

      {open && (
        <div className="border-t border-line px-3 py-3">
          {file.steps.map((step, index) => (
            <div key={`${step.order ?? 'x'}:${step.title}:${index}`} className={index > 0 ? 'mt-3 border-t border-line pt-3' : undefined}>
              <div className="flex flex-wrap items-center gap-1.5">
                {step.order !== null && <span className="chip font-mono text-[10.5px] tabular-nums">step {step.order}</span>}
                <span className="text-[13px] font-semibold text-ink">{step.title}</span>
              </div>
              {step.explanation && <Markdown source={step.explanation} className="mt-1 text-[13px] text-ink-2" />}
              {step.riskNote && (
                <div className="mt-1.5 rounded-lg bg-warn-soft px-2.5 py-1.5 text-xs text-warn">
                  <Markdown source={`Risk note: ${step.riskNote}`} />
                </div>
              )}
            </div>
          ))}
          {file.steps.length === 0 && file.rationale && <Markdown source={file.rationale} className="text-[13px] text-ink-2" />}
          {file.riskWhy && !file.steps.some((step) => step.riskNote === file.riskWhy) && (
            <p className="mt-2 rounded-lg bg-warn-soft px-2.5 py-1.5 text-xs text-warn">{file.riskWhy}</p>
          )}

          <div className="mt-3 flex flex-col gap-2">
            {file.hunks.map((hunk) => <DiffHunk key={hunk.id} hunk={hunk} />)}
            {file.hunks.length === 0 && (
              <div className="rounded-lg bg-warn-soft px-2.5 py-2 text-xs text-warn">
                No diff hunk lines were included in this guide payload for this file. Inspect the real source diff before approving.
              </div>
            )}
          </div>

          {file.citations.length > 0 && (
            <div className="mt-3">
              <div className="text-xs font-semibold text-ink">Diff citations</div>
              <ul className="mt-1 grid gap-1 text-[11.5px] text-ink-2">
                {file.citations.map((citation, index) => (
                  <li key={`${citation.side}:${citation.start}:${citation.end}:${index}`} className="rounded-md bg-sunken px-2 py-1 font-mono">
                    {citation.side ?? 'new'}:{citation.start ?? '?'}–{citation.end ?? '?'} <span className="font-sans">{citation.caption}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {file.notes.length > 0 && (
            <div className="mt-3">
              <div className="text-xs font-semibold text-ink">Key diff evidence</div>
              <ul className="mt-1 grid gap-1.5 text-xs text-ink-2">
                {file.notes.map((note, index) => (
                  <li key={`${note.line}:${note.title}:${index}`} className="inset px-2 py-1.5">
                    <span className="font-mono text-[11px] text-ink-3">{note.line ? `L${note.line} · ` : ''}{note.title}</span>
                    <Markdown source={note.body} className="mt-0.5" />
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>
      )}
    </section>
  );
}

function FileTour({ files }: { files: GuideFileView[] }) {
  const firstOpenKey = files.find((file) => !file.mechanical)?.key ?? files[0]?.key;
  return (
    <div className="mt-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="text-[13px] font-semibold text-ink">Interactive diff-hunk & file tour</h3>
        <span className="chip tabular-nums">{files.length} file{files.length === 1 ? '' : 's'}</span>
      </div>
      <div className="mt-2 flex min-w-0 flex-col gap-2">
        {files.map((file) => <FileSection key={file.key} file={file} defaultOpen={file.key === firstOpenKey} />)}
        {files.length === 0 && (
          <p className="hint">This guide names no changed files. Treat coverage as incomplete and inspect the pull request directly.</p>
        )}
      </div>
    </div>
  );
}

function verificationTone(status: string): Tone {
  const normalized = status.toLowerCase();
  if (normalized.includes('pass') || normalized.includes('success') || normalized.includes('ok')) return 'good';
  if (normalized.includes('fail') || normalized.includes('error')) return 'bad';
  if (normalized.includes('pend') || normalized.includes('run') || normalized.includes('unknown')) return 'warn';
  return 'accent';
}

function VerificationChecklist({ view }: { view: NormalizedPrGuide }) {
  const proof = view.verification;
  const hasCi = proof.ciPassing !== null || proof.ciPending !== null || proof.ciFailed !== null;
  const hasAny = proof.commands.length > 0 || hasCi || proof.coverageNotes || proof.visualEvidence.length > 0;

  return (
    <section className="inset mt-4 p-3" aria-label="Verification evidence checklist">
      <div className="flex items-center gap-2 text-[13px] font-semibold text-ink">
        <ListChecks className="size-4 text-accent" /> Verification evidence checklist
      </div>
      {hasAny ? (
        <ul className="mt-2 grid gap-1.5">
          {proof.commands.map((command) => (
            <li key={`${command.cmd}:${command.status}`} className="flex items-start gap-2 rounded-lg bg-surface px-2.5 py-2 text-xs">
              <span className="chip mt-0.5" data-tone={verificationTone(command.status)}>
                {command.status}
              </span>
              <span className="min-w-0 flex-1">
                <code className="font-mono text-[11.5px] break-all text-ink">{command.cmd}</code>
                {command.evidence && <span className="mt-0.5 block text-ink-2">{command.evidence}</span>}
              </span>
            </li>
          ))}
          {hasCi && (
            <li className="flex flex-wrap items-center gap-1.5 rounded-lg bg-surface px-2.5 py-2 text-xs text-ink-2">
              <Check className="size-3.5 text-good" /> required checks:
              <span className="chip" data-tone="good">{proof.ciPassing ?? 0} passing</span>
              <span className="chip" data-tone="warn">{proof.ciPending ?? 0} pending</span>
              <span className="chip" data-tone={(proof.ciFailed ?? 0) > 0 ? 'bad' : 'good'}>{proof.ciFailed ?? 0} failed</span>
            </li>
          )}
          {proof.coverageNotes && <li className="rounded-lg bg-surface px-2.5 py-2 text-xs text-ink-2">{proof.coverageNotes}</li>}
          {proof.visualEvidence.map((artifact) => (
            <li key={`${artifact.kind}:${artifact.path}`} className="rounded-lg bg-surface px-2.5 py-2 text-xs text-ink-2">
              <span className="chip mr-1.5">{artifact.kind}</span>
              <span className="font-mono break-all">{artifact.path}</span>
              {artifact.caption && <span className="mt-0.5 block">{artifact.caption}</span>}
            </li>
          ))}
        </ul>
      ) : (
        <p className="mt-2 rounded-lg bg-warn-soft px-2.5 py-2 text-xs text-warn">
          No verification commands, CI summary, coverage notes, or visual evidence were included in this guide payload.
        </p>
      )}
    </section>
  );
}

/** The daemon's review walkthrough. Everything shown here came from the guide endpoint. */
export function PrGuide({ guide, prRisk, onNotice, onRegenerated }: PrGuideProps) {
  const [overrideGuide, setOverrideGuide] = useState<ForgePrGuideDto | null>(null);
  const [regenerating, setRegenerating] = useState(false);
  const [regenerateMessage, setRegenerateMessage] = useState<string | null>(null);
  const [regenerateFailed, setRegenerateFailed] = useState(false);

  useEffect(() => {
    setOverrideGuide(null);
    setRegenerateMessage(null);
    setRegenerateFailed(false);
  }, [guide]);

  const displayedGuide = overrideGuide ?? guide;
  const view = useMemo(() => normalizePrGuide(displayedGuide), [displayedGuide]);
  const { risk, note } = reconcileRisk(view.evidence.riskLevel, prRisk);

  const regenerate = async () => {
    if (regenerating) return;
    setRegenerating(true);
    setRegenerateMessage(null);
    setRegenerateFailed(false);
    try {
      const receipt = await api.regeneratePrGuide(displayedGuide.pr_id);
      let refreshed = embeddedGuide(receipt, displayedGuide.pr_id);
      let refreshError: unknown = null;
      if (!refreshed) {
        try {
          refreshed = await api.getForgePrGuide(displayedGuide.pr_id);
        } catch (error) {
          refreshError = error;
        }
      }
      if (refreshed) {
        setOverrideGuide(refreshed);
        onRegenerated?.(refreshed);
      }
      const status = refreshed
        ? normalizePrGuide(refreshed).evidence.status
        : receipt.has_diff_evidence && receipt.coverage_complete
          ? 'ready'
          : 'degraded';
      let message = status === 'ready'
        ? 'Review guide regenerated with real diff evidence.'
        : 'Review guide regenerated, but it is still degraded — real diff or coverage evidence is incomplete.';
      if (refreshError) message += ` The regenerated copy could not be loaded: ${errorMessage(refreshError)}`;
      setRegenerateMessage(message);
      setRegenerateFailed(Boolean(refreshError));
      onNotice?.(message, refreshError ? 'error' : status === 'ready' ? 'success' : 'info');
    } catch (error) {
      const message = `Could not regenerate the review guide: ${errorMessage(error)}`;
      setRegenerateMessage(message);
      setRegenerateFailed(true);
      onNotice?.(message, 'error');
    } finally {
      setRegenerating(false);
    }
  };

  return (
    <div className="min-w-0">
      <div className="flex flex-col gap-2">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div>
            <div className="text-[13px] font-semibold text-ink">60-second review guide</div>
            <div className="mt-0.5 text-[11.5px] text-ink-3">Decision summary first, then the exact files worth your thumb.</div>
          </div>
          <GuideStatusBadge guide={displayedGuide} />
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="chip font-mono tabular-nums" title={view.evidence.headSha ?? undefined}>
            head {shortSha(view.evidence.headSha)}
          </span>
          <span className="chip tabular-nums">
            <Clock3 className="size-3" /> ~{view.evidence.estimatedReviewSeconds}s
          </span>
          <RiskBadge risk={risk} />
          <CoverageChip view={view} />
          {view.evidence.stale && <span className="chip" data-tone="bad">stale head</span>}
        </div>
      </div>

      {note && <p className="mt-2 rounded-lg bg-warn-soft px-2.5 py-1.5 text-xs text-warn">{note}</p>}
      <Markdown source={view.evidence.summary} className="mt-2 text-[13px] text-ink-2" />

      {(view.evidence.mergeRecommendation || view.evidence.confidence || view.evidence.guideVersion) && (
        <div className="mt-2 flex flex-wrap items-center gap-1.5 text-[11px] text-ink-3">
          {view.evidence.mergeRecommendation && <span className="chip">recommendation: {view.evidence.mergeRecommendation.replaceAll('_', ' ')}</span>}
          {view.evidence.confidence && <span className="chip">confidence: {view.evidence.confidence}</span>}
          {view.evidence.guideVersion && <span className="chip font-mono">guide v{view.evidence.guideVersion}</span>}
        </div>
      )}

      {view.riskHeatmap.length > 0 && (
        <section className="mt-3">
          <h3 className="text-xs font-semibold text-ink">Risk heatmap</h3>
          <div className="mt-1.5 grid gap-1.5">
            {view.riskHeatmap.map((entry) => (
              <div key={`${entry.area}:${entry.risk}`} className="inset px-2.5 py-2 text-xs">
                <span className="chip capitalize" data-tone={riskTone(entry.risk)}>{entry.risk}</span>{' '}
                <b className="font-semibold text-ink">{entry.area}</b>
                {entry.why && <span className="text-ink-2"> — {entry.why}</span>}
                {entry.files.length > 0 && <div className="mt-1 font-mono text-[11px] break-all text-ink-3">{entry.files.join(', ')}</div>}
              </div>
            ))}
          </div>
        </section>
      )}

      {view.architectureFlow.length > 0 && (
        <section className="mt-3">
          <h3 className="text-xs font-semibold text-ink">Architecture flow</h3>
          <ol className="mt-1.5 grid gap-1 text-xs text-ink-2">
            {view.architectureFlow.map((step, index) => (
              <li key={`${index}:${step}`} className="flex gap-2 rounded-lg bg-sunken px-2 py-1.5">
                <span className="font-mono text-[10.5px] text-ink-3 tabular-nums">{index + 1}</span>
                <span className="min-w-0">{step}</span>
              </li>
            ))}
          </ol>
        </section>
      )}

      <FileTour files={view.files} />
      <VerificationChecklist view={view} />

      {view.unresolvedQuestions.length > 0 && (
        <section className="mt-3 rounded-lg bg-warn-soft px-2.5 py-2">
          <h3 className="text-xs font-semibold text-warn">Unresolved questions</h3>
          <ul className="mt-1 list-disc pl-5 text-xs text-ink-2">
            {view.unresolvedQuestions.map((question) => <li key={question}>{question}</li>)}
          </ul>
        </section>
      )}

      <div className="mt-4 border-t border-line pt-3">
        <div className="flex flex-wrap items-center gap-2">
          <button type="button" disabled={regenerating} onClick={() => void regenerate()} className="outline-button min-h-11">
            {regenerating ? <Loader2 className="size-4 animate-spin" /> : <RefreshCw className="size-4" />}
            {regenerating ? 'Regenerating…' : 'Regenerate Guide'}
          </button>
          <span className="hint min-w-0 flex-1">Rebuilds the guide for the current head, then reloads the displayed evidence.</span>
        </div>
        {regenerateMessage && (
          <p role={regenerateFailed ? 'alert' : 'status'} className={cx('mt-2 rounded-lg px-2.5 py-2 text-xs', regenerateFailed ? 'bg-bad-soft text-bad' : 'bg-sunken text-ink-2')}>
            {regenerateMessage}
          </p>
        )}
      </div>
    </div>
  );
}
