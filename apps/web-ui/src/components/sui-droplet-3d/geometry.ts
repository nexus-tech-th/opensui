import * as THREE from 'three';
import type { DropletShape } from '../../types/protocol';

function smoothstep(edge0: number, edge1: number, x: number): number {
  const t = Math.min(1, Math.max(0, (x - edge0) / (edge1 - edge0)));
  return t * t * (3 - 2 * t);
}

export function createDropletGeometry(shape: DropletShape, segments = 48): THREE.BufferGeometry {
  const geometry = new THREE.SphereGeometry(1, segments, Math.max(24, Math.floor(segments * 0.66)));
  const positions = geometry.attributes.position as THREE.BufferAttribute;

  for (let index = 0; index < positions.count; index += 1) {
    let x = positions.getX(index);
    let y = positions.getY(index);
    let z = positions.getZ(index);
    const angle = Math.atan2(z, x);

    switch (shape) {
      case 'classic_tear': {
        const topTaper = smoothstep(0.02, 1, y);
        const lowerRoundness = 0.92 + 0.16 * smoothstep(-1, 0.12, y);
        const width = lowerRoundness * (1 - topTaper * 0.58);
        x *= width;
        z *= width;
        y = y * 1.13 + smoothstep(0.68, 1, y) * 0.28 - 0.03;
        break;
      }
      case 'chubby_mochi': {
        x *= 1.15 + 0.06 * Math.sin(angle * 2);
        z *= 1.08;
        y *= 0.78;
        if (y < -0.68) y = -0.68 + (y + 0.68) * 0.28;
        y += 0.03 * Math.cos(angle);
        break;
      }
      case 'aqua_jellyfish': {
        const skirt = smoothstep(-0.05, -1, y);
        const scallop = 1 + skirt * (0.16 + 0.055 * Math.sin(angle * 8));
        x *= (1 - smoothstep(0.25, 1, y) * 0.18) * scallop;
        z *= (1 - smoothstep(0.25, 1, y) * 0.18) * scallop;
        y = y * 0.84 - skirt * 0.06;
        break;
      }
      case 'rain_spirit': {
        const width = 0.76 * (1 - smoothstep(0.12, 1, y) * 0.48) + 0.05 * Math.sin(y * 4.2);
        x *= width;
        z *= width * 0.92;
        y = y * 1.24 + smoothstep(0.68, 1, y) * 0.18;
        break;
      }
      case 'sui_dragon_chibi': {
        const cheek = Math.exp(-Math.pow((y + 0.05) * 2.4, 2)) * 0.13;
        const topTaper = smoothstep(0.24, 1, y) * 0.34;
        x *= 1.02 + cheek - topTaper;
        z *= 0.98 + cheek * 0.6 - topTaper * 0.7;
        y = y * 0.96 + smoothstep(0.72, 1, y) * 0.12;
        break;
      }
    }

    positions.setXYZ(index, x, y, z);
  }

  positions.needsUpdate = true;
  geometry.computeVertexNormals();
  geometry.computeBoundingSphere();
  return geometry;
}

export type DropletDetail = 'lite' | 'full';

const SEGMENTS: Record<DropletDetail, number> = { lite: 32, full: 64 };
const bodyCache = new Map<string, THREE.BufferGeometry>();
let miniDrop: THREE.BufferGeometry | null = null;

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

/** The dragon's muzzle sticks out in front of the body, so its mouth rides on the muzzle. */
export const DRAGON_MUZZLE = { y: -0.03, halfDepth: 0.15 } as const;

export function dragonMuzzleZ(): number {
  return frontSurfaceZ('sui_dragon_chibi', 0, DRAGON_MUZZLE.y) - 0.07;
}

/** Face-group origin height; every facial feature is positioned relative to it. */
export const FACE_Y = 0.1;

/** Depth of each facial feature so it rests just proud of this shape's surface. */
export function faceDepths(shape: DropletShape) {
  const on = (x: number, y: number, lift: number) => frontSurfaceZ(shape, x, FACE_Y + y) + lift;
  const mouthOnBody = on(0, -0.16, 0.025);
  return {
    eye: on(0.28, 0.13, 0.012),
    brow: on(0.27, 0.32, 0.024),
    blush: on(0.43, -0.04, 0.012),
    mouth:
      shape === 'sui_dragon_chibi'
        ? Math.max(mouthOnBody, dragonMuzzleZ() + DRAGON_MUZZLE.halfDepth + 0.012)
        : mouthOnBody,
  };
}

export function getMiniDropGeometry(): THREE.BufferGeometry {
  if (!miniDrop) {
    miniDrop = createDropletGeometry('classic_tear', 20);
    miniDrop.scale(0.16, 0.16, 0.16);
  }
  return miniDrop;
}
