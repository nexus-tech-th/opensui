let activeInstances = 0;
let hoveredInstances = 0;

export interface FrameRegistration {
  update: (next: { active: boolean; hovered: boolean }) => void;
  release: () => void;
}

export function registerDropletFrameNeeds(initial: { active: boolean; hovered: boolean }): FrameRegistration {
  let current = { ...initial };
  if (current.active) activeInstances += 1;
  if (current.hovered) hoveredInstances += 1;

  return {
    update(next) {
      if (current.active !== next.active) {
        activeInstances += next.active ? 1 : -1;
      }
      if (current.hovered !== next.hovered) {
        hoveredInstances += next.hovered ? 1 : -1;
      }
      current = { ...next };
    },
    release() {
      if (current.active) activeInstances -= 1;
      if (current.hovered) hoveredInstances -= 1;
      activeInstances = Math.max(0, activeInstances);
      hoveredInstances = Math.max(0, hoveredInstances);
    },
  };
}

export function adaptiveFrameIntervalMs(): number {
  if (hoveredInstances > 0) return 1000 / 90;
  if (activeInstances > 0) return 1000 / 60;
  return 1000 / 28;
}

export function resetFrameBudgetForTests(): void {
  activeInstances = 0;
  hoveredInstances = 0;
}
