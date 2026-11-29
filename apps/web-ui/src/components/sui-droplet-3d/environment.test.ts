import * as THREE from 'three';
import { describe, expect, it, vi } from 'vitest';
import { disposeStudioEnvironment, getStudioEnvironment } from './environment';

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
});
