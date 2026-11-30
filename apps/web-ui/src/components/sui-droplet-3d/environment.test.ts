import * as THREE from 'three';
import { describe, expect, it, vi } from 'vitest';
import {
  disposeStudioEnvironment,
  getStudioEnvironment,
  restoreStudioEnvironment,
  subscribeStudioEnvironment,
} from './environment';

const pmrem = vi.hoisted(() => ({
  targets: [] as Array<{ texture: object; dispose: ReturnType<typeof vi.fn> }>,
  generators: [] as Array<{ dispose: ReturnType<typeof vi.fn> }>,
}));

vi.mock('three', async (importOriginal) => {
  const actual = await importOriginal<typeof import('three')>();
  class MockPMREMGenerator {
    readonly dispose = vi.fn();

    constructor(readonly renderer: THREE.WebGLRenderer) {
      pmrem.generators.push(this);
    }

    fromScene() {
      const target = { texture: new actual.Texture(), dispose: vi.fn() };
      pmrem.targets.push(target);
      return target;
    }

  }
  return { ...actual, PMREMGenerator: MockPMREMGenerator };
});

describe('studio environment lifecycle', () => {
  it('disposes the cached PMREM render target and bakes again after the cache is cleared', () => {
    const renderer = {} as THREE.WebGLRenderer;
    const first = getStudioEnvironment(renderer);
    expect(first).toBe(pmrem.targets[0].texture);
    expect(getStudioEnvironment(renderer)).toBe(first);
    expect(pmrem.targets).toHaveLength(1);
    expect(pmrem.generators[0].dispose).toHaveBeenCalledTimes(1);

    disposeStudioEnvironment(renderer);
    expect(pmrem.targets[0].dispose).toHaveBeenCalledTimes(1);

    const second = getStudioEnvironment(renderer);
    expect(pmrem.targets).toHaveLength(2);
    expect(second).toBe(pmrem.targets[1].texture);
    expect(second).not.toBe(first);
    disposeStudioEnvironment(renderer);
    expect(pmrem.targets[1].dispose).toHaveBeenCalledTimes(1);
  });

  it('bakes the chrome room once, apart from the studio, and releases both together', () => {
    const renderer = {} as THREE.WebGLRenderer;
    const before = pmrem.targets.length;
    const studio = getStudioEnvironment(renderer);
    const chrome = getStudioEnvironment(renderer, 'chrome');
    expect(chrome).not.toBe(studio);
    expect(getStudioEnvironment(renderer, 'chrome')).toBe(chrome);
    expect(pmrem.targets).toHaveLength(before + 2);

    disposeStudioEnvironment(renderer);
    expect(pmrem.targets[before].dispose).toHaveBeenCalledTimes(1);
    expect(pmrem.targets[before + 1].dispose).toHaveBeenCalledTimes(1);
  });

  it('notifies mounted scenes on context loss and rebakes/reattaches on restore without remounting', () => {
    const renderer = {} as THREE.WebGLRenderer;
    const events: string[] = [];
    const scene = new THREE.Scene();
    scene.environment = getStudioEnvironment(renderer);
    const unsub = subscribeStudioEnvironment(renderer, (event) => {
      events.push(event);
      scene.environment = event === 'lost' ? null : getStudioEnvironment(renderer);
    });

    const before = scene.environment;
    disposeStudioEnvironment(renderer);
    expect(events).toEqual(['lost']);
    expect(scene.environment).toBeNull();

    const restored = restoreStudioEnvironment(renderer);
    expect(events).toEqual(['lost', 'restored']);
    expect(restored).not.toBeNull();
    expect(scene.environment).toBe(restored);
    expect(scene.environment).not.toBe(before);

    unsub();
    disposeStudioEnvironment(renderer);
  });
});
