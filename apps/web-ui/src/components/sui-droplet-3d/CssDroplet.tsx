import { useId } from 'react';
import type { AgentStatus, DropletShape, SuiDropletConfig } from '../../types/protocol';
import { mixHex } from '../../lib/utils';
import { CssOrbit, CssSticker } from './CssStickers';
import { EYE_COLOR, arcPoint, eyeExpression, eyeStyle, type EyeStyle } from './eyes';
import { POSE_PROPS, orbitFor } from './poses';
import { createPosture, posture } from './posture';
import { SHAPE_SPECS, dropletProfile, profileBounds, radiusAt, silhouettePath } from './profiles';

/** Matches the 3D framing, including the little extra width the camera's perspective gives. */
const UNIT = 36;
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
          const point = arcPoint({ kind: style.kind, width, height }, (index / 16) * 2 - 1, side);
          return `${(x + point.x).toFixed(2)} ${(y - point.y).toFixed(2)}`;
        });
        return (
          <path
            key={side}
            className="css-droplet-eye"
            fill="none"
            stroke={EYE_COLOR}
            strokeWidth={Math.max(2, style.stroke * 2 * unit)}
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

/** The 3D droplet's curved catchlight: a crescent that follows the upper-left shoulder. */
function crescentPath(shape: DropletShape): string {
  const { top, bottom } = profileBounds(shape);
  const from = SHAPE_SPECS[shape].faceY + 0.2;
  const to = top - (top - bottom) * 0.17;
  const edge = (index: number, inset: number) => {
    const y = from + ((to - from) * index) / 14;
    const taper = Math.sin((index / 14) * Math.PI);
    const r = Math.max(0, radiusAt(shape, y) - 0.085 - inset * taper);
    return `${(CENTER.x - r * UNIT).toFixed(2)} ${(CENTER.y - y * UNIT).toFixed(2)}`;
  };
  const outer = Array.from({ length: 15 }, (_, index) => edge(index, 0));
  const inner = Array.from({ length: 13 }, (_, index) => edge(13 - index, 0.12));
  return `M${[...outer, ...inner].join('L')}Z`;
}

/** The pile around a plush droplet: soft dots straddling the silhouette. */
function FeltPile({ shape, color }: { shape: DropletShape; color: string }) {
  const right = dropletProfile(shape, 30);
  const outline = [...right, ...right.slice(1, -1).reverse().map((point) => ({ r: -point.r, y: point.y }))];
  const tint = mixHex(color, '#ffffff', 0.3);
  return (
    <g fill={tint} opacity="0.6">
      {outline.map((point, index) => (
        <circle key={index} cx={CENTER.x + point.r * UNIT} cy={CENTER.y - point.y * UNIT} r={index % 2 ? 1.5 : 2.1} />
      ))}
    </g>
  );
}

/** Owner-chosen props, simplified, so a swap to the flat droplet never strips an outfit off. */
function FlatWardrobe({ config, layer }: { config: SuiDropletConfig; layer: 'head' | 'eyes' }) {
  const { shape, headgear, eyewear, accent_color: accent } = config;
  const { top } = profileBounds(shape);
  const spec = SHAPE_SPECS[shape];
  const x = (value: number) => CENTER.x + value * UNIT;
  const y = (value: number) => CENTER.y - value * UNIT;

  if (layer === 'eyes') {
    if (eyewear === 'none') return null;
    const face = faceAnchor(shape);
    const spread = 0.27 * spec.faceScale * UNIT * NEAR;
    if (eyewear === 'nerd_glasses') {
      return (
        <g fill="none" stroke="#334155" strokeWidth="1.6">
          <circle cx={face.x - spread} cy={face.y} r={spread * 0.82} />
          <circle cx={face.x + spread} cy={face.y} r={spread * 0.82} />
          <line x1={face.x - spread * 0.18} y1={face.y} x2={face.x + spread * 0.18} y2={face.y} />
        </g>
      );
    }
    const shades = eyewear === 'pixel_shades';
    return (
      <rect
        x={face.x - spread * 2}
        y={face.y - 5}
        width={spread * 4}
        height="10"
        rx={shades ? 1 : 5}
        fill={shades ? '#0b1220' : accent}
        opacity={shades ? 0.95 : 0.36}
      />
    );
  }

  switch (headgear) {
    case 'lotus_leaf':
      return <ellipse cx={x(0.05)} cy={y(top - 0.04)} rx="16" ry="2.6" fill="#4fc084" transform={`rotate(9 ${x(0.05)} ${y(top - 0.04)})`} />;
    case 'dev_headphones': {
      const earY = spec.faceY + 0.24;
      const reach = radiusAt(shape, earY) + 0.045;
      const band = Array.from({ length: 21 }, (_, index) => {
        const angle = (index / 20) * Math.PI;
        return `${x(Math.cos(angle) * reach)},${y(earY + Math.sin(angle) * (top + 0.05 - earY))}`;
      }).join(' ');
      return (
        <g>
          <polyline points={band} fill="none" stroke="#1f2937" strokeWidth="2.4" strokeLinecap="round" />
          {[-1, 1].map((side) => (
            <ellipse key={side} cx={x(side * reach)} cy={y(earY)} rx="3.6" ry="7.2" fill="#111827" />
          ))}
        </g>
      );
    }
    case 'builder_helmet': {
      const brim = top - 0.46;
      const reach = (radiusAt(shape, brim) + 0.06) * UNIT;
      return (
        <g>
          <path d={`M${CENTER.x - reach} ${y(brim)}A${reach} ${Math.max(0.56 * UNIT, reach * 0.8)} 0 0 1 ${CENTER.x + reach} ${y(brim)}Z`} fill="#ffca3a" />
          <rect x={CENTER.x - reach - 1.4} y={y(brim) - 1.4} width={reach * 2 + 2.8} height="2.8" rx="1.4" fill="#f2a900" />
        </g>
      );
    }
    case 'ice_crown': {
      const band = top - 0.3;
      const reach = (radiusAt(shape, band) + 0.025) * UNIT;
      const points = [-1, -0.66, -0.4, -0.18, 0, 0.18, 0.4, 0.66, 1]
        .map((at, index) => `${CENTER.x + at * reach},${y(band) - (index % 2 ? 0 : index === 4 ? 10 : 7)}`)
        .join(' ');
      return <polygon points={points} fill="#e6faff" stroke="#9fd8f2" strokeWidth="0.9" strokeLinejoin="round" />;
    }
    case 'bot_antenna':
      return (
        <g>
          <line x1={x(0.03)} y1={y(top - 0.12)} x2={x(0.21)} y2={y(top + 0.03)} stroke="#64748b" strokeWidth="1.6" strokeLinecap="round" />
          <circle cx={x(0.22)} cy={y(top + 0.04)} r="2.8" fill={accent} />
        </g>
      );
    default:
      return null;
  }
}

interface CssDropletProps {
  config: SuiDropletConfig;
  status: AgentStatus;
  celebrating?: boolean;
  /** Avatar sizes (the default): a larger face and chunkier props, as in 3D. */
  compact?: boolean;
  /** The same framing scale the 3D droplet in this slot uses. */
  scale?: number;
  orbitColors?: string[];
  hideAlert?: boolean;
}

/**
 * A flat but faithful droplet drawn in SVG. It stands in while 3D loads, when WebGL2 is not
 * available, and while a popover covers the 3D one — so an avatar slot is never empty.
 */
export function CssDroplet({
  config,
  status,
  celebrating = false,
  compact = true,
  scale = 1.04,
  orbitColors,
  hideAlert = false,
}: CssDropletProps) {
  const id = useId().replace(/[^a-zA-Z0-9]/g, '');
  const style = eyeStyle(config.resting_expression, status, celebrating, compact);
  const face = faceAnchor(config.shape);
  const spec = SHAPE_SPECS[config.shape];
  const matte = config.material === 'plush_felt';
  const chrome = config.material === 'cyber_mercury';
  const jelly = config.material === 'jelly_slime';
  const outline = silhouettePath(config.shape, CENTER.x, CENTER.y, UNIT);
  const deep = mixHex(config.primary_color, '#0a2a52', chrome ? 0.52 : jelly ? 0.14 : 0.24);
  // Studio light greys a saturated colour a touch in 3D; the flat body follows suit.
  const lit = mixHex(config.primary_color, '#8c93d2', jelly || matte ? 0.05 : 0.13);
  const stance = posture(createPosture(), status, 0, 1, true);
  const prop = POSE_PROPS[status];
  const orbit = orbitFor(config, status, orbitColors);
  const showProp = prop && prop !== 'orbit' && !(prop === 'alert' && hideAlert);
  const framing = scale / 1.04;
  const lean = (-stance.roll * 180) / Math.PI;

  return (
    <svg
      className="css-droplet"
      viewBox="0 0 100 100"
      aria-hidden
      data-status={status}
      data-eyes={eyeExpression(config.resting_expression, status, celebrating)}
    >
      <defs>
        {chrome ? (
          <linearGradient id={`body-${id}`} x1="0.2" y1="0" x2="0.45" y2="1">
            <stop offset="0%" stopColor={mixHex(config.primary_color, '#ffffff', 0.62)} />
            <stop offset="34%" stopColor={mixHex(config.primary_color, '#ffffff', 0.18)} />
            <stop offset="66%" stopColor={lit} />
            <stop offset="86%" stopColor={deep} />
            <stop offset="100%" stopColor={mixHex(config.primary_color, '#ffffff', 0.1)} />
          </linearGradient>
        ) : (
          <radialGradient id={`body-${id}`} cx="42%" cy="40%" r="72%">
            <stop offset="0%" stopColor={mixHex(config.primary_color, '#ffffff', matte ? 0.16 : 0.26)} />
            <stop offset="60%" stopColor={lit} />
            <stop offset="100%" stopColor={deep} />
          </radialGradient>
        )}
        <radialGradient id={`glow-${id}`}>
          <stop offset="0%" stopColor={config.core_glow_color} stopOpacity={matte ? 0.3 : chrome ? 0.3 : 0.82} />
          <stop offset="100%" stopColor={config.core_glow_color} stopOpacity="0" />
        </radialGradient>
        <clipPath id={`clip-${id}`}>
          <path d={outline} />
        </clipPath>
      </defs>
      <g transform={`translate(${CENTER.x} ${CENTER.y}) scale(${framing}) translate(${-CENTER.x} ${-CENTER.y})`}>
        <g
          transform={`translate(${CENTER.x + stance.x * UNIT} ${CENTER.y - stance.y * UNIT}) rotate(${lean}) scale(${stance.scaleX} ${stance.scaleY}) translate(${-CENTER.x} ${-CENTER.y})`}
        >
          {matte && <FeltPile shape={config.shape} color={config.primary_color} />}
          <path className="css-droplet-body" d={outline} fill={`url(#body-${id})`} />
          <g clipPath={`url(#clip-${id})`}>
            <ellipse cx={CENTER.x} cy={face.y + 20} rx="25" ry="15" fill={`url(#glow-${id})`} />
          </g>
          {!matte && <path className="css-droplet-shine" d={crescentPath(config.shape)} style={jelly ? { opacity: 0.34 } : undefined} />}
          {jelly &&
            [
              [0.64, -0.27, 3.6],
              [-0.66, -0.19, 2.7],
              [0.28, 0.42, 2.4],
            ].map(([across, up, r]) => {
              const height = spec.faceY + up;
              return (
                <circle
                  key={up}
                  cx={CENTER.x + across * radiusAt(config.shape, height) * UNIT}
                  cy={CENTER.y - height * UNIT}
                  r={r}
                  fill="#ffffff"
                  fillOpacity="0.18"
                  stroke={mixHex(config.primary_color, '#ffffff', 0.7)}
                  strokeWidth="1"
                />
              );
            })}
          {config.shape === 'sui_dragon_chibi' &&
            [-1, 1].map((side) => {
              const hornX = CENTER.x + side * 0.43 * UNIT;
              const hornY = CENTER.y - (profileBounds(config.shape).top - 0.17) * UNIT;
              return <ellipse key={side} cx={hornX} cy={hornY} rx="3.1" ry="6.6" fill={config.accent_color} transform={`rotate(${side * 31} ${hornX} ${hornY})`} />;
            })}
          <FlatWardrobe config={config} layer="head" />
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
          <FlatWardrobe config={config} layer="eyes" />
        </g>
        {/* Stickers and orbiters use the 3D droplet's own units, with y pointing up. */}
        <g transform={`translate(${CENTER.x} ${CENTER.y}) scale(${UNIT} ${-UNIT})`}>
          {orbit && <CssOrbit colors={orbit.colors} compact={compact} />}
          {showProp && (
            <CssSticker
              prop={prop}
              shape={config.shape}
              accent={config.accent_color}
              trim={mixHex(config.accent_color, '#ffffff', 0.08)}
              compact={compact}
            />
          )}
        </g>
      </g>
    </svg>
  );
}
