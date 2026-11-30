import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import type { DropletShape } from '../../types/protocol';
import { arcPoint, type EyeSideSign, type EyeStyle } from './eyes';
import { SHAPE_SPECS, dropletProfile } from './profiles';

function smoothstep(edge0: number, edge1: number, x: number): number {
  const t = Math.min(1, Math.max(0, (x - edge0) / (edge1 - edge0)));
  return t * t * (3 - 2 * t);
}

/** The jellyfish's soft scalloped skirt: gentle lobes around the lower body. */
function scallop(geometry: THREE.BufferGeometry): void {
  const positions = geometry.attributes.position as THREE.BufferAttribute;
  for (let index = 0; index < positions.count; index += 1) {
    const x = positions.getX(index);
    const y = positions.getY(index);
    const z = positions.getZ(index);
    const skirt = smoothstep(-0.3, -0.76, y);
    // Eight lobes, phased so the front centre falls between two of them.
    const lobe = -Math.cos(Math.atan2(x, z) * 8);
    const swell = 1 + skirt * (0.07 + 0.03 * lobe);
    positions.setXYZ(index, x * swell, y - skirt * 0.01 * lobe, z * swell);
  }
  positions.needsUpdate = true;
}

/** `computeVertexNormals` treats the lathe's duplicated seam and pole vertices separately. */
function weldNormals(geometry: THREE.BufferGeometry, columns: number, rows: number): void {
  const normals = geometry.attributes.normal as THREE.BufferAttribute;
  const sum = new THREE.Vector3();
  const one = new THREE.Vector3();
  const average = (indices: number[]) => {
    sum.set(0, 0, 0);
    for (const index of indices) sum.add(one.fromBufferAttribute(normals, index));
    sum.normalize();
    for (const index of indices) normals.setXYZ(index, sum.x, sum.y, sum.z);
  };
  for (let row = 0; row < rows; row += 1) average([row, (columns - 1) * rows + row]);
  for (const row of [0, rows - 1]) average(Array.from({ length: columns }, (_, column) => column * rows + row));
  normals.needsUpdate = true;
}

export function createDropletGeometry(shape: DropletShape, segments = 64): THREE.BufferGeometry {
  const steps = Math.max(16, Math.round(segments * 0.9));
  const outline = dropletProfile(shape, steps).map((point) => new THREE.Vector2(point.r, point.y));
  // The seam starts at the back (phi = π) so it can never cross the face.
  const geometry = new THREE.LatheGeometry(outline, segments, Math.PI, Math.PI * 2);
  if (shape === 'aqua_jellyfish') {
    scallop(geometry);
    geometry.computeVertexNormals();
    weldNormals(geometry, segments + 1, outline.length);
  }
  geometry.scale(1, 1, SHAPE_SPECS[shape].depth);
  geometry.computeBoundingBox();
  geometry.computeBoundingSphere();
  return geometry;
}

export type DropletDetail = 'lite' | 'full';

const SEGMENTS: Record<DropletDetail, number> = { lite: 48, full: 96 };
const bodyCache = new Map<string, THREE.BufferGeometry>();

/** Droplets of the same shape share one geometry for the lifetime of the page. */
export function getDropletGeometry(shape: DropletShape, detail: DropletDetail): THREE.BufferGeometry {
  const key = `${shape}:${detail}`;
  let geometry = bodyCache.get(key);
  if (!geometry) {
    geometry = createDropletGeometry(shape, SEGMENTS[detail]);
    bodyCache.set(key, geometry);
  }
  return geometry;
}

const surfaceCache = new Map<string, number>();
const probeMaterial = new THREE.MeshBasicMaterial({ side: THREE.DoubleSide });

/**
 * How far forward the body reaches at (x, y). Faces and eyewear sit on this: a fixed depth
 * buried them inside most shapes, so opaque droplets showed no face at all.
 */
