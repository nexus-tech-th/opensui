import { useEffect, useId, useState } from 'react';
import { Bell, ChevronUp, FileDiff, Link2, Loader2, Play } from 'lucide-react';
import { useWorkspace } from '../../state/workspace';
import { PrDecision } from '../review/PrDecision';
import { PrGuide } from '../review/PrGuide';
import { approvalOption, changesOption, guideEvidenceMatchesPr, resolveReviewBinding } from './review-binding';

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string' && item.trim().length > 0) : [];
}

function countValue(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null;
}

const countFormat = new Intl.NumberFormat('en-US');

function DiffStats({ metadata, verdict }: { metadata: Record<string, unknown>; verdict: string | null }) {
  const additions = countValue(metadata.additions);
  const deletions = countValue(metadata.deletions);
  const files = countValue(metadata.files);
  if (additions === null && deletions === null && files === null && !verdict) return null;

  return (
    <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-ink-2 tabular-nums">
      {additions !== null && <span className="font-semibold text-good">+{countFormat.format(additions)} added</span>}
      {deletions !== null && <span className="font-semibold text-bad">−{countFormat.format(deletions)} removed</span>}
      {files !== null && <span>{countFormat.format(files)} file{files === 1 ? '' : 's'}</span>}
      {verdict && <span className="min-w-0 text-ink-2">{verdict}</span>}
    </div>
  );
}

