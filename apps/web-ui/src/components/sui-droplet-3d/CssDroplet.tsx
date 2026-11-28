import { useId } from 'react';
import type { AgentStatus, DropletShape, SuiDropletConfig } from '../../types/protocol';
import { mixHex } from '../../lib/utils';
import { EYE_COLOR, arcPoint, eyeExpression, eyeStyle, type EyeStyle } from './eyes';
import { SHAPE_SPECS, silhouettePath } from './profiles';

/** Matches the 3D framing: a 100-unit box shows the same slice of the world as the camera. */
const UNIT = 35;
const CENTER = { x: 50, y: 50.6 };
/** The eyes sit on the near side of the body, so perspective enlarges them a little. */
const NEAR = 1.2;

function ovalPath(cx: number, cy: number, width: number, height: number, squircle: number, lean: number): string {
  const points = Array.from({ length: 36 }, (_, index) => {
    const angle = (index / 36) * Math.PI * 2;
    const c = Math.cos(angle);
    const s = Math.sin(angle);
    const x = Math.sign(c) * Math.abs(c) ** (2 / squircle) * (width / 2);
    const y = Math.sign(s) * Math.abs(s) ** (2 / squircle) * (height / 2);
    // SVG's y axis points down, so the lean is mirrored.
    const px = x * Math.cos(lean) - y * Math.sin(lean);
    const py = x * Math.sin(lean) + y * Math.cos(lean);
    return `${(cx + px).toFixed(2)} ${(cy - py).toFixed(2)}`;
  });
  return `M${points.join('L')}Z`;
}

/** The two black eyes, and nothing else, centred on (`cx`, `cy`) at `unit` pixels per droplet unit. */
export function EyePair({ style, cx, cy, unit }: { style: EyeStyle; cx: number; cy: number; unit: number }) {
  return (
    <>
      {([-1, 1] as const).map((side) => {
        const eye = side < 0 ? style.left : style.right;
        const x = cx + side * style.spacing * unit;
        const y = cy - (style.raise + eye.raise) * unit;
        const width = style.width * eye.scale * unit;
        const height = style.height * eye.scale * unit;
        if (style.kind === 'oval') {
          return <path key={side} className="css-droplet-eye" fill={EYE_COLOR} d={ovalPath(x, y, width, height, style.squircle, -side * style.lean)} />;
        }
        const arc = Array.from({ length: 17 }, (_, index) => {
          const point = arcPoint({ kind: style.kind, width, height }, (index / 16) * 2 - 1);
          return `${(x + point.x).toFixed(2)} ${(y - point.y).toFixed(2)}`;
        });
        return (
          <path
            key={side}
            className="css-droplet-eye"
            fill="none"
            stroke={EYE_COLOR}
            strokeWidth={Math.max(1.6, style.stroke * 2 * unit)}
            strokeLinecap="round"
            strokeLinejoin="round"
            d={`M${arc.join('L')}`}
          />
        );
      })}
    </>
  );
}

function faceAnchor(shape: DropletShape) {
  return { x: CENTER.x, y: CENTER.y - SHAPE_SPECS[shape].faceY * UNIT * NEAR };
}

/**
 * A flat but faithful droplet drawn in SVG. It stands in while 3D loads, when WebGL2 is not
 * available, and while a popover covers the 3D one — so an avatar slot is never empty.
 */
export function CssDroplet({ config, status, celebrating = false }: { config: SuiDropletConfig; status: AgentStatus; celebrating?: boolean }) {
  const id = useId().replace(/[^a-zA-Z0-9]/g, '');
  const style = eyeStyle(config.resting_expression, status, celebrating);
  const face = faceAnchor(config.shape);
  const spec = SHAPE_SPECS[config.shape];
  const matte = config.material === 'plush_felt';
  const outline = silhouettePath(config.shape, CENTER.x, CENTER.y, UNIT);
  const deep = mixHex(config.primary_color, '#0a2a52', config.material === 'cyber_mercury' ? 0.42 : 0.24);

  return (
    <svg
      className="css-droplet"
      viewBox="0 0 100 100"
      aria-hidden
      data-status={status}
      data-eyes={eyeExpression(config.resting_expression, status, celebrating)}
    >
      <defs>
        <radialGradient id={`body-${id}`} cx="38%" cy="30%" r="82%">
          <stop offset="0%" stopColor={mixHex(config.primary_color, '#ffffff', matte ? 0.3 : 0.52)} />
          <stop offset="52%" stopColor={config.primary_color} />
          <stop offset="100%" stopColor={deep} />
        </radialGradient>
        <radialGradient id={`glow-${id}`}>
          <stop offset="0%" stopColor={config.core_glow_color} stopOpacity={matte ? 0.35 : 0.85} />
          <stop offset="100%" stopColor={config.core_glow_color} stopOpacity="0" />
        </radialGradient>
        <clipPath id={`clip-${id}`}>
          <path d={outline} />
        </clipPath>
      </defs>
      <path className="css-droplet-body" d={outline} fill={`url(#body-${id})`} />
      <g clipPath={`url(#clip-${id})`}>
        <ellipse cx={CENTER.x} cy={face.y + 20} rx="25" ry="15" fill={`url(#glow-${id})`} />
      </g>
      {!matte && <ellipse className="css-droplet-shine" cx="40" cy={face.y - 17} rx="4.2" ry="7.6" transform={`rotate(36 40 ${face.y - 17})`} />}
      {style.cheeks &&
        [-1, 1].map((side) => (
          <ellipse
            key={side}
            cx={face.x + side * (style.spacing + 0.15) * spec.faceScale * UNIT * NEAR}
            cy={face.y - (style.raise - 0.15) * UNIT * NEAR}
            rx="5.4"
            ry="3.1"
            fill={mixHex(config.accent_color, '#ff6f9f', 0.72)}
            opacity="0.42"
          />
        ))}
      <EyePair style={style} cx={face.x} cy={face.y} unit={UNIT * NEAR * spec.faceScale} />
    </svg>
  );
}
