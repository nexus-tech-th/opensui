/** AGENTS.md 3D rule: one shared WebGL context, drei <View> scissoring, adaptive frame rate. */
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { describe, expect, it, vi } from 'vitest';
import App from '../../App';
import { DropletStudio } from '../../features/droplet-studio/DropletStudio';
import { installFakeDaemon, renderWithWorkspace } from '../../test/fake-daemon';
import { registerDropletFrameNeeds } from './frameBudget';
import SharedDropletCanvasImpl from './SharedDropletCanvasImpl';

const canvasProps = vi.hoisted(() => [] as Array<Record<string, unknown>>);

vi.mock('./webgl', () => ({ supportsWebGL2: () => true }));
vi.mock('@react-three/fiber', () => ({
  Canvas: (props: Record<string, unknown> & { children?: ReactNode }) => {
    canvasProps.push(props);
    return <div data-testid="r3f-canvas" />;
  },
  useFrame: () => undefined,
  useThree: () => undefined,
}));
vi.mock('@react-three/drei/web/View', () => {
  const View = ({ className }: { className?: string }) => <div data-testid="droplet-view-slot" className={className} />;
  View.Port = () => null;
  return { View };
});

const sources = import.meta.glob(['../../**/*.tsx', '!../../**/*.test.tsx', '!../../test/**'], {
  query: '?raw',
  import: 'default',
  eager: true,
}) as Record<string, string>;

describe('single shared canvas', () => {
  it('declares exactly one <Canvas> in the whole app source', () => {
    const owners = Object.entries(sources).flatMap(([path, source]) => (source.match(/<Canvas[\s/>]/g) ?? []).map(() => path));
    expect(Object.keys(sources).length).toBeGreaterThan(20);
    expect(owners).toHaveLength(1);
    expect(owners[0]).toContain('SharedDropletCanvasImpl.tsx');
  });

  it('hides a dormant WebGL surface and shows it again for the next visible droplet', () => {
    render(<SharedDropletCanvasImpl eventSource={{ current: document.body }} />);
    const surface = () => canvasProps.at(-1)?.style;
    expect(surface()).toMatchObject({ visibility: 'hidden' });

    let registration: ReturnType<typeof registerDropletFrameNeeds>;
    act(() => {
      registration = registerDropletFrameNeeds({ active: false, hovered: false });
    });
    expect(surface()).toMatchObject({ visibility: 'visible' });
    act(() => registration.release());
    expect(surface()).toMatchObject({ visibility: 'hidden' });
  });

  it('mounts one canvas for many droplets, on the default GPU, with a manual frame loop', async () => {
    installFakeDaemon().setOffline(true);
    render(<App />);
    // The demo's four teammates, once each in the sidebar, plus the chat header avatar.
    await waitFor(() => expect(screen.getAllByTestId('droplet-view-slot').length).toBeGreaterThanOrEqual(5), { timeout: 5_000 });
    await waitFor(() => expect(screen.getAllByTestId('r3f-canvas')).toHaveLength(1));
    const props = canvasProps[canvasProps.length - 1];
    expect(props.frameloop).toBe('never');
    expect(props.gl).toMatchObject({ powerPreference: 'default', alpha: true });
  });

  it('bounds the Look tab to one live preview per option row plus the hero', async () => {
    installFakeDaemon();
    const harness = renderWithWorkspace(<DropletStudio />);
    await harness.ready('live');
    await act(async () => harness.value().openStudio(null));
    fireEvent.click(screen.getByRole('tab', { name: 'Look' }));
    await waitFor(() => expect(screen.getAllByTestId('droplet-view-slot')).toHaveLength(7), { timeout: 5_000 });
  });

  it('keeps one canvas in the desk pet window too', async () => {
    installFakeDaemon();
    window.history.replaceState(null, '', '/?mode=desk-pet');
    try {
      render(<App />);
      await waitFor(() => expect(screen.getAllByTestId('r3f-canvas')).toHaveLength(1), { timeout: 5_000 });
      await waitFor(() => expect(screen.getAllByTestId('droplet-view-slot')).toHaveLength(1));
    } finally {
      window.history.replaceState(null, '', '/');
    }
  });

  it('reserves transmissive glass for hero droplets', () => {
    const scene = Object.entries(sources).find(([path]) => path.endsWith('DropletScene.tsx'))![1];
    const material = scene.slice(scene.indexOf('function BodyMaterial'), scene.indexOf('function StudioEnvironment'));
    const transmissions = material.match(/transmission=\{[^}]+\}/g) ?? [];
    expect(transmissions.length).toBeGreaterThan(0);
    expect(transmissions.every((value) => /full \? [\d.]+ : 0/.test(value))).toBe(true);
    const heroes = Object.entries(sources).filter(([, source]) => source.includes('size="hero"')).map(([path]) => path.split('/').pop());
    expect(heroes.sort()).toEqual(['DeskPetView.tsx', 'DropletStudio.tsx', 'EmptyState.tsx']);
  });
});