export function ReviewGuideCard({ metadata }: { metadata: Record<string, unknown> }) {
  const { state, resolveAttention, loadPrGuide, refreshPrAndGuide, setPrGuide, setActiveView, notify } = useWorkspace();
  const [expanded, setExpanded] = useState(false);
  const [loadingGuide, setLoadingGuide] = useState(false);
  const [guideLoadFailed, setGuideLoadFailed] = useState(false);
  const panelId = useId();
  const binding = resolveReviewBinding(metadata, state.attention, state.forgePrs);
  const evidence = strings(metadata.evidence);
  const prId = binding.kind === 'pr' ? binding.pr.id : null;
  const guide = prId ? state.prGuidesById[prId] : undefined;
  const guideLoadInFlight = prId ? state.prGuideLoadsInFlightById[prId] !== undefined : false;
  const displayedGuide = expanded ? guide : undefined;
  const displayedGuideStale = Boolean(
    displayedGuide && binding.kind === 'pr' && !guideEvidenceMatchesPr(displayedGuide, binding.pr),
  );
  const verdict = typeof metadata.verdict === 'string' && metadata.verdict.trim() ? metadata.verdict : null;

  useEffect(() => {
    setGuideLoadFailed(false);
    setLoadingGuide(false);
  }, [prId]);

  const openGuide = async () => {
    if (!prId) return;
    const staleCachedGuide = Boolean(guide && binding.kind === 'pr' && !guideEvidenceMatchesPr(guide, binding.pr));
    if (guide && !staleCachedGuide) return;
    setLoadingGuide(true);
    setGuideLoadFailed(false);
    try {
      const loaded = await loadPrGuide(prId, staleCachedGuide);
      setGuideLoadFailed(!loaded);
    } finally {
      setLoadingGuide(false);
    }
  };

  const reloadGuide = async () => {
    if (!prId) return;
    setLoadingGuide(true);
    setGuideLoadFailed(false);
    try {
      const loaded = await refreshPrAndGuide(prId);
      setGuideLoadFailed(!loaded);
    } finally {
      setLoadingGuide(false);
    }
  };

  const toggle = async () => {
    const opening = !expanded;
    setExpanded(opening);
    if (opening) await openGuide();
  };

  const attentionBusy = binding.kind === 'attention' && Boolean(state.busy[`attention:${binding.item.id}`]);
  const approve = binding.kind === 'attention' ? approvalOption(binding.item) : null;
  const reject = binding.kind === 'attention' ? changesOption(binding.item) : null;

  return (
    <div className="mt-3 overflow-hidden rounded-xl border border-line bg-surface">
      <div className="flex items-start gap-3 p-3">
        <div className="grid size-9 shrink-0 place-items-center rounded-lg bg-accent-soft text-accent">
          <FileDiff className="size-[18px]" />
        </div>
        <div className="min-w-0 flex-1">
          <div className="text-[13.5px] leading-snug break-words font-semibold text-ink">{typeof metadata.title === 'string' && metadata.title.trim() ? metadata.title : 'Needs review'}</div>
          <DiffStats metadata={metadata} verdict={verdict} />
          <div className="mt-1 flex items-start gap-1 text-[11.5px] text-accent">
            <Link2 className="mt-0.5 size-3 shrink-0" aria-hidden />
            <span className="min-w-0 break-words">
              {binding.kind === 'attention' && `Linked request: ${binding.item.title}`}
              {binding.kind === 'pr' && `Linked: ${binding.pr.repo} #${binding.pr.number} · ${binding.pr.title}`}
              {binding.kind === 'settled' && binding.label}
              {binding.kind === 'unbound' && 'Not linked to a specific approval — decide from Needs You.'}
            </span>
          </div>
        </div>
      </div>

      {expanded && (
        <div id={panelId} className="mx-3 mb-3 border-t border-line pt-3 text-[13px] text-ink-2">
          {loadingGuide && (
            <div role="status" className="flex items-center gap-2 text-ink-2">
              <Loader2 className="size-4 animate-spin text-accent" /> Loading the 60-second guide…
            </div>
          )}
          {!loadingGuide && guide && <PrGuide guide={guide} prRisk={binding.kind === 'pr' ? binding.pr.risk_level : undefined} onNotice={notify} onRegenerated={setPrGuide} />}
          {guideLoadFailed && !loadingGuide && !guide && binding.kind === 'pr' && (
            <div role="alert" className="rounded-lg bg-bad-soft px-2.5 py-2 text-xs text-bad">
              <p>The review guide could not be loaded. Inspect the pull request directly before deciding, or try again.</p>
              <button type="button" onClick={() => void openGuide()} className="outline-button mt-2 min-h-11 bg-surface">
                Retry
              </button>
            </div>
          )}
          {evidence.length > 0 ? (
            <div className={guide || guideLoadFailed ? 'mt-3' : undefined}>
              <div className="font-semibold text-ink">Evidence attached to this message</div>
              <ul className="mt-1 list-disc pl-5">
                {evidence.map((item) => (
                  <li key={item}>{item}</li>
                ))}
              </ul>
            </div>
          ) : (
            !guide && !loadingGuide && !guideLoadFailed && <div>No verification evidence is attached to this card. Check the diff before deciding.</div>
          )}
        </div>
      )}

      <div className="flex flex-wrap items-center gap-2 border-t border-line bg-sunken/60 px-3 py-2.5">
        <button type="button" onClick={() => void toggle()} aria-expanded={expanded} aria-controls={expanded ? panelId : undefined} className="outline-button min-h-11">
          {expanded ? <ChevronUp className="size-4" /> : <Play className="size-3.5" />}
          60s review guide
        </button>
        {binding.kind === 'pr' && (
          <PrDecision
            pr={binding.pr}
            evidence={displayedGuide ? { headSha: displayedGuide.head_sha ?? null, generationSeq: displayedGuide.generation_seq ?? null, guideId: displayedGuide.guide_id ?? null } : undefined}
            staleEvidence={displayedGuideStale}
            onReloadEvidence={displayedGuideStale ? () => void reloadGuide() : undefined}
            evidenceReloading={loadingGuide || guideLoadInFlight}
          />
        )}
        {binding.kind === 'attention' && approve && (
          <button type="button" disabled={attentionBusy} onClick={() => void resolveAttention(binding.item, approve)} className="cute-button min-h-11">
            {attentionBusy ? 'Sending…' : approve}
          </button>
        )}
        {binding.kind === 'attention' && reject && (
          <button type="button" disabled={attentionBusy} onClick={() => void resolveAttention(binding.item, reject)} className="outline-button min-h-11" data-tone="bad">
            {reject}
          </button>
        )}
        {(binding.kind === 'unbound' || (binding.kind === 'attention' && !approve && !reject)) && (
          <button type="button" onClick={() => setActiveView('attention')} className="outline-button min-h-11">
            <Bell className="size-4" /> Open Needs You
          </button>
        )}
      </div>
    </div>
  );
}
