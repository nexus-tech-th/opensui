/** How the whole body stands for each live state. Writes into one reused object every frame. */
import type { AgentStatus } from '../../types/protocol';
import { squeezePress } from './poses';

export interface Posture {
  scaleX: number;
  scaleY: number;
  x: number;
  y: number;
  /** Radians about the vertical axis; positive turns the face to the viewer's right. */
  yaw: number;
  /** Radians of lean; negative tips the head to the viewer's right. */
  roll: number;
}

export function createPosture(): Posture {
  return { scaleX: 1, scaleY: 1, x: 0, y: 0, yaw: 0, roll: 0 };
}

export function posture(out: Posture, status: AgentStatus, time: number, jelly: number, still: boolean): Posture {
  out.scaleX = 1;
  out.scaleY = 1;
  out.x = 0;
  out.y = 0;
  out.yaw = 0;
  out.roll = 0;
  // Every oscillation reads this clock; held at zero, reduced motion keeps only the held stance.
  const beatTime = still ? 0 : time;
  switch (status) {
    case 'CODING': {
      // A jelly bounce: stretch on the way up, squash on landing, seat kept on the floor.
      const beat = Math.sin(beatTime * 8.5);
      const air = Math.max(0, beat);
      const land = Math.max(0, -beat) ** 2;
      out.scaleX = 1 - air * 0.03 * jelly + land * 0.07 * jelly;
      out.scaleY = 1 + air * 0.045 * jelly - land * 0.08 * jelly;
      out.y = air * 0.09 + (out.scaleY - 1) * 0.8;
      break;
    }
    case 'PLANNING':
      out.roll = -0.09 + Math.sin(beatTime * 0.9) * 0.03;
      out.yaw = 0.07;
      out.x = -0.05;
      break;
    case 'ROUTINE_CHECKING':
      out.yaw = Math.sin(beatTime * 0.9) * 0.2;
      break;
    case 'WAITING_FOR_CHILDREN':
      out.roll = Math.sin(beatTime * 0.95) * 0.04;
      break;
    case 'SELF_HEALING':
      out.x = Math.sin(beatTime * 26) * 0.012;
      break;
    case 'COMPACTING': {
      const press = squeezePress(still ? 0.5 : time);
      out.scaleX = 0.95 - press * 0.12;
      out.scaleY = 0.87 + press * 0.05;
      out.y = -0.06;
      break;
    }
    case 'HUMAN_TAKEOVER':
      // Steps aside, a size smaller, and watches the person work.
      out.x = -0.2;
      out.scaleX = 0.9;
      out.scaleY = 0.9;
      out.yaw = 0.17;
      out.roll = 0.07;
      out.y = -0.07;
      break;
    case 'FAILOVER_SWITCHING':
      out.roll = Math.sin(beatTime * 3.1) * 0.06;
      break;
    case 'RATE_LIMIT_WAITING': {
      // A long sigh now and then.
      const sigh = Math.max(0, Math.sin(beatTime * 0.9)) ** 4;
      out.scaleX = 1.03 + sigh * 0.025;
      out.scaleY = 0.95 - sigh * 0.03;
      out.y = -0.07;
      out.x = -0.09;
      out.roll = 0.04;
      break;
    }
    case 'WAITING_TEAMMATE':
      out.roll = -0.1;
      out.x = -0.09;
      out.y = -0.04;
      break;
    case 'NEEDS_REVIEW':
    case 'NEEDS_YOU':
      out.x = -0.07;
      out.y = -0.03;
      break;
    case 'PAUSED':
      // Slumped into a comfy puddle.
      out.scaleX = 1.05;
      out.scaleY = 0.92;
      out.y = -0.1;
      out.x = -0.04;
      out.roll = 0.05;
      break;
    default:
      break;
  }
  return out;
}
