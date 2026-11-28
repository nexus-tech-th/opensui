/**
 * Thin, lazily-loaded bridge to the Tauri v2 shell. The `@tauri-apps/api` modules are only
 * imported when we are actually running inside the desktop app, so the PWA never pays for them.
 */
import { useEffect, useRef } from 'react';

export const TAURI_EVENT_OPEN_NEEDS_YOU = 'opensui://open-needs-you';
export const TAURI_EVENT_AGENTS_PAUSED = 'opensui://agents-paused';

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export async function invokeTauri<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke<T>(command, args);
}

export async function listenTauri(event: string, handler: (payload: unknown) => void): Promise<() => void> {
  const { listen } = await import('@tauri-apps/api/event');
  return listen(event, (message) => handler(message.payload));
}

/** Needs `core:window:allow-start-dragging` in the desktop capability file. */
export async function startWindowDrag(): Promise<void> {
  const { getCurrentWindow } = await import('@tauri-apps/api/window');
  await getCurrentWindow().startDragging();
}

export function useTauriEvent(event: string, handler: (payload: unknown) => void): void {
  const handlerRef = useRef(handler);
  handlerRef.current = handler;

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    listenTauri(event, (payload) => handlerRef.current(payload))
      .then((stop) => {
        if (disposed) stop();
        else unlisten = stop;
      })
      .catch((error: unknown) => {
        console.warn(`OpenSUI could not subscribe to ${event}`, error);
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [event]);
}
