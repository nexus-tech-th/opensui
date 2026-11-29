import { useState } from 'react';
import { Bell, ChevronUp, FileDiff, Link2, Play } from 'lucide-react';
import { useWorkspace } from '../../state/workspace';
import type { ForgePrGuideDto } from '../../types/protocol';
import { PrDecision } from '../review/PrDecision';
import { PrGuide } from '../review/PrGuide';
import { approvalOption, changesOption, resolveReviewBinding } from './review-binding';

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : [];
}

export function ReviewGuideCard({ metadata }: { metadata: Record<string, unknown> }) {
  const { state, resolveAttention, loadPrGuide, setActiveView, notify } = useWorkspace();
  const [expanded, setExpanded] = useState(false);
  const [loadingGuide, setLoadingGuide] = useState(false);
  const [regeneratedGuide, setRegeneratedGuide] = useState<ForgePrGuideDto | null>(null);
  const binding = resolveReviewBinding(metadata, state.attention, state.forgePrs);
  const evidence = strings(metadata.evidence);
  const guide = binding.kind === 'pr' ? regeneratedGuide ?? state.prGuidesById[binding.pr.id] : undefined;

  const stats =
    typeof metadata.additions === 'number' && typeof metadata.deletions === 'number'
      ? `+${metadata.additions}/−${metadata.deletions}${typeof metadata.files === 'number' ? ` across ${metadata.files} files` : ''}`
      : null;
  const verdict = typeof metadata.verdict === 'string' ? metadata.verdict : null;
  const subtitle = [stats, verdict].filter(Boolean).join(' · ');

  const toggle = async () => {
    const opening = !expanded;
    setExpanded(opening);
    if (opening && binding.kind === 'pr' && !guide) {
      setLoadingGuide(true);
      try {
        await loadPrGuide(binding.pr.id);
      } finally {
        setLoadingGuide(false);
      }
    }
  };

  const attentionBusy = binding.kind === 'attention' && Boolean(state.busy[`attention:${binding.item.id}`]);
  const approve = binding.kind === 'attention' ? approvalOption(binding.item) : null;
  const reject = binding.kind === 'attention' ? changesOption(binding.item) : null;

  return (
    <div className="mt-3 overflow-hidden rounded-xl border border-line bg-surface">
      <div className="flex items-start gap-3 p-3">
        <div className="grid size-9 shrink-0 place-items-center rounded-lg bg-good-soft text-good">
          <FileDiff className="size-[18px]" />
        </div>
        <div className="min-w-0 flex-1">
          <div className="text-[13.5px] leading-snug font-semibold text-ink">{typeof metadata.title === 'string' ? metadata.title : 'Needs Review'}</div>
          {subtitle && <div className="mt-0.5 text-xs text-ink-2 tabular-nums">{subtitle}</div>}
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
        <div className="mx-3 mb-3 border-t border-line pt-3 text-[13px] text-ink-2">
          {loadingGuide && <div>Fetching the review guide…</div>}
          {guide && <PrGuide guide={guide} prRisk={binding.kind === 'pr' ? binding.pr.risk_level : undefined} onNotice={notify} onRegenerated={setRegeneratedGuide} />}
          {evidence.length > 0 ? (
            <div className={guide ? 'mt-3' : undefined}>
              <div className="font-semibold text-ink">Evidence attached to this message</div>
              <ul className="mt-1 list-disc pl-5">
                {evidence.map((item) => (
                  <li key={item}>{item}</li>
                ))}
              </ul>
            </div>
          ) : (
            !guide && !loadingGuide && <div>No verification evidence is attached to this card. Check the diff before deciding.</div>
          )}
        </div>
      )}

      <div className="flex flex-wrap items-center gap-2 border-t border-line bg-sunken/60 px-3 py-2.5">
        <button type="button" onClick={() => void toggle()} aria-expanded={expanded} className="outline-button min-h-11">
          {expanded ? <ChevronUp className="size-4" /> : <Play className="size-3.5" />}
          ดู 60s Review Guide
        </button>
        {binding.kind === 'pr' && <PrDecision pr={binding.pr} />}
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
