import { useEffect, useRef, useState, type PointerEvent, type RefObject } from 'react';
import { DropletView, SharedDropletCanvas } from '../../components/sui-droplet-3d';
import { defaultDroplet } from '../../lib/demo-data';
import { invokeTauri, isTauriRuntime, startWindowDrag } from '../../lib/tauri';
import { useDeskPetStatus } from './useDeskPetStatus';

const DRAG_THRESHOLD_PX = 4;
const PEEK_MS = 3_500;

/**
 * The whole 180×180 floating window: one sculptural droplet on a transparent background, reacting
 * to the workspace. Drag it to move the desktop window; tap it for a one-line status peek.
 */
export function DeskPetView() {
  const rootRef = useRef<HTMLElement>(null);
  const pet = useDeskPetStatus();
  const [peek, setPeek] = useState(false);
  const [grabbing, setGrabbing] = useState(false);
  const press = useRef<{ x: number; y: number } | null>(null);
  const dragged = useRef(false);

  useEffect(() => {
    const root = document.documentElement;
    const previousTitle = document.title;
    root.classList.add('desk-pet-mode');
    document.title = 'Sui Droplet Desk Pet';
    return () => {
      root.classList.remove('desk-pet-mode');
      document.title = previousTitle;
    };
  }, []);

  useEffect(() => {
    if (!peek) return;
    const timer = window.setTimeout(() => setPeek(false), PEEK_MS);
    return () => window.clearTimeout(timer);
  }, [peek, pet.caption]);

  const onPointerDown = (event: PointerEvent) => {
    if (event.button !== 0) return;
    press.current = { x: event.clientX, y: event.clientY };
    dragged.current = false;
    setGrabbing(true);
  };

  const onPointerMove = (event: PointerEvent) => {
    const start = press.current;
    if (!start || dragged.current) return;
    if (Math.hypot(event.clientX - start.x, event.clientY - start.y) < DRAG_THRESHOLD_PX) return;
    dragged.current = true;
    if (isTauriRuntime()) {
      // The OS takes over the pointer from here, so the release never reaches us.
      press.current = null;
      setGrabbing(false);
      startWindowDrag().catch((error: unknown) => console.warn('OpenSUI desk pet could not start a window drag', error));
    }
  };

  const release = () => {
    press.current = null;
    setGrabbing(false);
  };

  const countLabel = pet.attentionCount > 99 ? '99+' : String(pet.attentionCount);

  return (
    <main ref={rootRef} className="desk-pet" data-testid="desk-pet" data-mood={pet.mood}>
      <span className="desk-pet-glow" aria-hidden />
      <button
        type="button"
        className="desk-pet-body"
        data-grabbing={grabbing}
        aria-label={`Sui Droplet desk pet: ${pet.caption}. Drag to move, or press for a status peek.`}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={release}
        onPointerCancel={release}
        onClick={() => {
          // A drag ends in a click event too; only a real tap should peek.
          if (dragged.current) dragged.current = false;
          else setPeek((open) => !open);
        }}
        onDoubleClick={() => {
          if (isTauriRuntime()) {
            invokeTauri('open_main_window').catch((error: unknown) =>
              console.warn('OpenSUI desk pet could not open main window', error),
            );
          }
        }}
      >
        <span className="droplet-floor" aria-hidden />
        <DropletView
          size="hero"
          config={pet.focus?.droplet_config ?? defaultDroplet}
          status={pet.status}
          celebrating={pet.mood === 'celebrating'}
          scale={0.9}
          // The count pill is the badge here; a second one in 3D would only crowd the pet.
          hideAlert
          className="desk-pet-droplet"
          label={`Sui Droplet, ${pet.mood.replaceAll('_', ' ')}`}
        />
      </button>
      {pet.mood === 'needs_you' && (
        <span className="desk-pet-pill" data-testid="desk-pet-count" aria-hidden>
          {pet.attentionCount > 0 ? countLabel : '!'}
        </span>
      )}
      {pet.mood === 'celebrating' && (
        <span className="desk-pet-sparkles" aria-hidden>
          <i>✦</i>
          <i>✧</i>
          <i>✦</i>
        </span>
      )}
      <span className="desk-pet-grip" aria-hidden />
      <div role="status" aria-live="polite" className={peek ? 'desk-pet-peek' : 'sr-only'}>
        {pet.caption}
      </div>
      <SharedDropletCanvas eventSource={rootRef as unknown as RefObject<HTMLElement>} />
    </main>
  );
}
