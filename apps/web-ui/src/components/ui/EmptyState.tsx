import type { CSSProperties, ReactNode } from 'react';
import { defaultDroplet } from '../../lib/demo-data';
import { cx } from '../../lib/utils';
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';
import { DropletView } from '../sui-droplet-3d';

const MASCOTS = {
  welcome: defaultDroplet,
  calm: { ...defaultDroplet, material: 'jelly_slime', primary_color: '#3fd8ad', core_glow_color: '#d4fff2', accent_color: '#12a37a', shape: 'chubby_mochi', resting_expression: 'calm_zen' },
  curious: { ...defaultDroplet, primary_color: '#a996fb', core_glow_color: '#efe9ff', accent_color: '#7c66ea', shape: 'rain_spirit', resting_expression: 'curious' },
  cozy: { ...defaultDroplet, material: 'plush_felt', primary_color: '#fba8c8', core_glow_color: '#fff0f6', accent_color: '#e9679c', shape: 'chubby_mochi', resting_expression: 'shy' },
} satisfies Record<string, SuiDropletConfig>;

interface EmptyStateProps {
  title: string;
  children: ReactNode;
  action?: ReactNode;
  mascot?: keyof typeof MASCOTS;
  mood?: AgentStatus;
  className?: string;
}

/** A warm "nothing here yet" with a droplet cheering the viewer on. */
export function EmptyState({ title, children, action, mascot = 'welcome', mood = 'IDLE', className }: EmptyStateProps) {
  const look = MASCOTS[mascot];
  return (
    <div className={cx('card px-5 py-7 text-center', className)}>
      {/* The droplet sits in a pool of its own colour, with a contact shadow to ground it. */}
      <div className="empty-state-stage mx-auto" style={{ '--mascot': look.primary_color } as CSSProperties}>
        <span className="droplet-floor" aria-hidden />
        <DropletView size="hero" config={look} status={mood} className="animate-floaty absolute inset-0" label="Friendly Sui Droplet" />
      </div>
      <h2 className="mt-3 text-[15px] font-semibold tracking-[-0.01em] text-balance break-words text-ink">{title}</h2>
      <div className="mx-auto mt-1 max-w-md text-[13.5px] leading-relaxed text-pretty break-words text-ink-2">{children}</div>
      {action && <div className="mt-4 flex flex-wrap justify-center gap-2">{action}</div>}
    </div>
  );
}
