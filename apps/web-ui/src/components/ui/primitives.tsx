import type { ReactNode } from 'react';
import { defaultDroplet } from '../../lib/demo-data';
import { cx, sentenceCase, statusLabel } from '../../lib/utils';
import { riskTone, statusTone } from '../../lib/status';
import type { AgentStatus } from '../../types/protocol';
import { CssDroplet } from '../sui-droplet-3d/CssDroplet';

export function StatusDot({ status, className }: { status: AgentStatus; className?: string }) {
  const { tone, pulse } = statusTone(status);
  return <span className={cx('status-dot', className)} data-tone={tone} data-pulse={pulse} title={statusLabel(status)} aria-hidden />;
}

export function RiskBadge({ risk, children }: { risk: string; children?: ReactNode }) {
  return (
    <span className="chip" data-tone={riskTone(risk)}>
      {children ?? sentenceCase(`${risk} risk`)}
    </span>
  );
}

/** The product mark is simply a droplet: the same silhouette and the same two black eyes. */
export function BrandMark({ className }: { className?: string }) {
  return (
    <span className={cx('relative block', className)} aria-hidden>
      <CssDroplet config={defaultDroplet} status="IDLE" />
    </span>
  );
}

export function PageHeader({ title, subtitle, actions, children }: { title: ReactNode; subtitle?: ReactNode; actions?: ReactNode; children?: ReactNode }) {
  return (
    <header>
      <div className="flex flex-wrap items-end justify-between gap-x-6 gap-y-3">
        {/* Top-aligned, so tall actions never push one view's title lower than the next one's. */}
        <div className="min-w-0 flex-[1_1_20rem] self-start">
          <h1 className="page-title">{title}</h1>
          {subtitle && <p className="mt-1 max-w-2xl text-[13.5px] leading-normal text-pretty text-ink-2">{subtitle}</p>}
        </div>
        {actions && <div className="flex max-w-full min-w-0 flex-wrap items-center gap-2">{actions}</div>}
      </div>
      {children}
    </header>
  );
}

/** A compact figure for page headers: value first, label beside it. Matches the 36px button height. */
export function Stat({ value, label, tone }: { value: ReactNode; label: string; tone?: 'good' | 'warn' | 'bad' | 'accent' }) {
  const color = tone === 'good' ? 'text-good' : tone === 'warn' ? 'text-warn' : tone === 'bad' ? 'text-bad' : tone === 'accent' ? 'text-accent' : 'text-ink';
  return (
    <div className="card flex min-h-9 items-baseline gap-1.5 rounded-[10px] px-3 py-[5px]">
      <span className={cx('text-base font-semibold tabular-nums', color)}>{value}</span>
      <span className="text-xs text-ink-3">{label}</span>
    </div>
  );
}

/**
 * The one scroll container every full-page view sits in.
 *
 * All views share one centred frame, so the title and the left gutter land in exactly the same place
 * on every top-level view at every window size. `width` caps only the content column inside that
 * frame: narrower views leave their spare room on the right instead of drifting toward the middle.
 */
export function Page({ children, width = 'max-w-[1080px]' }: { children: ReactNode; width?: string }) {
  return (
    <div className="chat-scroll page-scroll min-h-0 flex-1 overflow-y-auto">
      <div className="mx-auto w-full max-w-[1220px]">
        <div className={cx('flex w-full flex-col gap-5 px-4 py-4 md:px-7 md:py-6', width)}>{children}</div>
      </div>
    </div>
  );
}
