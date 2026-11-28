/**
 * The droplet silhouettes, as pure math. The 3D body (a lathe of this curve), the flat SVG
 * fallback, and the studio's shape thumbnails all read from here, so they can never drift apart.
 * Deliberately free of three.js: the fallback lives in the main bundle.
 */
import type { DropletShape } from '../../types/protocol';

export interface ProfilePoint {
  /** Distance from the vertical axis. */
  r: number;
  /** Height, centred so the silhouette's bounding box straddles zero. */
  y: number;
}

interface ShapeSpec {
  /** Raw (radius, height) for t = 0 (bottom pole) to 1 (top pole). */
  curve: (t: number) => [number, number];
  /** Below `from`, heights are eased toward it, which gives the droplet a soft seat. */
  seat: { from: number; keep: number };
  /** Front-to-back squash, so the face is a touch flatter than a pure solid of revolution. */
  depth: number;
  /** Where the middle of the eyes sits, in centred units. */
  faceY: number;
  /** Eye size relative to the classic tear. */
  faceScale: number;
}

/** `s` runs 0 at the bottom to 1 at the top. Both ends meet the axis with a flat tangent. */
function sweep(t: number): { angle: number; s: number } {
  const angle = Math.PI * t;
  return { angle, s: (1 - Math.cos(angle)) / 2 };
}

/** A sphere whose upper half is drawn in (`pinch`) and drawn up (`lift`) into a soft tip. */
function tear(pinch: number, pinchPower: number, lift: number, liftPower: number, width: number) {
  return (t: number): [number, number] => {
    const { angle, s } = sweep(t);
    return [Math.sin(angle) * (1 - pinch * s ** pinchPower) * width, -Math.cos(angle) + lift * s ** liftPower];
  };
}

export const SHAPE_SPECS: Record<DropletShape, ShapeSpec> = {
  classic_tear: {
    curve: tear(0.58, 1.7, 0.4, 7, 1.04),
    seat: { from: -0.62, keep: 0.6 },
    depth: 0.96,
    faceY: -0.31,
    faceScale: 1,
  },
  chubby_mochi: {
    curve: (t) => {
      const { angle, s } = sweep(t);
      return [Math.max(0, Math.sin(angle)) ** 0.86 * 1.12 * (1 - 0.13 * s ** 2.5), -Math.cos(angle) * 0.8 + 0.2 * s ** 11];
    },
    seat: { from: -0.42, keep: 0.45 },
    depth: 0.93,
    faceY: -0.07,
    faceScale: 1,
  },
  aqua_jellyfish: {
    curve: (t) => {
      const { angle, s } = sweep(t);
      return [Math.max(0, Math.sin(angle)) ** 0.92 * (1 - 0.12 * s ** 2), -Math.cos(angle) * 0.86 + 0.12 * s ** 9];
    },
    seat: { from: -0.36, keep: 0.4 },
    depth: 0.96,
    faceY: 0.02,
    faceScale: 0.96,
  },
  rain_spirit: {
    curve: tear(0.6, 1.8, 0.58, 6, 0.86),
    seat: { from: -0.64, keep: 0.62 },
    depth: 0.95,
    faceY: -0.4,
    faceScale: 0.9,
  },
  sui_dragon_chibi: {
    curve: (t) => {
      const { angle, s } = sweep(t);
      const y = -Math.cos(angle) * 0.94 + 0.22 * s ** 8;
      const cheek = 0.025 * Math.exp(-(((y + 0.2) * 2.4) ** 2));
      return [Math.sin(angle) * (1 - 0.3 * s ** 2.4 + cheek), y];
    },
    seat: { from: -0.6, keep: 0.6 },
    depth: 0.95,
    faceY: -0.12,
    faceScale: 1,
  },
};

/** Eases heights below the seat line. The quadratic blend keeps the slope continuous (no crease). */
function seated(y: number, seat: ShapeSpec['seat']): number {
  const below = seat.from - y;
  return below > 0 ? y + ((1 - seat.keep) * below * below) / (below + 0.16) : y;
}

const profileCache = new Map<string, ProfilePoint[]>();

/** `steps + 1` points from the bottom pole to the top pole, vertically centred. */
export function dropletProfile(shape: DropletShape, steps: number): ProfilePoint[] {
  const key = `${shape}:${steps}`;
  const cached = profileCache.get(key);
  if (cached) return cached;
  const spec = SHAPE_SPECS[shape];
  const raw = Array.from({ length: steps + 1 }, (_, index) => {
    const [r, y] = spec.curve(index / steps);
    return { r: Math.max(0, r), y: seated(y, spec.seat) };
  });
  const bottom = raw[0].y;
  const top = raw[steps].y;
  const middle = (top + bottom) / 2;
  const points = raw.map((point) => ({ r: point.r, y: point.y - middle }));
  // The poles must sit exactly on the axis or the lathe leaves a pinhole.
  points[0].r = 0;
  points[steps].r = 0;
  profileCache.set(key, points);
  return points;
}

export interface ProfileBounds {
  top: number;
  bottom: number;
  halfWidth: number;
}

export function profileBounds(shape: DropletShape): ProfileBounds {
  const points = dropletProfile(shape, 96);
  return {
    top: points[points.length - 1].y,
    bottom: points[0].y,
    halfWidth: points.reduce((widest, point) => Math.max(widest, point.r), 0),
  };
}

/** The body's outer radius at height `y` (0 above or below the droplet). */
export function radiusAt(shape: DropletShape, y: number): number {
  const points = dropletProfile(shape, 96);
  for (let index = 1; index < points.length; index += 1) {
    const low = points[index - 1];
    const high = points[index];
    if (y >= low.y && y <= high.y) {
      const span = high.y - low.y;
      return span === 0 ? Math.max(low.r, high.r) : low.r + ((y - low.y) / span) * (high.r - low.r);
    }
  }
  return 0;
}

/**
 * The silhouette as an SVG path. `unit` is pixels per droplet unit; (`cx`, `cy`) is where the
 * droplet's centre lands.
 */
export function silhouettePath(shape: DropletShape, cx: number, cy: number, unit: number): string {
  const points = dropletProfile(shape, 48);
  const place = (r: number, y: number) => `${(cx + r * unit).toFixed(2)} ${(cy - y * unit).toFixed(2)}`;
  const right = points.map((point) => place(point.r, point.y));
  const left = points
    .slice(1, -1)
    .reverse()
    .map((point) => place(-point.r, point.y));
  return `M${[...right, ...left].join('L')}Z`;
}
