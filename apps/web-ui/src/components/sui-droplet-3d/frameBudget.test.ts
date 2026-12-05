import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  adaptiveFrameIntervalMs,
  boostFrameBudget,
  registerDropletFrameNeeds,
  resetFrameBudgetForTests,
  setFrameBudgetReducedMotion,
  shouldRenderDroplets,
  subscribeFrameBudget,
  visibleDropletCount,
} from './frameBudget';
import { gazeAngles, gazeFor, MAX_PITCH, MAX_YAW, setPointerForTests } from './pointer';
import { computeClip, dropletBarrierFor, intersectBoxes, isCovered } from './viewRegistry';
import * as THREE from 'three';
import { EYE_STYLES } from './eyes';
import { createDropletGeometry, frontSurfaceZ, getDropletGeometry, getEyePlacement, getMiniDropGeometry } from './geometry';
import { DROPLET_SHAPES } from '../../types/protocol';

afterEach(() => {
  resetFrameBudgetForTests();
});

describe('adaptive droplet frame budget', () => {
  it('uses a battery-saving idle interval around 28fps', () => {
    expect(adaptiveFrameIntervalMs(2_000)).toBeCloseTo(1000 / 28, 5);
  });

  it('raises active droplets to 60fps', () => {
    const registration = registerDropletFrameNeeds({ active: true, hovered: false });
    expect(adaptiveFrameIntervalMs(2_000)).toBeCloseTo(1000 / 60, 5);
    registration.release();
    expect(adaptiveFrameIntervalMs(2_000)).toBeCloseTo(1000 / 28, 5);
  });

  it('prioritizes hover at 90fps over active work at 60fps', () => {
    const active = registerDropletFrameNeeds({ active: true, hovered: false });
    const hovered = registerDropletFrameNeeds({ active: false, hovered: true });
    expect(adaptiveFrameIntervalMs(2_000)).toBeCloseTo(1000 / 90, 5);
    hovered.release();
    expect(adaptiveFrameIntervalMs(2_000)).toBeCloseTo(1000 / 60, 5);
    active.release();
    expect(adaptiveFrameIntervalMs(2_000)).toBeCloseTo(1000 / 28, 5);
  });

  it('tracks transitions without double-counting an instance', () => {
    const registration = registerDropletFrameNeeds({ active: false, hovered: false });
    registration.update({ active: true, hovered: false });
    expect(adaptiveFrameIntervalMs(2_000)).toBeCloseTo(1000 / 60, 5);
    registration.update({ active: true, hovered: true });
    expect(adaptiveFrameIntervalMs(2_000)).toBeCloseTo(1000 / 90, 5);
    registration.update({ active: false, hovered: false });
    expect(adaptiveFrameIntervalMs(2_000)).toBeCloseTo(1000 / 28, 5);
    registration.release();
  });

  it('stops rendering with no visible droplets, or with the tab hidden', () => {
    expect(shouldRenderDroplets()).toBe(false);
    const first = registerDropletFrameNeeds({ active: true, hovered: false });
    const second = registerDropletFrameNeeds({ active: false, hovered: false, visible: false });
    expect(visibleDropletCount()).toBe(1);
    expect(shouldRenderDroplets()).toBe(true);
    expect(shouldRenderDroplets(true)).toBe(false);
    first.update({ visible: false });
    expect(shouldRenderDroplets()).toBe(false);
    // An off-screen busy droplet must not keep the frame rate up.
    expect(adaptiveFrameIntervalMs(2_000)).toBeCloseTo(1000 / 28, 5);
    second.update({ visible: true });
    expect(shouldRenderDroplets()).toBe(true);
    second.release();
    second.release();
    first.release();
    expect(visibleDropletCount()).toBe(0);
  });

  it('wakes the render loop when a droplet appears', () => {
    const wake = vi.fn();
    const unsubscribe = subscribeFrameBudget(wake);
    const registration = registerDropletFrameNeeds({ active: false, hovered: false, visible: false });
    wake.mockClear();
    registration.update({ visible: true });
    expect(wake).toHaveBeenCalled();
    unsubscribe();
    registration.release();
  });

  it('slows right down for reduced motion, but still follows scrolling', () => {
    setFrameBudgetReducedMotion(true);
    const registration = registerDropletFrameNeeds({ active: true, hovered: true });
    expect(adaptiveFrameIntervalMs(1_000)).toBeCloseTo(1000 / 10, 5);
    boostFrameBudget(200, 1_000);
    expect(adaptiveFrameIntervalMs(1_100)).toBeCloseTo(1000 / 90, 5);
    expect(adaptiveFrameIntervalMs(1_300)).toBeCloseTo(1000 / 10, 5);
    registration.release();
  });
});