export function frontSurfaceZ(shape: DropletShape, x: number, y: number): number {
  const key = `${shape}:${x}:${y}`;
  let depth = surfaceCache.get(key);
  if (depth === undefined) {
    const probe = new THREE.Mesh(getDropletGeometry(shape, 'lite'), probeMaterial);
    const ray = new THREE.Raycaster(new THREE.Vector3(x, y, 5), new THREE.Vector3(0, 0, -1));
    depth = ray.intersectObject(probe)[0]?.point.z ?? 0.9;
    surfaceCache.set(key, depth);
  }
  return depth;
}

/** The body around one point, as a plane (centre + gradient) plus its curvature. */
export interface SurfacePatch {
  center: THREE.Vector3;
  /** Tangent frame: right, up, and outward from the body. */
  tangent: THREE.Vector3;
  bitangent: THREE.Vector3;
  normal: THREE.Vector3;
  quaternion: THREE.Quaternion;
  /** How far the body bends away from the tangent plane at local (u, v). */
  sag: (u: number, v: number) => number;
}

function solve(matrix: number[][], vector: number[]): number[] {
  const size = vector.length;
  const rows = matrix.map((row, index) => [...row, vector[index]]);
  for (let column = 0; column < size; column += 1) {
    let pivot = column;
    for (let row = column + 1; row < size; row += 1) {
      if (Math.abs(rows[row][column]) > Math.abs(rows[pivot][column])) pivot = row;
    }
    [rows[column], rows[pivot]] = [rows[pivot], rows[column]];
    for (let row = 0; row < size; row += 1) {
      if (row === column || rows[column][column] === 0) continue;
      const factor = rows[row][column] / rows[column][column];
      for (let k = column; k <= size; k += 1) rows[row][k] -= factor * rows[column][k];
    }
  }
  return rows.map((row, index) => (row[index] === 0 ? 0 : row[size] / row[index]));
}

/** Least-squares quadratic fit of the front surface over a small window around (x, y). */
export function surfacePatch(shape: DropletShape, x: number, y: number, reach = 0.17): SurfacePatch {
  const normalMatrix = Array.from({ length: 6 }, () => new Array<number>(6).fill(0));
  const rhs = new Array<number>(6).fill(0);
  for (let i = -2; i <= 2; i += 1) {
    for (let j = -2; j <= 2; j += 1) {
      const dx = (i / 2) * reach;
      const dy = (j / 2) * reach;
      const z = frontSurfaceZ(shape, x + dx, y + dy);
      const basis = [1, dx, dy, dx * dx, dx * dy, dy * dy];
      for (let row = 0; row < 6; row += 1) {
        rhs[row] += basis[row] * z;
        for (let column = 0; column < 6; column += 1) normalMatrix[row][column] += basis[row] * basis[column];
      }
    }
  }
  const [, gx, gy, xx, xy, yy] = solve(normalMatrix, rhs);
  // Anchor on the true surface so a curved fit can never sink the feature at its own centre.
  const center = new THREE.Vector3(x, y, frontSurfaceZ(shape, x, y));
  const normal = new THREE.Vector3(-gx, -gy, 1).normalize();
  const tangent = new THREE.Vector3(0, 1, 0).cross(normal).normalize();
  const bitangent = normal.clone().cross(tangent).normalize();
  const quaternion = new THREE.Quaternion().setFromRotationMatrix(new THREE.Matrix4().makeBasis(tangent, bitangent, normal));
  const sag = (u: number, v: number) => {
    const dx = u * tangent.x + v * bitangent.x;
    const dy = u * tangent.y + v * bitangent.y;
    return (xx * dx * dx + xy * dx * dy + yy * dy * dy) * normal.z;
  };
  return { center, tangent, bitangent, normal, quaternion, sag };
}

/** How far an eye's rim floats above the fitted surface: enough to clear facet error. */
const RIM_LIFT = 0.012;

/**
 * A glossy bead in the patch's tangent frame: a superellipse outline, domed in the middle and
 * bent to follow the body, with a hidden skirt below the rim so no gap can ever show.
 */
