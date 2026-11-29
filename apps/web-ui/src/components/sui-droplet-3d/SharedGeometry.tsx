import type { BufferGeometry } from 'three';

export function SharedGeometry({ geometry }: { geometry: BufferGeometry }) {
  return <primitive object={geometry} attach="geometry" dispose={null} />;
}
