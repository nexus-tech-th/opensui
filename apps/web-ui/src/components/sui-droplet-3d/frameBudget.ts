/**
 * Decides whether the single shared canvas needs to draw at all, and how often.
 * Only droplets that are actually on screen count towards the budget.
 */
export interface FrameNeeds {
  active: boolean;
  hovered: boolean;
  visible: boolean;
}

export interface FrameRegistration {
  update: (next: Partial<FrameNeeds>) => void;
  release: () => void;
}

export const FRAME_INTERVAL = {
  idle: 1000 / 28,
  active: 1000 / 60,
  hover: 1000 / 90,
  reducedMotion: 1000 / 10,
} as const;

let visibleInstances = 0;
let activeInstances = 0;
let hoveredInstances = 0;
let boostUntil = 0;
let reducedMotion = false;
const listeners = new Set<() => void>();

function count(needs: FrameNeeds, direction: 1 | -1): void {
  if (!needs.visible) return;
  visibleInstances = Math.max(0, visibleInstances + direction);
  if (needs.active) activeInstances = Math.max(0, activeInstances + direction);
  if (needs.hovered) hoveredInstances = Math.max(0, hoveredInstances + direction);
}

function wake(): void {
  listeners.forEach((listener) => listener());
}

export function registerDropletFrameNeeds(
  initial: Omit<FrameNeeds, 'visible'> & { visible?: boolean },
): FrameRegistration {
  let current: FrameNeeds = { visible: true, ...initial };
  let released = false;
  count(current, 1);
  wake();

  return {
    update(next) {
      if (released) return;
      const merged = { ...current, ...next };
      if (merged.active === current.active && merged.hovered === current.hovered && merged.visible === current.visible) {
        return;
      }
      count(current, -1);
      current = merged;
      count(current, 1);
      wake();
    },
    release() {
      if (released) return;
      released = true;
      count(current, -1);
      wake();
    },
  };
}

export function visibleDropletCount(): number {
  return visibleInstances;
}

/** With nothing on screen, or the tab hidden, the render loop stops completely. */
export function shouldRenderDroplets(documentHidden = false): boolean {
  return visibleInstances > 0 && !documentHidden;
}

/** Briefly renders at full rate so droplets stay glued to their DOM slots while the page scrolls. */
export function boostFrameBudget(durationMs = 220, now = performance.now()): void {
  boostUntil = Math.max(boostUntil, now + durationMs);
  wake();
}

export function setFrameBudgetReducedMotion(value: boolean): void {
  reducedMotion = value;
  wake();
}

export function adaptiveFrameIntervalMs(now = performance.now()): number {
  if (now < boostUntil) return FRAME_INTERVAL.hover;
  if (reducedMotion) return FRAME_INTERVAL.reducedMotion;
  if (hoveredInstances > 0) return FRAME_INTERVAL.hover;
  if (activeInstances > 0) return FRAME_INTERVAL.active;
  return FRAME_INTERVAL.idle;
}

export function subscribeFrameBudget(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function resetFrameBudgetForTests(): void {
  visibleInstances = 0;
  activeInstances = 0;
  hoveredInstances = 0;
  boostUntil = 0;
  reducedMotion = false;
  listeners.clear();
}
