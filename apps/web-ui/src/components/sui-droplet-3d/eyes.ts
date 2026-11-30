/**
 * The whole face is two solid jet-black eyes: no whites, no mouth, no eyebrows. Every resting
 * expression and live state is told through their shape, spacing, gaze, blink, and the body's
 * posture. Shared by the WebGL droplet, the flat SVG fallback, and the studio thumbnails.
 */
import type { AgentStatus, RestingExpression } from '../../types/protocol';

export const EYE_COLOR = '#090d14';

/** `oval` is a plump glossy bead; `happy` is a ^ arc; `sleep` is a closed ◡ arc; `squeeze` is a > < pair. */
export type EyeKind = 'oval' | 'happy' | 'sleep' | 'squeeze';

/** -1 is the left eye and 1 the right one. */
export type EyeSideSign = -1 | 1;

export interface EyeSide {
  /** Size relative to the pair, for a playful asymmetry. */
  scale: number;
  /** Extra height for this eye alone, in droplet units. */
  raise: number;
}

export interface EyeStyle {
  kind: EyeKind;
  /** Full width and height of one eye, in droplet units on the classic tear. */
  width: number;
  height: number;
  /** Half the distance between the eye centres. */
  spacing: number;
  /** Offset of the pair from the shape's face line. */
  raise: number;
  /** Radians; positive leans the tops of the eyes outward. */
  lean: number;
  /** Superellipse exponent: 2 is an ellipse, higher is more capsule-like. */
  squircle: number;
  /** Half the line width of an arc eye. */
  stroke: number;
  /** A whisper of translucent blush beneath the eyes. */
  cheeks: boolean;
  left: EyeSide;
  right: EyeSide;
}

const EVEN: EyeSide = { scale: 1, raise: 0 };

const BASE: EyeStyle = {
  kind: 'oval',
  // Plump rather than slim: a rounder bead reads as friendly where a narrow one reads as vacant.
  width: 0.196,
  height: 0.272,
  spacing: 0.27,
  raise: 0,
  lean: 0,
  squircle: 2.35,
  stroke: 0.03,
  cheeks: false,
  left: EVEN,
  right: EVEN,
};

export const EYE_STYLES: Record<RestingExpression, EyeStyle> = {
  cheerful: BASE,
  attentive: { ...BASE, width: 0.186, height: 0.298 },
  curious: { ...BASE, width: 0.184, height: 0.258, left: { scale: 0.88, raise: -0.012 }, right: { scale: 1.16, raise: 0.024 } },
  proud: { ...BASE, height: 0.25, raise: 0.06, lean: 0.14 },
  calm_zen: { ...BASE, kind: 'sleep', width: 0.22, height: 0.078, stroke: 0.027 },
  excited: { ...BASE, kind: 'happy', width: 0.215, height: 0.108, stroke: 0.036, raise: 0.01 },
  shy: { ...BASE, width: 0.135, height: 0.178, spacing: 0.2, raise: -0.045, squircle: 2.1, cheeks: true },
  cool: { ...BASE, width: 0.252, height: 0.122, spacing: 0.285, squircle: 3.1 },
};

/** Effort: both eyes screwed shut, pointing at each other (> <). */
const SQUEEZE: EyeStyle = { ...BASE, kind: 'squeeze', width: 0.15, height: 0.17, stroke: 0.032, spacing: 0.265 };

/** Half-lidded and a touch droopy: wide awake, but there is nothing to do except wait. */
const PATIENT: EyeStyle = { ...BASE, width: 0.2, height: 0.15, lean: -0.2, squircle: 2.6, raise: -0.02 };

/** Statuses in which a droplet is heads-down: eyes open, gaze drifting across its work. */
const WORKING: readonly AgentStatus[] = ['CODING', 'VERIFYING', 'PLANNING'];

export function isWorkingStatus(status: AgentStatus): boolean {
  return WORKING.includes(status);
}

/** What the eyes should look like right now: live state first, then the chosen resting look. */
export function eyeExpression(resting: RestingExpression, status: AgentStatus, celebrating = false): RestingExpression {
  if (status === 'PAUSED') return 'calm_zen';
  if (celebrating) return 'excited';
  // A droplet at work, or asking for you, never looks asleep.
  if (isWorkingStatus(status)) return 'attentive';
  // The same holds for every other live state: closed zen eyes belong to Idle (and Paused) only.
  if (status !== 'IDLE' && resting === 'calm_zen') return 'attentive';
  return resting;
}

/**
 * Small avatars (sidebar rows, header, pinned chips) draw the same face slightly larger and with
 * heavier lines, or a 40px droplet's eyes would be two-pixel specks and its arcs would vanish.
 */
const COMPACT = { size: 1.24, spacing: 1.07, stroke: 1.5 };
const compactCache = new WeakMap<EyeStyle, EyeStyle>();

export function compactEyeStyle(style: EyeStyle): EyeStyle {
  let compact = compactCache.get(style);
  if (!compact) {
    const arc = style.kind !== 'oval';
    compact = {
      ...style,
      width: style.width * (arc ? 1.18 : COMPACT.size),
      height: style.height * (arc ? 1.3 : COMPACT.size),
      spacing: style.spacing * COMPACT.spacing,
      stroke: style.stroke * COMPACT.stroke,
    };
    compactCache.set(style, compact);
  }
  return compact;
}

export function eyeStyle(resting: RestingExpression, status: AgentStatus, celebrating = false, compact = false): EyeStyle {
  let style = EYE_STYLES[eyeExpression(resting, status, celebrating)] ?? BASE;
  if (!celebrating && status === 'COMPACTING') style = SQUEEZE;
  if (!celebrating && status === 'RATE_LIMIT_WAITING') style = PATIENT;
  return compact ? compactEyeStyle(style) : style;
}

/** Control point for an arc eye at `t` in [-1, 1], relative to the eye's centre. */
export function arcPoint(
  style: Pick<EyeStyle, 'kind' | 'width' | 'height'>,
  t: number,
  side: EyeSideSign = -1,
): { x: number; y: number } {
  // A chevron whose point faces the other eye.
  if (style.kind === 'squeeze') return { x: side * (Math.abs(t) - 0.5) * style.width, y: (t * style.height) / 2 };
  const bend = style.height * (1 - t * t) - style.height / 2;
  return { x: (t * style.width) / 2, y: style.kind === 'happy' ? bend : -bend };
}