describe('cursor tracking', () => {
  const rect = { left: 100, top: 100, width: 40, height: 40 };

  it('looks toward the cursor and clamps however far away it is', () => {
    setPointerForTests(100_000, -100_000, 0);
    expect(gazeFor(rect, 10)).toEqual({ x: 1, y: 1 });
    expect(gazeAngles({ x: 9, y: 9 })).toEqual({ yaw: MAX_YAW, pitch: -MAX_PITCH });
    expect(gazeAngles({ x: -9, y: -9 })).toEqual({ yaw: -MAX_YAW, pitch: MAX_PITCH });
  });

  it('relaxes once the cursor has rested', () => {
    setPointerForTests(500, 500, 0);
    expect(gazeFor(rect, 60_000)).toEqual({ x: 0, y: 0 });
  });
});

describe('clipping the shared canvas to the DOM', () => {
  const box = (left: number, top: number, right: number, bottom: number) => ({ left, top, right, bottom });
  const elementAt = (rect: ReturnType<typeof box>) => {
    const element = document.createElement('div');
    element.getBoundingClientRect = () => rect as DOMRect;
    return element;
  };
  const viewport = box(0, 0, 800, 600);

  it('trims a droplet to its scroll container and drops it once scrolled out', () => {
    const scroller = elementAt(box(0, 100, 280, 500));
    expect(computeClip(elementAt(box(10, 80, 54, 124)), [scroller], viewport)).toEqual(box(10, 100, 54, 124));
    expect(computeClip(elementAt(box(10, 40, 54, 84)), [scroller], viewport)).toBeNull();
    expect(intersectBoxes(box(0, 0, 10, 10), box(10, 0, 20, 10))).toBeNull();
  });

  it('uses a modal panel\'s viewport-covering fixed backdrop as the droplet barrier', () => {
    const backdrop = document.createElement('div');
    const panel = document.createElement('section');
    backdrop.style.position = 'fixed';
    backdrop.getBoundingClientRect = () => ({ left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight, width: window.innerWidth, height: window.innerHeight, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
    backdrop.appendChild(panel);
    document.body.appendChild(backdrop);
    expect(dropletBarrierFor(panel)).toBe(backdrop);
    backdrop.getBoundingClientRect = () => ({ left: 20, top: 20, right: 200, bottom: 200, width: 180, height: 180, x: 20, y: 20, toJSON: () => ({}) }) as DOMRect;
    expect(dropletBarrierFor(panel)).toBe(panel);
    backdrop.remove();
  });

  it('stands down under a popover, but not under its own container', () => {
    const droplet = elementAt(box(10, 10, 54, 54));
    const popover = elementAt(box(40, 40, 200, 200));
    expect(isCovered(droplet, box(10, 10, 54, 54), [{ element: popover, box: box(40, 40, 200, 200) }])).toBe(true);
    popover.appendChild(droplet);
    expect(isCovered(droplet, box(10, 10, 54, 54), [{ element: popover, box: box(40, 40, 200, 200) }])).toBe(false);
  });
});

describe('shared geometry', () => {
  it('builds each shape once per level of detail', () => {
    expect(getDropletGeometry('classic_tear', 'lite')).toBe(getDropletGeometry('classic_tear', 'lite'));
    expect(getDropletGeometry('classic_tear', 'full')).not.toBe(getDropletGeometry('classic_tear', 'lite'));
    expect(getMiniDropGeometry()).toBe(getMiniDropGeometry());
    expect(getDropletGeometry('chubby_mochi', 'full').attributes.position.count).toBeGreaterThan(
      getDropletGeometry('chubby_mochi', 'lite').attributes.position.count,
    );
    expect(createDropletGeometry('rain_spirit', 24).boundingSphere?.radius).toBeGreaterThan(0.5);
  });
});

describe('flush black eyes', () => {
  /** Vertex layout of `createOvalEyeGeometry`: a centre point, 12 rings of 48, then a hidden skirt. */
  const SEGMENTS = 48;
  const OUTER_RING_START = 1 + 11 * SEGMENTS;

  it.each(DROPLET_SHAPES)('rest on the surface of %s for every expression, never buried or floating', (shape) => {
    for (const [expression, style] of Object.entries(EYE_STYLES)) {
      for (const side of [-1, 1] as const) {
        const { patch, geometry } = getEyePlacement(shape, style, side);
        const positions = geometry.attributes.position as THREE.BufferAttribute;
        const gap = (index: number) => {
          const point = new THREE.Vector3().fromBufferAttribute(positions, index).applyQuaternion(patch.quaternion).add(patch.center);
          return point.z - frontSurfaceZ(shape, point.x, point.y);
        };
        const where = `${expression} eye ${side} on ${shape}`;
        if (style.kind === 'oval') {
          // The dome stands proud in the middle…
          expect(gap(0), where).toBeGreaterThan(0.025);
          // …and its whole rim stays just above the body.
          for (let index = OUTER_RING_START; index < OUTER_RING_START + SEGMENTS; index += 1) {
            expect(gap(index), where).toBeGreaterThan(0);
            expect(gap(index), where).toBeLessThan(0.05);
          }
        } else {
          const gaps = Array.from({ length: positions.count }, (_, index) => gap(index));
          expect(Math.max(...gaps), where).toBeGreaterThan(0.025);
          expect(Math.max(...gaps), where).toBeLessThan(0.09);
        }
      }
    }
  });
});
