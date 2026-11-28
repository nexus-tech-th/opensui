/**
 * A tiny procedural "photo studio" baked into an environment map: a pastel gradient dome plus a
 * few soft boxes. It gives glass and chrome droplets jewel-like highlights with no image assets.
 */
import * as THREE from 'three';

const cache = new WeakMap<THREE.WebGLRenderer, THREE.Texture | null>();

function createStudioScene(): { scene: THREE.Scene; dispose: () => void } {
  const scene = new THREE.Scene();
  const disposables: Array<{ dispose: () => void }> = [];

  const dome = new THREE.SphereGeometry(10, 32, 20);
  const positions = dome.attributes.position as THREE.BufferAttribute;
  const floor = new THREE.Color('#f3b9a8');
  const horizon = new THREE.Color('#a9dcf5');
  const sky = new THREE.Color('#f7fcff');
  const colors = new Float32Array(positions.count * 3);
  const mixed = new THREE.Color();
  for (let index = 0; index < positions.count; index += 1) {
    const height = positions.getY(index) / 10;
    if (height < 0) mixed.copy(horizon).lerp(floor, Math.min(1, -height * 1.4));
    else mixed.copy(horizon).lerp(sky, Math.min(1, height * 1.3));
    mixed.toArray(colors, index * 3);
  }
  dome.setAttribute('color', new THREE.BufferAttribute(colors, 3));
  const domeMaterial = new THREE.MeshBasicMaterial({ vertexColors: true, side: THREE.BackSide });
  scene.add(new THREE.Mesh(dome, domeMaterial));
  disposables.push(dome, domeMaterial);

  const softBox = (color: string, intensity: number, size: [number, number], position: [number, number, number]) => {
    const geometry = new THREE.PlaneGeometry(size[0], size[1]);
    const material = new THREE.MeshBasicMaterial({
      color: new THREE.Color(color).multiplyScalar(intensity),
      side: THREE.DoubleSide,
    });
    const panel = new THREE.Mesh(geometry, material);
    panel.position.set(...position);
    panel.lookAt(0, 0, 0);
    scene.add(panel);
    disposables.push(geometry, material);
  };

  softBox('#ffffff', 5.2, [3.4, 2.2], [3.2, 4.6, 5]); // key light: the big glossy highlight
  softBox('#8fe6ff', 2.8, [1.1, 5.5], [-6.2, 0.8, 2.6]); // aqua side strip
  softBox('#ff9fd0', 2.1, [2.6, 2.6], [5.4, -0.6, -4.8]); // pink rim
  softBox('#ffe2b0', 1.4, [4.5, 1.4], [0, -5.6, 3.2]); // warm floor bounce

  return { scene, dispose: () => disposables.forEach((item) => item.dispose()) };
}

/** Baked once per renderer and shared by every droplet view. Returns `null` if baking fails. */
export function getStudioEnvironment(renderer: THREE.WebGLRenderer): THREE.Texture | null {
  const cached = cache.get(renderer);
  if (cached !== undefined) return cached;
  let texture: THREE.Texture | null = null;
  try {
    const studio = createStudioScene();
    const generator = new THREE.PMREMGenerator(renderer);
    texture = generator.fromScene(studio.scene, 0.035).texture;
    generator.dispose();
    studio.dispose();
  } catch (error) {
    console.warn('OpenSUI could not bake the droplet studio lighting', error);
  }
  cache.set(renderer, texture);
  return texture;
}
