import { lazy, Suspense, type CSSProperties } from 'react';
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';
import { cx } from '../../lib/utils';
import { CssDroplet } from './CssDroplet';
import { supportsWebGL2 } from './webgl';

const LazyDropletViewImpl = lazy(() => import('./DropletViewImpl'));

export interface DropletViewProps {
  config: SuiDropletConfig;
  status: AgentStatus;
  className?: string;
  style?: CSSProperties;
  spin?: boolean;
  scale?: number;
  label?: string;
  /** Set for droplets inside a dialog, which keep drawing while the page behind is suspended. */
  modal?: boolean;
  /** `sm`/`md` use cheap single-pass materials; `hero` gets full glass refraction. */
  size?: 'sm' | 'md' | 'hero';
  celebrating?: boolean;
  orbitColors?: string[];
  /** Hides the 3D needs-you droplet where the surrounding UI already shows a badge. */
  hideAlert?: boolean;
}

function FlatDroplet({ config, status, className, style, label, celebrating, size = 'sm', scale, orbitColors, hideAlert }: DropletViewProps) {
  return (
    <div className={cx('sui-droplet-view', className)} style={style} role="img" aria-label={label ?? 'Sui Droplet'}>
      <CssDroplet
        config={config}
        status={status}
        celebrating={celebrating}
        compact={size !== 'hero'}
        scale={scale}
        orbitColors={orbitColors}
        hideAlert={hideAlert}
      />
    </div>
  );
}

export function DropletView(props: DropletViewProps) {
  if (!supportsWebGL2()) return <FlatDroplet {...props} />;
  return (
    <Suspense fallback={<FlatDroplet {...props} />}>
      <LazyDropletViewImpl {...props} />
    </Suspense>
  );
}
