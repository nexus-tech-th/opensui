/**
 * Flat twins of the 3D pose props, held at their resting frame. Every group is drawn in the 3D
 * droplet's own units (y up), so the two renderers place things identically.
 * No stroked <path> here: only the eyes may be stroked paths, so nothing can ever pose as a mouth.
 */
import type { ReactNode } from 'react';
import type { DropletShape } from '../../types/protocol';
import { mixHex } from '../../lib/utils';
import { POSE_COLORS, type PoseProp } from './poses';
import { SHAPE_SPECS, profileBounds, radiusAt, silhouettePath } from './profiles';

const { paper, paperLine } = POSE_COLORS;

function At({ x, y, scale = 1, turn = 0, children }: { x: number; y: number; scale?: number; turn?: number; children: ReactNode }) {
  return <g transform={`translate(${x} ${y}) scale(${scale}) rotate(${turn})`}>{children}</g>;
}

/** A centred rounded rectangle, optionally turned (degrees, anticlockwise). */
function Bar({ width, height, fill, x = 0, y = 0, turn = 0 }: { width: number; height: number; fill: string; x?: number; y?: number; turn?: number }) {
  return (
    <rect
      x={-width / 2}
      y={-height / 2}
      width={width}
      height={height}
      rx={Math.min(width, height) / 2}
      fill={fill}
      transform={`translate(${x} ${y}) rotate(${turn})`}
    />
  );
}

const ARROW = '0,0 0,-0.46 0.115,-0.355 0.19,-0.53 0.29,-0.485 0.215,-0.315 0.355,-0.315';

function Letter() {
  const points = '-0.065,0.073 0.065,0.073 -0.065,-0.073 0.065,-0.073';
  return (
    <>
      <polyline points={points} fill="none" stroke={paper} strokeWidth="0.085" strokeLinecap="round" strokeLinejoin="round" />
      <polyline points={points} fill="none" stroke={POSE_COLORS.sleep} strokeWidth="0.048" strokeLinecap="round" strokeLinejoin="round" />
    </>
  );
}

/** Points along a belt around the body, as seen from slightly above. */
function belt(from: number, to: number, radius: number): string {
  return Array.from({ length: 19 }, (_, index) => {
    const angle = from + ((to - from) * index) / 18;
    return `${(Math.cos(angle) * radius).toFixed(3)},${(-0.36 + Math.sin(angle) * radius * 0.4).toFixed(3)}`;
  }).join(' ');
}

