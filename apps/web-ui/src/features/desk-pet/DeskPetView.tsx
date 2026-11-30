import { useCallback, useEffect, useRef, useState, type CSSProperties, type FocusEvent, type KeyboardEvent, type PointerEvent, type RefObject } from 'react';
import { ArrowRight, CirclePause, ExternalLink } from 'lucide-react';
import { DropletView, SharedDropletCanvas } from '../../components/sui-droplet-3d';
import { useReducedMotion } from '../../hooks/useReducedMotion';
import { api } from '../../lib/api';
import { defaultDroplet } from '../../lib/demo-data';
import { invokeTauri, isTauriRuntime, startWindowDrag } from '../../lib/tauri';
import { AWAY_LABELS, deskPetDestination, pauseHint } from './destination';
import { useDeskPetStatus } from './useDeskPetStatus';

const DRAG_THRESHOLD_PX = 4;
const PEEK_MS = 3_500;

const CONTROL_BUTTON_STYLE: CSSProperties = {
  width: 28,
  height: 28,
  border: '1px solid rgba(255, 255, 255, 0.34)',
  borderRadius: 999,
  background: 'rgba(15, 23, 42, 0.72)',
  boxShadow: '0 5px 16px rgba(2, 6, 23, 0.28)',
  color: '#f8fafc',
  cursor: 'pointer',
  display: 'grid',
  padding: 0,
  placeItems: 'center',
  backdropFilter: 'blur(10px)',
  WebkitBackdropFilter: 'blur(10px)',
};

function activateFromKeyboard(event: KeyboardEvent<HTMLButtonElement>, action: () => void): void {
  if (event.repeat) return;
  const activation =
    (event.type === 'keydown' && event.key === 'Enter') ||
    (event.type === 'keyup' && event.key === ' ');
  if (!activation) return;
  event.preventDefault();
  action();
}

/**
 * The whole 180×180 floating window: one sculptural droplet on a transparent background, reacting
 * to the workspace. Drag it to move the desktop window; tap it for a one-line status peek, and
 * follow the peek (or double-click) through to whatever the droplet is showing.
 */
