/**
 * A tiny procedural "photo studio" baked into an environment map: a deep-to-bright gradient dome
 * plus soft boxes. The darker floor gives glass and chrome the contrast that reads as jewel-like,
 * with no image assets.
 */
import * as THREE from 'three';

/** `chrome` is the harder, higher-contrast room that makes liquid metal read as polished. */
export type StudioVariant = 'studio' | 'chrome';

type EnvironmentCache = WeakMap<THREE.WebGLRenderer, THREE.WebGLRenderTarget | null>;
const caches: Record<StudioVariant, EnvironmentCache> = { studio: new WeakMap(), chrome: new WeakMap() };

function releaseEnvironments(renderer: THREE.WebGLRenderer): void {
  for (const cache of Object.values(caches)) {
    cache.get(renderer)?.dispose();
    cache.delete(renderer);
  }
}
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

  // Nothing bright sits below the horizon: a floor lamp reflects as a curve that reads as a mouth.
  addSoftBox(scene, disposables, '#ffffff', 5.4, [3.4, 2.1], [2.8, 6.8, 2.9]); // key: the crisp upper highlight
  addSoftBox(scene, disposables, '#ffffff', 3.6, [1.5, 0.9], [-3.4, 5.4, 3.4]); // small catch light, upper left
  addSoftBox(scene, disposables, '#bfeeff', 2.4, [0.9, 6.4], [-6.4, 1.6, 2.2]); // tall cool fill strip
  addSoftBox(scene, disposables, '#c9b8ff', 2.2, [2.8, 3.4], [5.2, 1.2, -5]); // violet rim from behind

  return { scene, dispose: () => disposables.forEach((item) => item.dispose()) };
}

/**
 * A dark floor, a calm mid wall in front, and tall bright strips off to the sides. Every hard edge
 * lands on the flanks of the droplet: a bright band across the front would read as glasses or a mouth.
 */
function createChromeScene(): { scene: THREE.Scene; dispose: () => void } {
  const scene = new THREE.Scene();
  const disposables: Array<{ dispose: () => void }> = [];

  const dome = new THREE.SphereGeometry(10, 48, 32);
  const positions = dome.attributes.position as THREE.BufferAttribute;
  const floor = new THREE.Color('#3a4879');
  const wall = new THREE.Color('#c3cee8');
  const dusk = new THREE.Color('#3d4a70');
  const sky = new THREE.Color('#ffffff');
  const colors = new Float32Array(positions.count * 3);
  const mixed = new THREE.Color();
  for (let index = 0; index < positions.count; index += 1) {
    const height = positions.getY(index) / 10;
    // 1 straight toward the viewer, 0 at the sides and behind.
    const front = Math.max(0, positions.getZ(index) / 10) ** 2;
    mixed.copy(dusk).lerp(wall, front);
    // The floor falls away fast at the flanks but only gently in front, so the eyes keep contrast.
    if (height < 0) mixed.lerp(floor, Math.min(1, -height * (3.4 - 2.75 * front)));
    else mixed.lerp(sky, Math.min(1, Math.max(0, height - 0.2) * 1.7));
    mixed.toArray(colors, index * 3);
  }
  dome.setAttribute('color', new THREE.BufferAttribute(colors, 3));
  const domeMaterial = new THREE.MeshBasicMaterial({ vertexColors: true, side: THREE.BackSide });
  scene.add(new THREE.Mesh(dome, domeMaterial));
  disposables.push(dome, domeMaterial);

  addSoftBox(scene, disposables, '#ffffff', 6.2, [2.6, 1.6], [2.6, 6.8, 2.8]);
  addSoftBox(scene, disposables, '#ffffff', 5, [0.75, 7.2], [-7, 1.2, 1.6]);
  addSoftBox(scene, disposables, '#e9e2ff', 3.6, [0.55, 6.4], [7.2, 1, 0.2]);
  addSoftBox(scene, disposables, '#8fe9ff', 3.2, [1.3, 4.6], [-4.8, 0.6, -5.4]);
  addSoftBox(scene, disposables, '#ff9fd6', 2.8, [1.6, 4], [5.4, 0.4, -5]);

  return { scene, dispose: () => disposables.forEach((item) => item.dispose()) };
}

/** Round, soft-edged lamps: square panels would reflect as hard trapezoids. */
function addSoftBox(
  scene: THREE.Scene,
  disposables: Array<{ dispose: () => void }>,
  color: string,
  intensity: number,
  size: [number, number],
  position: [number, number, number],
): void {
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
}

/** Baked once per renderer and shared by every droplet view. Returns `null` if baking fails. */
export function getStudioEnvironment(renderer: THREE.WebGLRenderer, variant: StudioVariant = 'studio'): THREE.Texture | null {
  const cache = caches[variant];
  const cached = cache.get(renderer);
  if (cached !== undefined) return cached?.texture ?? null;
  let target: THREE.WebGLRenderTarget | null = null;
  let studio: ReturnType<typeof createStudioScene> | null = null;
  let generator: THREE.PMREMGenerator | null = null;
  try {
    studio = variant === 'chrome' ? createChromeScene() : createStudioScene();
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
  releaseEnvironments(renderer);
}

export function restoreStudioEnvironment(renderer: THREE.WebGLRenderer): THREE.Texture | null {
  releaseEnvironments(renderer);
  const texture = getStudioEnvironment(renderer);
  notifyListeners(renderer, 'restored');
  return texture;
}