export function CssSticker({
  prop,
  shape,
  accent,
  trim,
  compact,
}: {
  prop: PoseProp;
  shape: DropletShape;
  accent: string;
  trim: string;
  compact: boolean;
}) {
  const boost = compact ? 1.22 : 1;
  // Hairlines disappear at 40px, so small avatars draw their rings heavier, as in 3D.
  const weight = compact ? 1.8 : 1;
  const { top, bottom } = profileBounds(shape);
  switch (prop) {
    case 'alert':
      return (
        <At x={0.86} y={0.82} scale={boost}>
          <circle r="0.4" fill={POSE_COLORS.alert} opacity="0.28" />
          <circle r="0.3" fill={paper} />
          <circle r="0.25" fill={POSE_COLORS.alert} />
          <Bar width={0.095} height={0.23} y={0.05} fill={paper} />
          <circle cy="-0.13" r="0.055" fill={paper} />
        </At>
      );
    case 'review':
      return (
        <At x={0.9} y={0.7} scale={boost} turn={-7}>
          <rect x="-0.25" y="-0.3" width="0.5" height="0.6" rx="0.11" fill={paperLine} />
          <rect x="-0.215" y="-0.265" width="0.43" height="0.53" rx="0.08" fill={paper} />
          <Bar width={0.27} height={0.055} y={0.13} fill={paperLine} />
          <Bar width={0.19} height={0.055} x={-0.04} y={0.02} fill={paperLine} />
          <At x={0.14} y={-0.2}>
            <circle r="0.19" fill={paper} />
            <circle r="0.155" fill={POSE_COLORS.check} />
            <polyline points="-0.085,-0.002 -0.025,-0.062 0.085,0.062" fill="none" stroke={paper} strokeWidth="0.05" strokeLinecap="round" strokeLinejoin="round" />
          </At>
        </At>
      );
    case 'thought':
      return (
        <At x={0.82} y={0.76} scale={boost}>
          {[
            [-0.27, -0.24, 0.062],
            [-0.12, -0.06, 0.1],
            [0.1, 0.17, 0.2],
          ].map(([x, y, r]) => (
            <g key={r}>
              <circle cx={x} cy={y} r={r + (compact ? 0.055 : 0.032)} fill={trim} />
              <circle cx={x} cy={y} r={r} fill={paper} />
            </g>
          ))}
          {[0.015, 0.1, 0.185].map((x) => (
            <circle key={x} cx={x} cy="0.17" r="0.03" fill={trim} />
          ))}
        </At>
      );
    case 'chat':
      return (
        <At x={0.8} y={0.82} scale={boost}>
          <polygon points="-0.27,-0.1 -0.36,-0.35 -0.04,-0.2" fill={trim} />
          <rect x="-0.35" y="-0.22" width="0.7" height="0.44" rx="0.21" fill={trim} />
          <polygon points="-0.23,-0.1 -0.3,-0.27 -0.07,-0.16" fill={paper} />
          <rect x="-0.315" y="-0.185" width="0.63" height="0.37" rx="0.18" fill={paper} />
          {[-0.15, 0, 0.15].map((x) => (
            <circle key={x} cx={x} r="0.052" fill={trim} />
          ))}
        </At>
      );
    case 'hourglass':
      return (
        <At x={0.95} y={0.6} scale={boost}>
          <polygon points="-0.19,0.27 0.19,0.27 0.045,0 0.19,-0.27 -0.19,-0.27 -0.045,0" fill={paperLine} />
          <polygon points="-0.14,0.24 0.14,0.24 0.012,0.005 0.14,-0.24 -0.14,-0.24 -0.012,0.005" fill={paper} />
          <polygon points="-0.07,0.11 0.07,0.11 0,0" fill={POSE_COLORS.sand} />
          <polygon points="-0.09,-0.235 0.09,-0.235 0,-0.12" fill={POSE_COLORS.sand} />
          <Bar width={0.47} height={0.085} y={0.29} fill={POSE_COLORS.wood} />
          <Bar width={0.47} height={0.085} y={-0.29} fill={POSE_COLORS.wood} />
        </At>
      );
    case 'cursor':
      return (
        <At x={0.68} y={0.1} scale={boost}>
          <circle r="0.17" fill="none" stroke={POSE_COLORS.cursor} strokeWidth="0.04" opacity="0.55" />
          <polygon points={ARROW} fill={POSE_COLORS.cursor} stroke={paper} strokeWidth="0.07" strokeLinejoin="round" paintOrder="stroke" />
        </At>
      );
    case 'sleep':
      return (
        <>
          {[0.12, 0.45, 0.8].map((phase) => (
            <At key={phase} x={0.56 + phase * 0.44} y={0.46 + phase * 0.6} scale={(0.62 + phase * 0.58) * (compact ? 1.24 : 1)}>
              <Letter />
            </At>
          ))}
        </>
      );
    case 'heal':
      return (
        <>
          {[
            [-0.98, 0.2, 1.05],
            [0.96, -0.1, 0.86],
            [-0.78, 0.7, 0.7],
          ].map(([x, y, size]) => (
            <At key={x} x={x} y={y} scale={size * (compact ? 1.28 : 1)}>
              <Bar width={0.27} height={0.135} fill={paper} />
              <Bar width={0.135} height={0.27} fill={paper} />
              <Bar width={0.215} height={0.08} fill={POSE_COLORS.heal} />
              <Bar width={0.08} height={0.215} fill={POSE_COLORS.heal} />
            </At>
          ))}
          <At x={0.66} y={0.34} turn={14}>
            <path d="M0 0.17C0.04 0.08 0.1 0.01 0.1 -0.04C0.1 -0.14 -0.1 -0.14 -0.1 -0.04C-0.1 0.01 -0.04 0.08 0 0.17Z" fill={paper} />
            <path d="M0 0.11C0.03 0.05 0.065 0.01 0.065 -0.035C0.065 -0.1 -0.065 -0.1 -0.065 -0.035C-0.065 0.01 -0.03 0.05 0 0.11Z" fill={POSE_COLORS.sweat} />
          </At>
        </>
      );
    case 'squeeze': {
      const height = SHAPE_SPECS[shape].faceY - 0.04;
      const reach = Math.min(1.17, radiusAt(shape, height) + 0.25) - 0.07;
      const colour = mixHex(accent, '#0b2a6b', 0.12);
      return (
        <>
          {[-1, 1].map((side) => (
            <At key={side} x={side * reach} y={height}>
              {[
                [paper, 0.095],
                [colour, 0.05],
              ].map(([stroke, width]) => (
                <polyline key={width} points={`${side * 0.07},0.15 ${side * -0.07},0 ${side * 0.07},-0.15`} fill="none" stroke={stroke as string} strokeWidth={width} strokeLinecap="round" strokeLinejoin="round" />
              ))}
            </At>
          ))}
        </>
      );
    }
    case 'bubbles':
      return (
        <>
          {[
            [0.98, -0.42, 0.15],
            [-1.02, 0.02, 0.11],
            [0.86, 0.5, 0.1],
            [-0.8, 0.66, 0.13],
          ].map(([x, y, r]) => (
            <At key={y} x={x} y={y} scale={compact ? 1.2 : 1}>
              <circle r={r} fill={accent} fillOpacity="0.2" stroke={mixHex(accent, '#0b3a66', 0.12)} strokeWidth="0.045" />
              <circle cx={-r * 0.3} cy={r * 0.32} r={r * 0.2} fill={paper} />
            </At>
          ))}
        </>
      );
    case 'ripple':
      return (
        <>
          {[
            [1.02, 0.75],
            [1.2, 0.4],
          ].map(([rx, opacity]) => (
            <ellipse key={rx} cx="0" cy={bottom + 0.13} rx={rx} ry={rx * 0.28} fill="none" stroke={accent} strokeWidth={0.048 * weight} opacity={opacity} />
          ))}
        </>
      );
    case 'scan': {
      const y = bottom + 0.17 + 0.09 * (top - bottom - 0.55);
      const rx = radiusAt(shape, y) + 0.085;
      return (
        <>
          <ellipse cx="0" cy={y} rx={rx} ry={rx * 0.17} fill="none" stroke={POSE_COLORS.scan} strokeWidth="0.15" opacity="0.26" />
          <ellipse cx="0" cy={y} rx={rx} ry={rx * 0.17} fill="none" stroke={POSE_COLORS.scan} strokeWidth={0.05 * weight} />
        </>
      );
    }
    case 'swap':
      return (
        <>
          {[
            { colour: POSE_COLORS.swap, from: 3.55, to: 5.6 },
            { colour: trim, from: 0.41, to: 2.46 },
          ].map(({ colour, from, to }) => {
            const [x, y] = belt(to, to, 1.19).split(' ')[0].split(',').map(Number);
            const heading = (Math.atan2(Math.cos(to) * 0.4, -Math.sin(to)) * 180) / Math.PI;
            return (
              <g key={from}>
                <polyline points={belt(from, to, 1.19)} fill="none" stroke={colour} strokeWidth={0.08 * (compact ? 1.5 : 1)} strokeLinecap="round" />
                <polygon points="0.17,0 -0.06,0.125 -0.06,-0.125" fill={colour} transform={`translate(${x} ${y}) rotate(${heading})`} />
              </g>
            );
          })}
        </>
      );
    default:
      return null;
  }
}

/** Where the 3D orbit sits in its resting frame. */
export function CssOrbit({ colors, compact }: { colors: string[]; compact: boolean }) {
  const radius = compact ? 1.14 : 1.22;
  const unit = (compact ? 1.42 : 1.16) * 0.105;
  return (
    <>
      {colors.map((colour, index) => {
        const angle = 0.59 + (index / colors.length) * Math.PI * 2;
        const depth = Math.sin(angle);
        return (
          <g key={`${colour}-${index}`} transform={`translate(${Math.cos(angle) * radius} ${-0.46 - depth * 0.34}) scale(1 -1)`}>
            <path d={silhouettePath('classic_tear', 0, 0, unit * (1 + depth * 0.12))} fill={colour} />
            <circle cx={-unit * 0.3} cy={unit * 0.2} r={unit * 0.22} fill={paper} opacity="0.9" />
          </g>
        );
      })}
    </>
  );
}
