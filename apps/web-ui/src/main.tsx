// Bundled Google Fonts (OFL). Served from our own origin: no CDN request, and the desktop CSP allows it.
import '@fontsource-variable/plus-jakarta-sans';
import '@fontsource-variable/noto-sans-thai';
import '@fontsource-variable/jetbrains-mono';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import App from './App';
import { installOfflineOutboxAutoFlush } from './lib/offline-outbox';
import { readChoice } from './lib/prefs';
import { scrubPersistedDaemonTokens } from './lib/runtime-config';
import { captureSignInLink } from './lib/sign-in-link';
import { isTauriRuntime } from './lib/tauri';
import './lib/api';
import { applyDocumentTheme } from './lib/theme';
import { THEMES, THEME_PREF_KEY } from './state/workspace-reducer';
import './styles.css';

function registerServiceWorker(): void {
  if (isTauriRuntime() || import.meta.env.MODE === 'test' || !('serviceWorker' in navigator)) return;
  const host = window.location.hostname;
  const loopback = host === 'localhost' || host === '127.0.0.1' || host === '[::1]';
  if (!window.isSecureContext && !loopback) return;
  window.addEventListener('load', () => {
    navigator.serviceWorker.register('/sw.js').catch(() => undefined);
  }, { once: true });
}

// First: a one-time sign-in code belongs neither to the hash router nor to browser history.
captureSignInLink();

// Before the first render, so a dark workspace never flashes light.
applyDocumentTheme(readChoice(THEME_PREF_KEY, THEMES, 'day'));
scrubPersistedDaemonTokens();
installOfflineOutboxAutoFlush();
registerServiceWorker();

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
