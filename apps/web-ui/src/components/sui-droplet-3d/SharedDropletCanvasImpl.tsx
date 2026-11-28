import { useEffect, type RefObject } from 'react';
import { Canvas, useThree } from '@react-three/fiber';
import { View } from '@react-three/drei/web/View';
import { adaptiveFrameIntervalMs } from './frameBudget';

function AdaptiveFrameAdvance() {
  const advance = useThree((state) => state.advance);

  useEffect(() => {
    let frame = 0;
    let last = Number.NEGATIVE_INFINITY;
    const loop = (timestamp: number) => {
      if (timestamp - last >= adaptiveFrameIntervalMs()) {
        last = timestamp;
        advance(timestamp / 1000, true);
      }
      frame = window.requestAnimationFrame(loop);
    };
    frame = window.requestAnimationFrame(loop);
    return () => window.cancelAnimationFrame(frame);
  }, [advance]);

  return null;
}

export default function SharedDropletCanvasImpl({ eventSource }: { eventSource: RefObject<HTMLElement> }) {
  return (
    <Canvas
      frameloop="never"
      eventSource={eventSource}
      camera={{ position: [0, 0, 4.25], fov: 38, near: 0.1, far: 40 }}
      dpr={[1, 1.8]}
      gl={{ alpha: true, antialias: true, powerPreference: 'high-performance' }}
      style={{
        position: 'fixed',
        inset: 0,
        width: '100vw',
        height: '100vh',
        zIndex: 60,
        pointerEvents: 'none',
      }}
    >
      <AdaptiveFrameAdvance />
      <View.Port />
    </Canvas>
  );
}
