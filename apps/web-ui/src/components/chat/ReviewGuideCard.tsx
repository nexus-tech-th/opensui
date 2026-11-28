import { useState } from 'react';
import { Bell, ChevronUp, FileDiff, Link2, Play } from 'lucide-react';
import { useWorkspace } from '../../state/workspace';
import { PrDecision } from '../review/PrDecision';
import { PrGuide } from '../review/PrGuide';
import { approvalOption, changesOption, resolveReviewBinding } from './review-binding';

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : [];
}

export function ReviewGuideCard({ metadata }: { metadata: Record<string, unknown> }) {
  const { state, resolveAttention, loadPrGuide, setActiveView } = useWorkspace();
  const [expanded, setExpanded] = useState(false);
  const [loadingGuide, setLoadingGuide] = useState(false);
  const binding = resolveReviewBinding(metadata, state.attention, state.forgePrs);
  const evidence = strings(metadata.evidence);
  const guide = binding.kind === 'pr' ? state.prGuidesById[binding.pr.id] : undefined;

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
    <div className="mt-3 overflow-hidden rounded-3xl border border-emerald-200/80 bg-gradient-to-br from-emerald-50/95 to-cyan-50/90 shadow-lg shadow-emerald-100/60">
      <div className="p-4">
        <div className="flex items-start gap-3">
          <div className="grid size-11 shrink-0 place-items-center rounded-2xl bg-emerald-400/90 text-white shadow-md shadow-emerald-200">
            <FileDiff className="size-5" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="text-sm font-black text-slate-900">{typeof metadata.title === 'string' ? metadata.title : 'Needs Review'}</div>
            {subtitle && <div className="mt-1 text-xs font-bold text-slate-600">{subtitle}</div>}
            <div className="mt-1 flex items-center gap-1 text-[11px] font-black text-sky-700">
              <Link2 className="size-3 shrink-0" aria-hidden />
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
          <div className="mt-4 rounded-2xl bg-white/65 p-3 text-xs font-semibold text-slate-600">
            {loadingGuide && <div>Fetching the review guide…</div>}
            {guide && <PrGuide guide={guide} />}
            {evidence.length > 0 ? (
              <div className={guide ? 'mt-3' : undefined}>
                <div className="font-black text-slate-800">Evidence attached to this message</div>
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

        <div className="mt-3 flex flex-wrap gap-2">
          <button type="button" onClick={() => void toggle()} aria-expanded={expanded} className="icon-button h-9 rounded-full px-3 text-xs font-black">
            {expanded ? <ChevronUp className="mr-1 size-4" /> : <Play className="mr-1 size-4" />}
            ดู 60s Review Guide
          </button>
          {binding.kind === 'pr' && <PrDecision pr={binding.pr} />}
          {binding.kind === 'attention' && approve && (
            <button
              type="button"
              disabled={attentionBusy}
              onClick={() => void resolveAttention(binding.item, approve)}
              className="cute-button flex h-9 items-center rounded-full px-3 text-xs font-black"
            >
              {attentionBusy ? 'Sending…' : approve}
            </button>
          )}
          {binding.kind === 'attention' && reject && (
            <button
              type="button"
              disabled={attentionBusy}
              onClick={() => void resolveAttention(binding.item, reject)}
              className="flex h-9 items-center rounded-full border border-rose-200 bg-rose-50 px-3 text-xs font-black text-rose-600 hover:bg-rose-100"
            >
              {reject}
            </button>
          )}
          {(binding.kind === 'unbound' || (binding.kind === 'attention' && !approve && !reject)) && (
            <button type="button" onClick={() => setActiveView('attention')} className="icon-button h-9 rounded-full px-3 text-xs font-black">
              <Bell className="mr-1 size-4" /> Open Needs You
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
