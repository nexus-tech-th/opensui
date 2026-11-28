// Bundled Google Fonts (OFL). Served from our own origin: no CDN request, and the desktop CSP allows it.
import '@fontsource-variable/plus-jakarta-sans';
import '@fontsource-variable/noto-sans-thai';
import '@fontsource-variable/jetbrains-mono';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import App from './App';
import { readChoice } from './lib/prefs';
import { applyDocumentTheme } from './lib/theme';
import { THEMES, THEME_PREF_KEY } from './state/workspace-reducer';
import './styles.css';

// Before the first render, so a dark workspace never flashes light.
applyDocumentTheme(readChoice(THEME_PREF_KEY, THEMES, 'day'));

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
