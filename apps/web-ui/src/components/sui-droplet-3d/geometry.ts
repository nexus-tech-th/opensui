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

export function createMiniDropGeometry(): THREE.BufferGeometry {
  const geometry = createDropletGeometry('classic_tear', 20);
  geometry.scale(0.16, 0.16, 0.16);
  return geometry;
}
