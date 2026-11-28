import { lazy, Suspense, type RefObject } from 'react';

const LazySharedDropletCanvasImpl = lazy(() => import('./SharedDropletCanvasImpl'));

export function SharedDropletCanvas({ eventSource }: { eventSource: RefObject<HTMLElement> }) {
  return (
    <Suspense fallback={null}>
      <LazySharedDropletCanvasImpl eventSource={eventSource} />
    </Suspense>
  );
}
