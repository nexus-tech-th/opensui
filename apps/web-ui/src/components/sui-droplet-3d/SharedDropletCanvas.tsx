import { Component, lazy, Suspense, type ReactNode, type RefObject } from 'react';
import { supportsWebGL2 } from './webgl';

const LazySharedDropletCanvasImpl = lazy(() => import('./SharedDropletCanvasImpl'));

/** A lost or blocked GPU must never take the control plane down with it. */
class CanvasBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch(error: unknown) {
    console.warn('OpenSUI 3D droplets are unavailable; showing the flat droplets instead', error);
  }

  render() {
    return this.state.failed ? null : this.props.children;
  }
}

/** The one and only WebGL context. Every droplet is a scissored view into it. */
export function SharedDropletCanvas({ eventSource }: { eventSource: RefObject<HTMLElement> }) {
  if (!supportsWebGL2()) return null;
  return (
    <CanvasBoundary>
      <Suspense fallback={null}>
        <LazySharedDropletCanvasImpl eventSource={eventSource} />
      </Suspense>
    </CanvasBoundary>
  );
}
