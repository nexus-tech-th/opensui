import type { CSSProperties } from 'react';
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';

/**
 * A flat but friendly droplet drawn with CSS. It stands in while 3D loads, when WebGL2 is not
 * available, and while a popover covers the 3D one — so an avatar slot is never empty.
 */
export function CssDroplet({ config, status }: { config: SuiDropletConfig; status: AgentStatus }) {
  const style = {
    '--droplet-body': config.primary_color,
    '--droplet-glow': config.core_glow_color,
    '--droplet-accent': config.accent_color,
  } as CSSProperties;
  return (
    <svg className="css-droplet" style={style} viewBox="0 0 64 64" aria-hidden data-status={status}>
      <path className="css-droplet-body" d="M32 6C32 6 12 28 12 41a20 19 0 0 0 40 0C52 28 32 6 32 6Z" />
      <ellipse className="css-droplet-shine" cx="24" cy="31" rx="4.5" ry="7" transform="rotate(28 24 31)" />
      {status === 'PAUSED' ? (
        <path className="css-droplet-line" d="M22 41q3.5 3 7 0M35 41q3.5 3 7 0" />
      ) : (
        <>
          <ellipse className="css-droplet-eye" cx="25.5" cy="40" rx="2.8" ry="3.6" />
          <ellipse className="css-droplet-eye" cx="38.5" cy="40" rx="2.8" ry="3.6" />
        </>
      )}
      <path className="css-droplet-line" d="M28 48q4 3.4 8 0" />
    </svg>
  );
}
