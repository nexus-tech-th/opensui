import { riskTone, type Tone } from '../../lib/status';
import type { ForgePrGuideDto } from '../../types/protocol';
import { Markdown } from '../ui/Markdown';
import { RiskBadge } from '../ui/primitives';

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

/** The daemon's review walkthrough. Everything shown here came from the guide endpoint. */
export function PrGuide({ guide, prRisk }: { guide: ForgePrGuideDto; prRisk?: string }) {
  const { risk, note } = reconcileRisk(guide.risk_level, prRisk);
  return (
    <div>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="text-[13px] font-semibold text-ink">60-second review guide</div>
        <span className="flex items-center gap-1.5">
          <span className="font-mono text-[11px] text-ink-3 tabular-nums">~{guide.estimated_review_seconds}s</span>
          <RiskBadge risk={risk} />
        </span>
      </div>
      {note && <p className="mt-2 rounded-lg bg-warn-soft px-2.5 py-1.5 text-xs text-warn">{note}</p>}
      <Markdown source={guide.summary} className="mt-1.5 text-[13px] text-ink-2" />
      <ol className="mt-3 flex flex-col gap-3">
        {guide.walkthrough_steps
          .slice()
          .sort((a, b) => a.order - b.order)
          .map((step) => (
            <li key={step.order} className="flex gap-2.5">
              <span className="grid size-5 shrink-0 place-items-center rounded-full bg-sunken font-mono text-[10.5px] font-medium text-ink-2 ring-1 ring-line tabular-nums">
                {step.order}
              </span>
              <div className="min-w-0 flex-1">
                <div className="text-[13px] leading-5 font-semibold text-ink">{step.title}</div>
                {step.file_path && <div className="mt-1 inline-block max-w-full rounded-md bg-accent-soft px-1.5 py-0.5 font-mono text-[11px] break-all text-accent">{step.file_path}</div>}
                <Markdown source={step.explanation} className="mt-1 text-[13px] text-ink-2" />
                {step.risk_note && (
                  <div className="mt-1.5 rounded-lg bg-warn-soft px-2.5 py-1.5 text-xs text-warn">
                    <Markdown source={`Risk note: ${step.risk_note}`} />
                  </div>
                )}
              </div>
            </li>
          ))}
      </ol>
      {guide.walkthrough_steps.length === 0 && <p className="hint mt-2">This guide has no walkthrough steps — open the diff before deciding.</p>}
    </div>
  );
}
