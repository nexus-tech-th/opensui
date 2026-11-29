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

export function MissionProgressBar({ value, tone, label = 'Mission progress' }: { value: number; tone: Tone; label?: string }) {
  const clamped = Math.round(Math.min(100, Math.max(0, Number.isFinite(value) ? value : 0)));
  return (
    <div
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={clamped}
      className="h-1.5 overflow-hidden rounded-full bg-sunken ring-1 ring-line ring-inset"
    >
      <div
        className="h-full rounded-full transition-all"
        style={{ width: `${clamped}%`, background: BAR_FILL[tone] }}
      />
    </div>
  );
}