export function DeskPetView() {
  const rootRef = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLButtonElement>(null);
  const pet = useDeskPetStatus();
  const reducedMotion = useReducedMotion();
  const [peek, setPeek] = useState(false);
  /** The peek stays up while its link is hovered or focused, so it cannot vanish mid-tap. */
  const [peekHeld, setPeekHeld] = useState(false);
  const [grabbing, setGrabbing] = useState(false);
  const [hovered, setHovered] = useState(false);
  const [focusWithin, setFocusWithin] = useState(false);
  const [pauseBusy, setPauseBusy] = useState(false);
  const controlsRevealed = hovered || focusWithin;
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
    if (!peek || peekHeld) return;
    const timer = window.setTimeout(() => setPeek(false), PEEK_MS);
    return () => window.clearTimeout(timer);
  }, [peek, peekHeld, pet.caption]);

  useEffect(() => {
    if (!peek) setPeekHeld(false);
  }, [peek]);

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

  const destination = deskPetDestination(pet);
  const destinationHash = destination.hash;

  const openMainWindow = useCallback(async () => {
    if (isTauriRuntime()) {
      try {
        await invokeTauri('open_main_window', { hash: destinationHash || null });
      } catch (error) {
        console.warn('OpenSUI desk pet could not open main window', error);
      }
      return;
    }
    const url = new URL(window.location.href);
    url.searchParams.delete('mode');
    url.hash = destinationHash;
    window.location.assign(url.toString());
  }, [destinationHash]);

  const pauseDisabled = pauseBusy || pet.focus === null || ['connecting', 'offline', 'locked', 'paused'].includes(pet.mood);
  const refreshDeskPet = pet.refresh;
  const pauseAllAgents = useCallback(async () => {
    if (pauseDisabled) return;
    setPauseBusy(true);
    try {
      await api.pauseAllAgents();
      await refreshDeskPet();
      setPeek(true);
    } catch (error) {
      console.warn('OpenSUI desk pet could not pause agents', error);
    } finally {
      setPauseBusy(false);
    }
  }, [pauseDisabled, refreshDeskPet]);

  const handleBlur = (event: FocusEvent<HTMLElement>) => {
    if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setFocusWithin(false);
  };

  const countLabel = pet.attentionCount > 99 ? '99+' : String(pet.attentionCount);
  const awayLabel = AWAY_LABELS[pet.mood];
  const controlsStyle: CSSProperties = {
    position: 'fixed',
    top: 10,
    left: 10,
    zIndex: 61,
    display: 'flex',
    gap: 6,
    opacity: controlsRevealed ? 1 : 0,
    visibility: controlsRevealed ? 'visible' : 'hidden',
    transform: reducedMotion || controlsRevealed ? 'none' : 'translateY(-4px)',
    transition: reducedMotion ? 'none' : `opacity 160ms ease, transform 160ms ease, visibility 0s linear ${controlsRevealed ? '0s' : '160ms'}`,
    pointerEvents: controlsRevealed ? 'auto' : 'none',
  };
  const pauseButtonStyle: CSSProperties = {
    ...CONTROL_BUTTON_STYLE,
    cursor: pauseDisabled ? 'default' : 'pointer',
    opacity: pauseDisabled ? 0.45 : 1,
  };

  return (
    <main
      ref={rootRef}
      className="desk-pet"
      data-testid="desk-pet"
      data-mood={pet.mood}
      // The desktop window is transparent; a browser tab gets a soft backdrop instead of bare white.
      data-host={isTauriRuntime() ? 'desktop' : 'browser'}
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || !peek) return;
        setPeek(false);
        bodyRef.current?.focus();
      }}
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => setHovered(false)}
      onFocus={() => setFocusWithin(true)}
      onBlur={handleBlur}
    >
      <span className="desk-pet-glow" aria-hidden />
      <button
        ref={bodyRef}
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
        onDoubleClick={() => void openMainWindow()}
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
        <span className="desk-pet-pill" data-testid="desk-pet-count" role="img" aria-label={pet.caption} title={pet.caption}>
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
      <div className="desk-pet-controls" style={controlsStyle} data-testid="desk-pet-controls">
        <button
          type="button"
          style={CONTROL_BUTTON_STYLE}
          aria-label="Open main window"
          title="Open main window"
          onClick={() => void openMainWindow()}
          onKeyDown={(event) => activateFromKeyboard(event, () => void openMainWindow())}
          onKeyUp={(event) => activateFromKeyboard(event, () => void openMainWindow())}
        >
          <ExternalLink size={14} strokeWidth={2.2} aria-hidden />
        </button>
        <button
          type="button"
          style={pauseButtonStyle}
          aria-label="Pause all agents"
          title={pauseHint(pet)}
          disabled={pauseDisabled}
          aria-busy={pauseBusy}
          onClick={() => void pauseAllAgents()}
          onKeyDown={(event) => activateFromKeyboard(event, () => void pauseAllAgents())}
          onKeyUp={(event) => activateFromKeyboard(event, () => void pauseAllAgents())}
        >
          <CirclePause size={15} strokeWidth={2.1} aria-hidden />
        </button>
      </div>
      <span className="desk-pet-grip" aria-hidden />
      {awayLabel && !peek && (
        // A napping droplet looks the same whether paused or cut off, so say which.
        <span className="desk-pet-chip" data-testid="desk-pet-chip" aria-hidden>
          {awayLabel}
        </span>
      )}
      <div className={peek ? 'desk-pet-peek' : undefined}>
        <div role="status" aria-live="polite" className={peek ? 'desk-pet-peek-text' : 'sr-only'} title={peek ? pet.caption : undefined}>
          {pet.caption}
        </div>
        {peek && (
          <button
            type="button"
            className="desk-pet-peek-open"
            aria-label={destination.label}
            title={destination.label}
            onClick={() => void openMainWindow()}
            onPointerEnter={() => setPeekHeld(true)}
            onPointerLeave={() => setPeekHeld(false)}
            onFocus={() => setPeekHeld(true)}
            onBlur={() => setPeekHeld(false)}
          >
            {destination.action}
            <ArrowRight size={12} strokeWidth={2.6} aria-hidden />
          </button>
        )}
      </div>
      <SharedDropletCanvas eventSource={rootRef as unknown as RefObject<HTMLElement>} />
    </main>
  );
}
