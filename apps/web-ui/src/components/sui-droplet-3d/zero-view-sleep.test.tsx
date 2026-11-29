import { act, render, screen, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { defaultDroplet } from '../../lib/demo-data';
import DropletViewImpl from './DropletViewImpl';
import { resetFrameBudgetForTests, shouldRenderDroplets, visibleDropletCount } from './frameBudget';
import { observeDormantOcclusionRecovery } from './SharedDropletCanvasImpl';
import { sweepDroplets } from './viewRegistry';

const viewVisibility = vi.hoisted(() => [] as boolean[]);

vi.mock('./DropletScene', () => ({ DropletScene: () => null }));

vi.mock('@react-three/drei/web/View', () => {
  const View = ({ visible = true }: { children?: ReactNode; visible?: boolean; className?: string }) => {
    viewVisibility.push(visible);
    return <div data-testid="zero-view-test-slot" />;
  };
  View.Port = () => null;
  return { View };
});

afterEach(() => {
  resetFrameBudgetForTests();
  viewVisibility.length = 0;
});

describe('zero-view sleep', () => {
  it('registers occluded droplets as invisible, then wakes immediately when they can draw again', async () => {
    render(<DropletViewImpl config={defaultDroplet} status="IDLE" />);
    await waitFor(() => expect(visibleDropletCount()).toBe(1));

    const element = screen.getByRole('img', { name: 'Living 3D Sui Droplet' });
    act(() => sweepDroplets());
    await waitFor(() => expect(visibleDropletCount()).toBe(0));
    expect(shouldRenderDroplets()).toBe(false);
    expect(viewVisibility.at(-1)).toBe(false);

    const rect = { left: 10, top: 10, right: 58, bottom: 58, width: 48, height: 48, x: 10, y: 10, toJSON: () => ({}) } as DOMRect;
    Object.defineProperty(element, 'getBoundingClientRect', { configurable: true, value: () => rect });
    act(() => sweepDroplets());

    await waitFor(() => expect(visibleDropletCount()).toBe(1));
    expect(shouldRenderDroplets()).toBe(true);
    expect(viewVisibility.at(-1)).toBe(true);
  });

  it('wakes a dormant occluded droplet automatically when a DOM mutation clears coverage', async () => {
    const unobserve = observeDormantOcclusionRecovery(() => sweepDroplets());
    try {
      render(<DropletViewImpl config={defaultDroplet} status="IDLE" />);
      await waitFor(() => expect(visibleDropletCount()).toBe(1));

      const element = screen.getByRole('img', { name: 'Living 3D Sui Droplet' });
      act(() => sweepDroplets());
      await waitFor(() => expect(visibleDropletCount()).toBe(0));
      expect(shouldRenderDroplets()).toBe(false);

      // Simulate an overlay closing via DOM mutation without manually calling sweepDroplets().
      const rect = { left: 10, top: 10, right: 58, bottom: 58, width: 48, height: 48, x: 10, y: 10, toJSON: () => ({}) } as DOMRect;
      Object.defineProperty(element, 'getBoundingClientRect', { configurable: true, value: () => rect });
      const overlay = document.createElement('div');
      document.body.appendChild(overlay);
      overlay.remove();

      await waitFor(() => expect(visibleDropletCount()).toBe(1));
      expect(shouldRenderDroplets()).toBe(true);
    } finally {
      unobserve();
    }
  });
});
