/**
 * The shared canvas floats above the whole page, so it knows nothing about DOM clipping or
 * stacking. This registry restores both: each droplet is scissored to its scroll containers, and
 * stands down while a popover, drawer, or toast covers it.
 */
import { useEffect, type RefObject } from 'react';
import { boostFrameBudget } from './frameBudget';
import { gazeFor, type Gaze } from './pointer';

export interface Box {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

export interface DropletRecord {
  element: HTMLElement | null;
  gaze: Gaze;
  /** `undefined` = not measured yet, `null` = paint nothing. Viewport CSS pixels. */
  clip: Box | null | undefined;
  occluded: boolean;
  clippers: Element[] | null;
  onOcclusionChange: ((occluded: boolean) => void) | null;
  onFirstPaint: (() => void) | null;
}

const droplets = new Set<DropletRecord>();
const occluders = new Set<HTMLElement>();
let sweepCount = 0;

export function createDropletRecord(): DropletRecord {
  return {
    element: null,
    gaze: { x: 0, y: 0 },
    clip: undefined,
    occluded: false,
    clippers: null,
    onOcclusionChange: null,
    onFirstPaint: null,
  };
}

export function isEmptyBox(box: Box): boolean {
  return box.right - box.left < 1 || box.bottom - box.top < 1;
}

export function intersectBoxes(a: Box, b: Box): Box | null {
  const box = {
    left: Math.max(a.left, b.left),
    top: Math.max(a.top, b.top),
    right: Math.min(a.right, b.right),
    bottom: Math.min(a.bottom, b.bottom),
  };
  return box.right > box.left && box.bottom > box.top ? box : null;
}

function findClippers(element: HTMLElement): Element[] {
  const clippers: Element[] = [];
  for (let node = element.parentElement; node && node !== document.body; node = node.parentElement) {
    const style = window.getComputedStyle(node);
    if ([style.overflow, style.overflowX, style.overflowY].some((value) => value && value !== 'visible')) {
      clippers.push(node);
    }
  }
  return clippers;
}

export function computeClip(element: Element, clippers: Element[], viewport: Box): Box | null {
  let clip = intersectBoxes(element.getBoundingClientRect(), viewport);
  for (const clipper of clippers) {
    if (!clip) return null;
    clip = intersectBoxes(clip, clipper.getBoundingClientRect());
  }
  return clip;
}

export function isCovered(element: Element, clip: Box, covers: Array<{ element: Element; box: Box }>): boolean {
  return covers.some((cover) => !cover.element.contains(element) && intersectBoxes(clip, cover.box) !== null);
}

/** Runs once per rendered frame, before any droplet view draws. */
export function sweepDroplets(): void {
  sweepCount += 1;
  const viewport = { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight };
  const covers = Array.from(occluders, (element) => ({ element, box: element.getBoundingClientRect() }));
  const now = performance.now();
  droplets.forEach((record) => {
    const element = record.element;
    if (!element) return;
    if (!record.clippers || sweepCount % 90 === 0) record.clippers = findClippers(element);
    const rect = element.getBoundingClientRect();
    const clip = computeClip(element, record.clippers, viewport);
    // A slot with no area must not be drawn at all: glass would allocate a 0px render target.
    const occluded = isEmptyBox(rect) || (clip !== null && isCovered(element, clip, covers));
    record.clip = occluded ? null : clip;
    record.gaze = gazeFor(rect, now);
    if (occluded !== record.occluded) {
      record.occluded = occluded;
      record.onOcclusionChange?.(occluded);
    }
  });
}

/**
 * Returns the full-viewport fixed backdrop that owns a modal panel. Registering that backdrop — rather
 * than only the panel — keeps the single shared WebGL canvas from repainting background droplets over
 * the dimmed mobile/desktop scrim, while droplets inside the panel remain eligible because the backdrop
 * contains them.
 */
export function dropletBarrierFor(element: HTMLElement): HTMLElement {
  const parent = element.parentElement;
  if (!parent || typeof window === 'undefined') return element;
  if (window.getComputedStyle(parent).position !== 'fixed') return element;
  const rect = parent.getBoundingClientRect();
  const coversViewport = rect.left <= 1 && rect.top <= 1 && rect.right >= window.innerWidth - 1 && rect.bottom >= window.innerHeight - 1;
  return coversViewport ? parent : element;
}

export function registerDroplet(record: DropletRecord): () => void {
  droplets.add(record);
  return () => {
    droplets.delete(record);
  };
}

export function registerOccluder(element: HTMLElement): () => void {
  occluders.add(element);
  sweepDroplets();
  boostFrameBudget(400);
  return () => {
    occluders.delete(element);
    sweepDroplets();
    boostFrameBudget(400);
  };
}

/** Mark a floating surface so droplets underneath it do not paint over its contents. */
export function useDropletOccluder(ref: RefObject<HTMLElement | null>, active = true): void {
  useEffect(() => {
    const element = ref.current;
    if (!active || !element) return;
    return registerOccluder(dropletBarrierFor(element));
  }, [ref, active]);
}
