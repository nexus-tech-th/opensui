import { lazy, Suspense, type CSSProperties } from 'react';
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';
import { cx } from '../../lib/utils';

const LazyDropletViewImpl = lazy(() => import('./DropletViewImpl'));

interface DropletViewProps {
  config: SuiDropletConfig;
  status: AgentStatus;
  className?: string;
  style?: CSSProperties;
  spin?: boolean;
  scale?: number;
  label?: string;
  modal?: boolean;
}

export function DropletView(props: DropletViewProps) {
  return (
    <Suspense
      fallback={
        <div className={cx('sui-droplet-view relative overflow-visible', props.className)} style={props.style} role="img" aria-label={props.label ?? 'Living 3D Sui Droplet'}>
          <div className="absolute inset-[14%] rounded-full opacity-35 blur-md" style={{ background: props.config.core_glow_color }} />
        </div>
      }
    >
      <LazyDropletViewImpl {...props} />
    </Suspense>
  );
}
