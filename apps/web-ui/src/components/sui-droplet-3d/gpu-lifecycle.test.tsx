import { act, waitFor } from '@testing-library/react';
import { createRoot, extend, type Catalogue } from '@react-three/fiber';
import * as THREE from 'three';
import { describe, expect, it, vi } from 'vitest';
import { defaultDroplet } from '../../lib/demo-data';
import type { SuiDropletConfig } from '../../types/protocol';
import { DropletScene } from './DropletScene';
import { eyeStyle } from './eyes';
import { getDropletGeometry, getEyePlacement, getFeltTexture, getMiniDropGeometry, getSoftGlowTexture } from './geometry';
import { createDropletRecord } from './viewRegistry';

vi.mock('./environment', () => ({ getStudioEnvironment: () => null, subscribeStudioEnvironment: () => () => {} }));
vi.mock('@react-three/fiber', async () => await vi.importActual('@react-three/fiber/dist/react-three-fiber.esm.js'));

extend(THREE as unknown as Catalogue);

async function renderDropletScene(config: SuiDropletConfig) {
  const canvas = document.createElement('canvas');
  const renderer = {
    render: vi.fn(),
    setPixelRatio: vi.fn(),
    setSize: vi.fn(),
    domElement: canvas,
  } as unknown as THREE.WebGLRenderer;
  const root = createRoot(canvas);
  await root.configure({
    gl: renderer,
    frameloop: 'never',
    size: { width: 120, height: 120, top: 0, left: 0 },
  });
  let store: ReturnType<typeof root.render> | undefined;
  const record = createDropletRecord();
  await act(async () => {
    store = root.render(<DropletScene config={config} status="NEEDS_YOU" record={record} detail="lite" />);
    await Promise.resolve();
  });
  return { root, store: store!, record };
}

function sceneResources(scene: THREE.Scene) {
  const materials = new Set<THREE.Material>();
  const geometries = new Set<THREE.BufferGeometry>();
  scene.traverse((node) => {
    const mesh = node as THREE.Mesh;
    if (!mesh.isMesh) return;
    for (const material of Array.isArray(mesh.material) ? mesh.material : [mesh.material]) materials.add(material);
    geometries.add(mesh.geometry);
  });
  return { materials: [...materials], geometries: [...geometries] };
}

describe('3D droplet GPU lifecycle', () => {
  it('disposes recreated and unmounted materials without disposing shared geometries or textures', async () => {
    const initial: SuiDropletConfig = { ...defaultDroplet, material: 'plush_felt' };
    const swapped: SuiDropletConfig = { ...initial, material: 'aqua_glass', primary_color: '#8ef7ff' };
    const { root, store, record } = await renderDropletScene(initial);
    const scene = store.getState().scene;

    const beforeSwap = sceneResources(scene);
    const initialMaterialDisposes = new Map(beforeSwap.materials.map((material) => [material, vi.spyOn(material, 'dispose')]));
    const bodyGeometry = getDropletGeometry(initial.shape, 'lite');
    const miniGeometry = getMiniDropGeometry();
    const style = eyeStyle(initial.resting_expression, 'NEEDS_YOU', false);
    const eyeGeometries = [getEyePlacement(initial.shape, style, -1).geometry, getEyePlacement(initial.shape, style, 1).geometry];
    const sharedGeometries = new Set([bodyGeometry, miniGeometry, ...eyeGeometries]);
    const sharedGeometrySpies = [...sharedGeometries].map((geometry) => vi.spyOn(geometry, 'dispose'));
    const feltDispose = vi.spyOn(getFeltTexture(), 'dispose');
    const glowDispose = vi.spyOn(getSoftGlowTexture(), 'dispose');

    expect(beforeSwap.geometries.some((geometry) => !sharedGeometries.has(geometry))).toBe(true);

    await act(async () => {
      root.render(<DropletScene config={swapped} status="NEEDS_YOU" record={record} detail="lite" />);
      await Promise.resolve();
    });

    const plushMaterial = beforeSwap.materials.find((material) => (material as THREE.MeshPhysicalMaterial).bumpMap === getFeltTexture());
    const rimMaterial = beforeSwap.materials.find((material) => material.type === 'ShaderMaterial');
    expect(plushMaterial).toBeDefined();
    expect(rimMaterial).toBeDefined();
    await waitFor(() => {
      expect(initialMaterialDisposes.get(plushMaterial!)).toHaveBeenCalled();
      expect(initialMaterialDisposes.get(rimMaterial!)).toHaveBeenCalled();
    });
    expect(feltDispose).not.toHaveBeenCalled();
    sharedGeometrySpies.forEach((spy) => expect(spy).not.toHaveBeenCalled());

    const afterSwap = sceneResources(scene);
    const remainingMaterialSpies = afterSwap.materials.map((material) => vi.spyOn(material, 'dispose'));
    const ownedGeometries = afterSwap.geometries.filter((geometry) => !sharedGeometries.has(geometry));
    const ownedGeometrySpies = ownedGeometries.map((geometry) => vi.spyOn(geometry, 'dispose'));

    await act(async () => {
      root.unmount();
      await Promise.resolve();
    });

    await waitFor(() => remainingMaterialSpies.forEach((spy) => expect(spy).toHaveBeenCalled()));
    await waitFor(() => ownedGeometrySpies.forEach((spy) => expect(spy).toHaveBeenCalled()));
    sharedGeometrySpies.forEach((spy) => expect(spy).not.toHaveBeenCalled());
    expect(feltDispose).not.toHaveBeenCalled();
    expect(glowDispose).not.toHaveBeenCalled();
  });

  it('leaves texture maps alive when a Three.js material is disposed', () => {
    const texture = new THREE.Texture();
    const material = new THREE.MeshBasicMaterial({ map: texture });
    const textureDispose = vi.spyOn(texture, 'dispose');
    material.dispose();
    expect(textureDispose).not.toHaveBeenCalled();
  });
});
