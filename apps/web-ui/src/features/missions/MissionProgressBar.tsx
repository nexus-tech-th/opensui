import type { Tone } from '../../lib/status';

const BAR_FILL: Record<Tone, string> = {
  good: 'var(--good-dot)',
  bad: 'var(--bad-dot)',
  warn: 'var(--warn-dot)',
  iris: 'var(--iris-dot)',
  accent: 'var(--accent-bright)',
  idle: 'var(--ink-3)',
  sleep: 'var(--ink-3)',
};

export function MissionProgressBar({ value, tone }: { value: number; tone: Tone }) {
  return (
    <div className="h-1.5 overflow-hidden rounded-full bg-sunken ring-1 ring-line ring-inset">
      <div
        className="h-full rounded-full transition-all"
        style={{ width: `${Math.min(100, Math.max(0, value))}%`, background: BAR_FILL[tone] }}
      />
    </div>
  );
}
