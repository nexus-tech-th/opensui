/** One window-level pointer tracker, so every droplet can look toward the cursor wherever it is. */

export interface Gaze {
  /** -1 (left) … 1 (right) */
  x: number;
  /** -1 (down) … 1 (up) */
  y: number;
}

export const MAX_YAW = 0.34;
export const MAX_PITCH = 0.17;
/** Distance in CSS pixels at which the droplet is looking as far as it will go. */
const REACH_PX = 360;
/** A resting cursor stops holding the droplet's attention after this long. */
const ATTENTION_MS = 6_000;

const pointer = { x: 0, y: 0, at: Number.NEGATIVE_INFINITY };
let subscribers = 0;

function clamp(value: number, limit: number): number {
  return Math.min(limit, Math.max(-limit, value));
}

export function setPointerForTests(x: number, y: number, at: number): void {
  pointer.x = x;
  pointer.y = y;
  pointer.at = at;
}

function onMove(event: PointerEvent): void {
  pointer.x = event.clientX;
  pointer.y = event.clientY;
  pointer.at = performance.now();
}

function onLeave(event: PointerEvent): void {
  if (!event.relatedTarget) pointer.at = Number.NEGATIVE_INFINITY;
}

export function trackPointer(): () => void {
  if (subscribers === 0) {
    window.addEventListener('pointermove', onMove, { passive: true });
    window.addEventListener('pointerout', onLeave, { passive: true });
  }
  subscribers += 1;
  return () => {
    subscribers -= 1;
    if (subscribers === 0) {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerout', onLeave);
    }
  };
}

export function gazeFor(rect: { left: number; top: number; width: number; height: number }, now: number): Gaze {
  if (now - pointer.at > ATTENTION_MS) return { x: 0, y: 0 };
  return {
    x: clamp((pointer.x - (rect.left + rect.width / 2)) / REACH_PX, 1),
    y: clamp((rect.top + rect.height / 2 - pointer.y) / REACH_PX, 1),
  };
}

/** Body rotation for a gaze, clamped so a droplet never turns its face away. */
export function gazeAngles(gaze: Gaze): { yaw: number; pitch: number } {
  return { yaw: clamp(gaze.x * MAX_YAW, MAX_YAW), pitch: clamp(-gaze.y * MAX_PITCH, MAX_PITCH) };
}
