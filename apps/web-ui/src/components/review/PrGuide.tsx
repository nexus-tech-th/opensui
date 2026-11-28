import type { ForgePrGuideDto } from '../../types/protocol';

/** The daemon's review walkthrough. Everything shown here came from the guide endpoint. */
export function PrGuide({ guide }: { guide: ForgePrGuideDto }) {
  return (
    <div>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="text-sm font-black text-slate-900">60-second mobile review guide</div>
        <span className="rounded-full bg-white/70 px-2 py-1 text-[10px] font-black text-sky-700">
          ~{guide.estimated_review_seconds}s · {guide.risk_level} risk
        </span>
      </div>
      <p className="mt-1 text-xs leading-relaxed font-semibold text-slate-600">{guide.summary}</p>
      <ol className="mt-3 space-y-2">
        {guide.walkthrough_steps
          .slice()
          .sort((a, b) => a.order - b.order)
          .map((step) => (
            <li key={step.order} className="rounded-2xl bg-white/70 p-3">
              <div className="flex flex-wrap items-center gap-2">
                <span className="grid size-6 place-items-center rounded-full bg-sky-100 text-[10px] font-black text-sky-700">{step.order}</span>
                <span className="text-xs font-black text-slate-800">{step.title}</span>
                {step.file_path && <span className="rounded-full bg-sky-50 px-2 py-0.5 font-mono text-[10px] font-bold break-all text-sky-700">{step.file_path}</span>}
              </div>
              <p className="mt-2 text-xs leading-relaxed font-semibold text-slate-600">{step.explanation}</p>
              {step.risk_note && <div className="mt-2 rounded-xl bg-amber-50 px-2 py-1 text-[11px] font-black text-amber-700">risk note: {step.risk_note}</div>}
            </li>
          ))}
      </ol>
      {guide.walkthrough_steps.length === 0 && <p className="mt-2 text-xs font-bold text-slate-500">This guide has no walkthrough steps — open the diff before deciding.</p>}
    </div>
  );
}
