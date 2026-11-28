import { afterEach, describe, expect, it } from 'vitest';
import { adaptiveFrameIntervalMs, registerDropletFrameNeeds, resetFrameBudgetForTests } from './frameBudget';

afterEach(() => {
  resetFrameBudgetForTests();
});

describe('adaptive droplet frame budget', () => {
  it('uses a battery-saving idle interval around 28fps', () => {
    expect(adaptiveFrameIntervalMs()).toBeCloseTo(1000 / 28, 5);
  });

  it('raises active droplets to 60fps', () => {
    const registration = registerDropletFrameNeeds({ active: true, hovered: false });
    expect(adaptiveFrameIntervalMs()).toBeCloseTo(1000 / 60, 5);
    registration.release();
    expect(adaptiveFrameIntervalMs()).toBeCloseTo(1000 / 28, 5);
  });

  it('prioritizes hover at 90fps over active work at 60fps', () => {
    const active = registerDropletFrameNeeds({ active: true, hovered: false });
    const hovered = registerDropletFrameNeeds({ active: false, hovered: true });
    expect(adaptiveFrameIntervalMs()).toBeCloseTo(1000 / 90, 5);
    hovered.release();
    expect(adaptiveFrameIntervalMs()).toBeCloseTo(1000 / 60, 5);
    active.release();
    expect(adaptiveFrameIntervalMs()).toBeCloseTo(1000 / 28, 5);
  });

  it('tracks transitions without double-counting an instance', () => {
    const registration = registerDropletFrameNeeds({ active: false, hovered: false });
    registration.update({ active: true, hovered: false });
    expect(adaptiveFrameIntervalMs()).toBeCloseTo(1000 / 60, 5);
    registration.update({ active: true, hovered: true });
    expect(adaptiveFrameIntervalMs()).toBeCloseTo(1000 / 90, 5);
    registration.update({ active: false, hovered: false });
    expect(adaptiveFrameIntervalMs()).toBeCloseTo(1000 / 28, 5);
    registration.release();
  });
});
