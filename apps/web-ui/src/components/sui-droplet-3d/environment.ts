/**
 * A tiny procedural "photo studio" baked into an environment map: a deep-to-bright gradient dome
 * plus soft boxes. The darker floor gives glass and chrome the contrast that reads as jewel-like,
 * with no image assets.
 */
import * as THREE from 'three';

const cache = new WeakMap<THREE.WebGLRenderer, THREE.WebGLRenderTarget | null>();
type StudioEnvironmentEvent = 'lost' | 'restored';
const listeners = new WeakMap<THREE.WebGLRenderer, Set<(event: StudioEnvironmentEvent) => void>>();

function notifyListeners(renderer: THREE.WebGLRenderer, event: StudioEnvironmentEvent): void {
  listeners.get(renderer)?.forEach((listener) => listener(event));
}

export function subscribeStudioEnvironment(
  renderer: THREE.WebGLRenderer,
  listener: (event: StudioEnvironmentEvent) => void,
): () => void {
  let set = listeners.get(renderer);
  if (!set) {
    set = new Set();
    listeners.set(renderer, set);
  }
  set.add(listener);
  return () => {
    set?.delete(listener);
  };
}

function createStudioScene(): { scene: THREE.Scene; dispose: () => void } {
  const scene = new THREE.Scene();
  const disposables: Array<{ dispose: () => void }> = [];

  const dome = new THREE.SphereGeometry(10, 32, 20);
  const positions = dome.attributes.position as THREE.BufferAttribute;
  const floor = new THREE.Color('#3b4f77');
  const horizon = new THREE.Color('#93b2d1');
  const sky = new THREE.Color('#f4f9ff');
  const colors = new Float32Array(positions.count * 3);
  const mixed = new THREE.Color();
  for (let index = 0; index < positions.count; index += 1) {
    const height = positions.getY(index) / 10;
    if (height < 0) mixed.copy(horizon).lerp(floor, Math.min(1, -height * 2.2));
    else mixed.copy(horizon).lerp(sky, Math.min(1, height * 1.5));
    mixed.toArray(colors, index * 3);
  }
  dome.setAttribute('color', new THREE.BufferAttribute(colors, 3));
  const domeMaterial = new THREE.MeshBasicMaterial({ vertexColors: true, side: THREE.BackSide });
  scene.add(new THREE.Mesh(dome, domeMaterial));
  disposables.push(dome, domeMaterial);

  /** Round, soft-edged lamps: square panels would reflect as hard trapezoids. */
  const softBox = (color: string, intensity: number, size: [number, number], position: [number, number, number]) => {
    const geometry = new THREE.CircleGeometry(0.5, 48);
    const material = new THREE.MeshBasicMaterial({
      color: new THREE.Color(color).multiplyScalar(intensity),
      side: THREE.DoubleSide,
    });
    const panel = new THREE.Mesh(geometry, material);
    panel.position.set(...position);
    panel.scale.set(size[0], size[1], 1);
    panel.lookAt(0, 0, 0);
    scene.add(panel);
    disposables.push(geometry, material);
  };

  // Nothing bright sits below the horizon: a floor lamp reflects as a curve that reads as a mouth.
  softBox('#ffffff', 5.4, [3.4, 2.1], [2.8, 6.8, 2.9]); // key: the crisp upper highlight
  softBox('#ffffff', 3.6, [1.5, 0.9], [-3.4, 5.4, 3.4]); // small catch light, upper left
  softBox('#bfeeff', 2.4, [0.9, 6.4], [-6.4, 1.6, 2.2]); // tall cool fill strip
  softBox('#c9b8ff', 2.2, [2.8, 3.4], [5.2, 1.2, -5]); // violet rim from behind

  return { scene, dispose: () => disposables.forEach((item) => item.dispose()) };
}

/** Baked once per renderer and shared by every droplet view. Returns `null` if baking fails. */
export function getStudioEnvironment(renderer: THREE.WebGLRenderer): THREE.Texture | null {
  const cached = cache.get(renderer);
  if (cached !== undefined) return cached?.texture ?? null;
  let target: THREE.WebGLRenderTarget | null = null;
  let studio: ReturnType<typeof createStudioScene> | null = null;
  let generator: THREE.PMREMGenerator | null = null;
  try {
    studio = createStudioScene();
    generator = new THREE.PMREMGenerator(renderer);
    target = generator.fromScene(studio.scene, 0.03);
  } catch (error) {
    console.warn('OpenSUI could not bake the droplet studio lighting', error);
  } finally {
    generator?.dispose();
    studio?.dispose();
  }
  cache.set(renderer, target);
  return target?.texture ?? null;
}

export function disposeStudioEnvironment(renderer: THREE.WebGLRenderer): void {
  notifyListeners(renderer, 'lost');
  cache.get(renderer)?.dispose();
  cache.delete(renderer);
}

export function restoreStudioEnvironment(renderer: THREE.WebGLRenderer): THREE.Texture | null {
  cache.get(renderer)?.dispose();
  cache.delete(renderer);
  const texture = getStudioEnvironment(renderer);
  notifyListeners(renderer, 'restored');
  return texture;
}