export function createOvalEyeGeometry(patch: SurfacePatch, width: number, height: number, squircle: number, lean: number): THREE.BufferGeometry {
  const rings = 12;
  const segments = 48;
  const a = width / 2;
  const b = height / 2;
  const bulge = Math.min(a, b) * 0.46;
  const cos = Math.cos(lean);
  const sin = Math.sin(lean);
  const positions: number[] = [];
  const indices: number[] = [];

  const push = (fraction: number, angle: number, lift: number) => {
    const c = Math.cos(angle);
    const s = Math.sin(angle);
    const ex = Math.sign(c) * Math.abs(c) ** (2 / squircle) * a * fraction;
    const ey = Math.sign(s) * Math.abs(s) ** (2 / squircle) * b * fraction;
    const u = ex * cos - ey * sin;
    const v = ex * sin + ey * cos;
    positions.push(u, v, patch.sag(u, v) + lift);
  };

  push(0, 0, RIM_LIFT + bulge);
  for (let ring = 1; ring <= rings; ring += 1) {
    // Rings crowd toward the rim, where the dome turns fastest.
    const fraction = Math.sin((ring / rings) * (Math.PI / 2));
    for (let step = 0; step < segments; step += 1) {
      push(fraction, (step / segments) * Math.PI * 2, RIM_LIFT + bulge * Math.sqrt(Math.max(0, 1 - fraction * fraction)));
    }
  }
  for (let step = 0; step < segments; step += 1) push(0.97, (step / segments) * Math.PI * 2, -0.03);

  const at = (ring: number, step: number) => 1 + (ring - 1) * segments + (step % segments);
  for (let step = 0; step < segments; step += 1) indices.push(0, at(1, step), at(1, step + 1));
  for (let ring = 1; ring <= rings; ring += 1) {
    for (let step = 0; step < segments; step += 1) {
      indices.push(at(ring, step), at(ring + 1, step), at(ring + 1, step + 1));
      indices.push(at(ring, step), at(ring + 1, step + 1), at(ring, step + 1));
    }
  }

  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute('position', new THREE.Float32BufferAttribute(positions, 3));
  geometry.setIndex(indices);
  geometry.computeVertexNormals();
  return geometry;
}

/** A clean round-capped line (a happy ^, a sleeping ◡ or a squeezed > <) laid along the body. */
export function createArcEyeGeometry(
  patch: SurfacePatch,
  style: EyeStyle,
  width: number,
  height: number,
  side: EyeSideSign = -1,
): THREE.BufferGeometry {
  const stroke = style.stroke;
  const points = Array.from({ length: 17 }, (_, index) => {
    const { x, y } = arcPoint({ kind: style.kind, width, height }, (index / 16) * 2 - 1, side);
    return new THREE.Vector3(x, y, patch.sag(x, y) + stroke * 0.55);
  });
  const tube = new THREE.TubeGeometry(new THREE.CatmullRomCurve3(points), 40, stroke, 14, false);
  const caps = [points[0], points[points.length - 1]].map((point) =>
    new THREE.SphereGeometry(stroke, 14, 10).translate(point.x, point.y, point.z),
  );
  const merged = mergeGeometries([tube, ...caps]);
  [tube, ...caps].forEach((part) => part.dispose());
  return merged;
}

export interface EyePlacement {
  patch: SurfacePatch;
  geometry: THREE.BufferGeometry;
}

const eyeCache = new Map<string, EyePlacement>();

/** One eye of a given style on a given shape. `side` is -1 for left and 1 for right. */
export function getEyePlacement(shape: DropletShape, style: EyeStyle, side: -1 | 1): EyePlacement {
  const key = `${shape}:${style.kind}:${style.width}:${style.height}:${style.spacing}:${style.raise}:${style.lean}:${style.squircle}:${
    style.stroke
  }:${style.left.scale}:${style.right.scale}:${side}`;
  let placement = eyeCache.get(key);
  if (!placement) {
    const spec = SHAPE_SPECS[shape];
    const eye = side < 0 ? style.left : style.right;
    const scale = spec.faceScale;
    const x = side * style.spacing * scale;
    const y = spec.faceY + style.raise + eye.raise;
    const width = style.width * scale * eye.scale;
    const height = style.height * scale * eye.scale;
    const patch = surfacePatch(shape, x, y);
    const geometry =
      style.kind === 'oval'
        ? // The top of each eye leans away from the middle for a positive lean.
          createOvalEyeGeometry(patch, width, height, style.squircle, -side * style.lean)
        : createArcEyeGeometry(patch, style, width, height, side);
    placement = { patch, geometry };
    eyeCache.set(key, placement);
  }
  return placement;
}

