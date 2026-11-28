import type { ReactNode } from 'react';
import { defaultDroplet } from '../../lib/demo-data';
import { cx } from '../../lib/utils';
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';
import { DropletView } from '../sui-droplet-3d';

const MASCOTS = {
  welcome: defaultDroplet,
  calm: { ...defaultDroplet, material: 'jelly_slime', primary_color: '#6fe3c4', core_glow_color: '#d4fff2', accent_color: '#22bf94', shape: 'chubby_mochi', particles: 'none', headgear: 'none', resting_expression: 'calm_zen' },
  curious: { ...defaultDroplet, primary_color: '#b7a2ff', core_glow_color: '#efe9ff', accent_color: '#8b6cf0', shape: 'rain_spirit', particles: 'sparkles', headgear: 'bot_antenna', resting_expression: 'curious' },
  cozy: { ...defaultDroplet, material: 'plush_felt', primary_color: '#ffb3cf', core_glow_color: '#fff0f6', accent_color: '#f27daa', shape: 'chubby_mochi', particles: 'none', headgear: 'lotus_leaf', resting_expression: 'shy' },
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
  return (
    <div className={cx('soft-card rounded-[2rem] px-5 py-7 text-center', className)}>
      <DropletView
        size="hero"
        config={MASCOTS[mascot]}
        status={mood}
        className="animate-floaty mx-auto size-28"
        label="Friendly Sui Droplet"
      />
      <h2 className="mt-2 text-lg font-black text-slate-800">{title}</h2>
      <div className="mx-auto mt-1 max-w-md text-sm leading-relaxed font-semibold text-slate-500">{children}</div>
      {action && <div className="mt-4 flex flex-wrap justify-center gap-2">{action}</div>}
    </div>
  );
}
