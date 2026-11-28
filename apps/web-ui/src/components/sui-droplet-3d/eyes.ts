/**
 * The whole face is two solid jet-black eyes: no whites, no mouth, no eyebrows. Every resting
 * expression and live state is told through their shape, spacing, gaze, blink, and the body's
 * posture. Shared by the WebGL droplet, the flat SVG fallback, and the studio thumbnails.
 */
import type { AgentStatus, RestingExpression } from '../../types/protocol';

export const EYE_COLOR = '#090d14';

/** `oval` is a plump glossy bead; `happy` is a ^ arc; `sleep` is a closed ◡ arc. */
export type EyeKind = 'oval' | 'happy' | 'sleep';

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
  width: 0.178,
  height: 0.27,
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
  attentive: { ...BASE, width: 0.172, height: 0.292 },
  curious: { ...BASE, width: 0.17, height: 0.255, left: { scale: 0.88, raise: -0.012 }, right: { scale: 1.16, raise: 0.024 } },
  proud: { ...BASE, height: 0.25, raise: 0.06, lean: 0.14 },
  calm_zen: { ...BASE, kind: 'sleep', width: 0.215, height: 0.072, stroke: 0.025 },
  excited: { ...BASE, kind: 'happy', width: 0.215, height: 0.108, stroke: 0.036, raise: 0.01 },
  shy: { ...BASE, width: 0.135, height: 0.178, spacing: 0.2, raise: -0.045, squircle: 2.1, cheeks: true },
  cool: { ...BASE, width: 0.25, height: 0.112, spacing: 0.285, squircle: 3.1 },
};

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
  if (status === 'NEEDS_YOU' && resting === 'calm_zen') return 'attentive';
  return resting;
}

export function eyeStyle(resting: RestingExpression, status: AgentStatus, celebrating = false): EyeStyle {
  return EYE_STYLES[eyeExpression(resting, status, celebrating)] ?? BASE;
}

/** Control point for an arc eye at `t` in [-1, 1], relative to the eye's centre. */
export function arcPoint(style: Pick<EyeStyle, 'kind' | 'width' | 'height'>, t: number): { x: number; y: number } {
  const bend = style.height * (1 - t * t) - style.height / 2;
  return { x: (t * style.width) / 2, y: style.kind === 'happy' ? bend : -bend };
}
