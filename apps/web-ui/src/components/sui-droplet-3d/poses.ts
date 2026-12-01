/**
 * What each live state carries so all fifteen poses read apart at a glance. The WebGL droplet and
 * the flat SVG fallback both read this table, so a swap between them never changes the meaning.
 * Deliberately free of three.js: the fallback lives in the main bundle.
 */
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';
import { mixHex } from '../../lib/utils';

export type PoseProp =
  | 'ripple' // routine rounds
  | 'thought' // thinking it through
  | 'bubbles' // jelly-bouncing at the keyboard
  | 'orbit' // little workers circling their parent
  | 'scan' // a checking ring sweeping the body
  | 'heal' // plus signs and a bead of sweat
  | 'squeeze' // pressed in from both sides
  | 'cursor' // a person has the controls
  | 'swap' // two arrows trading places
  | 'hourglass'
  | 'chat' // someone else is typing
  | 'review' // a finished sheet, ready to read
  | 'alert' // the amber "!"
  | 'sleep'; // Zzz

export const POSE_PROPS: Record<AgentStatus, PoseProp | null> = {
  IDLE: null,
  ROUTINE_CHECKING: 'ripple',
  PLANNING: 'thought',
  CODING: 'bubbles',
  WAITING_FOR_CHILDREN: 'orbit',
  VERIFYING: 'scan',
  SELF_HEALING: 'heal',
  COMPACTING: 'squeeze',
  HUMAN_TAKEOVER: 'cursor',
  FAILOVER_SWITCHING: 'swap',
  RATE_LIMIT_WAITING: 'hourglass',
  WAITING_TEAMMATE: 'chat',
  NEEDS_REVIEW: 'review',
  NEEDS_YOU: 'alert',
  PAUSED: 'sleep',
};

/** Fixed sticker colours: bright enough on the dark theme, deep enough on the light ones. */
export const POSE_COLORS = {
  alert: '#f59e0b',
  check: '#10b981',
  scan: '#14d6a4',
  heal: '#22c58b',
  swap: '#ff8a4c',
  sleep: '#7c84f5',
  cursor: '#7c5cff',
  paper: '#ffffff',
  paperLine: '#94a3b8',
  sand: '#f2a93b',
  wood: '#b7773d',
  sweat: '#8fdcff',
} as const;

/**
 * One orbiting droplet per delegated worker. Orbiters mean delegation (or an owner's chosen
 * particle look) and nothing else: when every busy state had them, none of them said anything.
 */
export function orbitFor(
  config: SuiDropletConfig,
  status: AgentStatus,
  orbitColors?: string[],
): { colors: string[]; delegating: boolean } | null {
  const delegating = (orbitColors?.length ?? 0) > 0 || status === 'WAITING_FOR_CHILDREN';
  if (!delegating && (config.particles !== 'orbit_drops' || status === 'PAUSED')) return null;
  const colors = orbitColors?.length
    ? orbitColors
    : [config.accent_color, mixHex(config.core_glow_color, config.accent_color, 0.35), mixHex(config.primary_color, '#ffffff', 0.35)];
  return { colors: colors.slice(0, 6), delegating };
}

/** The compaction squeeze, 0 (released) to 1 (pressed); the body and the side chevrons share it. */
export function squeezePress(time: number): number {
  return 0.5 - 0.5 * Math.cos(time * 3.6);
}