let miniDrop: THREE.BufferGeometry | null = null;

export function getMiniDropGeometry(): THREE.BufferGeometry {
  if (!miniDrop) {
    miniDrop = createDropletGeometry('classic_tear', 24);
    miniDrop.scale(0.105, 0.105, 0.105);
  }
  return miniDrop;
}

let softGlow: THREE.DataTexture | null = null;

/** A round falloff used for the inner core light, cheek blush, and badge halos. */
export function getSoftGlowTexture(): THREE.DataTexture {
  if (!softGlow) {
    const size = 64;
    const data = new Uint8Array(size * size * 4);
    for (let row = 0; row < size; row += 1) {
      for (let column = 0; column < size; column += 1) {
        const distance = Math.hypot((column + 0.5) / size - 0.5, (row + 0.5) / size - 0.5) * 2;
        const alpha = Math.max(0, 1 - distance) ** 2;
        data.set([255, 255, 255, Math.round(alpha * 255)], (row * size + column) * 4);
      }
    }
    softGlow = new THREE.DataTexture(data, size, size, THREE.RGBAFormat);
    softGlow.magFilter = THREE.LinearFilter;
    softGlow.minFilter = THREE.LinearFilter;
    softGlow.needsUpdate = true;
  }
  return softGlow;
}

let bubbleRing: THREE.DataTexture | null = null;

/** A soap-bubble outline with a faint fill, tinted by whichever material samples it. */
export function getBubbleTexture(): THREE.DataTexture {
  if (!bubbleRing) {
    const size = 64;
    const data = new Uint8Array(size * size * 4);
    for (let row = 0; row < size; row += 1) {
      for (let column = 0; column < size; column += 1) {
        const distance = Math.hypot((column + 0.5) / size - 0.5, (row + 0.5) / size - 0.5) * 2;
        const ring = Math.max(0, 1 - Math.abs(distance - 0.8) / 0.15);
        const fill = distance < 0.8 ? 0.16 + 0.2 * distance ** 3 : 0;
        data.set([255, 255, 255, Math.round(Math.min(1, Math.max(ring, fill)) * 255)], (row * size + column) * 4);
      }
    }
    bubbleRing = new THREE.DataTexture(data, size, size, THREE.RGBAFormat);
    bubbleRing.magFilter = THREE.LinearFilter;
    bubbleRing.minFilter = THREE.LinearFilter;
    bubbleRing.needsUpdate = true;
  }
  return bubbleRing;
}

let feltGrain: THREE.DataTexture | null = null;

/** Seeded speckle that gives plush felt its tactile, woven grain. */
export function getFeltTexture(): THREE.DataTexture {
  if (!feltGrain) {
    const size = 96;
    const data = new Uint8Array(size * size * 4);
    let seed = 7;
    for (let index = 0; index < size * size; index += 1) {
      seed = (seed * 16807) % 2147483647;
      const value = 70 + (seed % 186);
      data.set([value, value, value, 255], index * 4);
    }
    feltGrain = new THREE.DataTexture(data, size, size, THREE.RGBAFormat);
    feltGrain.wrapS = THREE.RepeatWrapping;
    feltGrain.wrapT = THREE.RepeatWrapping;
    feltGrain.repeat.set(5, 3);
    feltGrain.magFilter = THREE.LinearFilter;
    feltGrain.minFilter = THREE.LinearMipmapLinearFilter;
    feltGrain.generateMipmaps = true;
    feltGrain.needsUpdate = true;
  }
  return feltGrain;
}
