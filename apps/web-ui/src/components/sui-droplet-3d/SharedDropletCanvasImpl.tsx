import { useEffect, useSyncExternalStore, type RefObject } from 'react';
import { Canvas, useFrame, useThree } from '@react-three/fiber';
import { View } from '@react-three/drei/web/View';
import { NeutralToneMapping } from 'three';
import { useReducedMotion } from '../../hooks/useReducedMotion';
import { disposeStudioEnvironment, restoreStudioEnvironment } from './environment';
import {
  adaptiveFrameIntervalMs,
  boostFrameBudget,
  setFrameBudgetReducedMotion,
  shouldRenderDroplets,
  subscribeFrameBudget,
} from './frameBudget';
import { trackPointer } from './pointer';
import { sweepDroplets } from './viewRegistry';

/** Observes DOM/style mutations while the shared canvas is dormant so cleared occluders wake it. */
export function observeDormantOcclusionRecovery(onDormantMutation: () => void): () => void {
  if (typeof MutationObserver === 'undefined' || !document.body) return () => {};
  let scheduled = false;
  const observer = new MutationObserver(() => {
    if (scheduled || shouldRenderDroplets(document.hidden)) return;
    scheduled = true;
    queueMicrotask(() => {
      scheduled = false;
      if (!shouldRenderDroplets(document.hidden)) onDormantMutation();
    });
  });
  observer.observe(document.body, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeFilter: ['style', 'class', 'hidden', 'aria-hidden', 'data-state'],
  });
  return () => observer.disconnect();
}

function StudioEnvironmentLifecycle() {
  const gl = useThree((state) => state.gl);
  useEffect(() => {
    const onLost = () => disposeStudioEnvironment(gl);
    const onRestored = () => {
      restoreStudioEnvironment(gl);
      boostFrameBudget();
    };
    gl.domElement.addEventListener('webglcontextlost', onLost);
    gl.domElement.addEventListener('webglcontextrestored', onRestored);
    return () => {
      gl.domElement.removeEventListener('webglcontextlost', onLost);
      gl.domElement.removeEventListener('webglcontextrestored', onRestored);
      onLost();
    };
  }, [gl]);
  return null;
}

/** Drives `frameloop="never"`: draws at the budgeted rate and stops dead when nothing is visible. */
function FrameDriver() {
  const advance = useThree((state) => state.advance);

  useEffect(() => {
    let frame = 0;
    let running = false;
    let last = Number.NEGATIVE_INFINITY;

    const loop = (timestamp: number) => {
      if (!shouldRenderDroplets(document.hidden)) {
        // One final pass so the last droplet does not linger on the overlay, then go quiet.
        advance(timestamp / 1000, true);
        running = false;
        return;
      }
      // Half a millisecond of slack keeps 60fps from degrading to 30 on timestamp jitter.
      if (timestamp - last >= adaptiveFrameIntervalMs(timestamp) - 0.5) {
        last = timestamp;
        advance(timestamp / 1000, true);
      }
      frame = window.requestAnimationFrame(loop);
    };
    const wake = () => {
      if (running) return;
      running = true;
      frame = window.requestAnimationFrame(loop);
    };
    const follow = () => {
      if (!shouldRenderDroplets(document.hidden)) sweepDroplets();
      boostFrameBudget();
    };

    const unsubscribe = subscribeFrameBudget(wake);
    const untrack = trackPointer();
    const unobserveDom = observeDormantOcclusionRecovery(() => {
      sweepDroplets();
      boostFrameBudget();
    });
    document.addEventListener('visibilitychange', follow);
    document.addEventListener('transitionend', follow, true);
    window.addEventListener('scroll', follow, { capture: true, passive: true });
    window.addEventListener('resize', follow, { passive: true });
    wake();

    return () => {
      window.cancelAnimationFrame(frame);
      unsubscribe();
      untrack();
      unobserveDom();
      document.removeEventListener('visibilitychange', follow);
      document.removeEventListener('transitionend', follow, true);
      window.removeEventListener('scroll', follow, { capture: true });
      window.removeEventListener('resize', follow);
    };
  }, [advance]);

  return null;
}

/**
 * Views draw with `autoClear` off, so the overlay is wiped once per frame before any of them.
 * The priority sits below drei's views (1) and also disables R3F's own default render.
 */
function SweepAndClear() {
  useFrame(({ gl }) => {
    sweepDroplets();
    gl.setScissorTest(false);
    gl.clear(true, true, true);
  }, 0.5);
  return null;
}

export default function SharedDropletCanvasImpl({ eventSource }: { eventSource: RefObject<HTMLElement> }) {
  const reducedMotion = useReducedMotion();
  const hasVisibleViews = useSyncExternalStore(subscribeFrameBudget, shouldRenderDroplets, () => false);
  useEffect(() => setFrameBudgetReducedMotion(reducedMotion), [reducedMotion]);

  return (
    <Canvas
      frameloop="never"
      eventSource={eventSource}
      camera={{ position: [0, 0, 4.25], fov: 38, near: 0.1, far: 40 }}
      dpr={[1, 1.8]}
      // `default` lets laptops stay on the integrated GPU.
      gl={{ alpha: true, antialias: true, powerPreference: 'default' }}
      // Neutral keeps each agent's own colour; the default filmic curve washed pastels out.
      onCreated={({ gl }) => {
        gl.setClearColor(0, 0);
        gl.toneMapping = NeutralToneMapping;
      }}
      style={{
        position: 'fixed',
        inset: 0,
        width: '100vw',
        height: '100vh',
        zIndex: 60,
        pointerEvents: 'none',
        visibility: hasVisibleViews ? 'visible' : 'hidden',
      }}
      aria-hidden
    >
      <FrameDriver />
      <SweepAndClear />
      <StudioEnvironmentLifecycle />
      <View.Port />
    </Canvas>
  );
}
