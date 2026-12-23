import type { ViewStyle } from 'react-native';
import type { ThemeMode } from './types';

/**
 * 1:1 Design System tokens mirrored from `apps/web-ui/src/styles.css`.
 * Themes:
 *  - `day`   ("Pure Mist" — default light)
 *  - `onsen` ("Obsidian Aqua" — deep neutral dark with luminous aqua)
 *  - `clean` ("Paper" — flatter, tint-free light)
 */

export const RADII = {
  chip: 6,
  control: 8,
  inset: 10,
  popover: 12,
  card: 14,
  pill: 999,
} as const;

export interface SuiPalette {
  mode: ThemeMode;
  label: string;
  /** Sidebar / rail / chrome surface (`--shell`) */
  shell: string;
  /** Primary canvas background (`--stage`) */
  stage: string;
  /** Subtle sunken/tinted surface (`--sunken`) */
  stageTint: string;
  /** Elevated card surface (`--surface`) */
  surface: string;
  /** Popover / modal raised surface (`--raised`) */
  surfaceRaised: string;
  /** Sunken input / segmented track / well (`--sunken`) */
  surfaceSunken: string;
  /** Active segmented / selected item fill (`--selected`) */
  selected: string;
  /** Hairline border (`--line`) */
  border: string;
  /** Interactive / control border (`--line-strong`) */
  borderStrong: string;
  /** Text input field border (`--field-line`) */
  fieldLine: string;
  /** Primary ink (`--ink`) */
  ink: string;
  /** Secondary ink (`--ink-2`) */
  ink2: string;
  /** Muted hint ink (`--ink-3`) */
  ink3: string;
  /** Primary CTA button fill (`--primary`) */
  primary: string;
  /** Text on primary CTA (`--on-primary`) */
  onPrimary: string;
  /** Accent text/icon (`--accent`) */
  accent: string;
  /** Luminous highlight accent (`--accent-bright`) */
  accentBright: string;
  /** Soft accent chip/surface wash (`--accent-soft`) */
  accentSoft: string;
  /** Accent hairline border (`--accent-line`) */
  accentLine: string;
  /** Legacy alias kept equal to `onPrimary` */
  accentText: string;
  /** Semantic tones matching Web UI `--good / --warn / --bad / --iris` */
  good: string;
  goodSoft: string;
  goodDot: string;
  accentDot: string;
  warn: string;
  warnSoft: string;
  warnDot: string;
  bad: string;
  badSoft: string;
  badDot: string;
  dangerBg: string;
  dangerFg: string;
  iris: string;
  irisSoft: string;
  irisDot: string;
  /** Chat bubbles (`--user-bubble`, `--user-ink`) */
  userBubble: string;
  userInk: string;
  /** 3D Showcase studio background (`--stage-studio` tones) */
  stageStudio: string;
  stageStudioEdge: string;
  /** Always-dark code/terminal panel (`.terminal`) */
  terminalBg: string;
  terminalText: string;
  terminalMuted: string;
  terminalBorder: string;
  /** Bottom tab bar translucent tint */
  tabBarBg: string;
  tabBarTintOverlay: string;
}

/** Pure Mist (`[data-theme="day"]`) — exact 1:1 Web UI default light tokens */
export const DAY_PALETTE: SuiPalette = {
  mode: 'day',
  label: 'Pure Mist',
  shell: '#F7F8FA',
  stage: '#FBFCFD',
  stageTint: '#F1F3F6',
  surface: '#FFFFFF',
  surfaceRaised: '#FFFFFF',
  surfaceSunken: '#F1F3F6',
  selected: '#FFFFFF',
  border: 'rgba(15, 23, 42, 0.08)',
  borderStrong: 'rgba(15, 23, 42, 0.14)',
  fieldLine: '#8494AD',
  ink: '#0F172A',
  ink2: '#475569',
  ink3: '#5A6980',
  primary: '#0B4F6C',
  onPrimary: '#FFFFFF',
  accent: '#0369A1',
  accentBright: '#0EA5E9',
  accentSoft: 'rgba(14, 165, 233, 0.10)',
  accentLine: 'rgba(14, 165, 233, 0.38)',
  accentText: '#FFFFFF',
  good: '#046C4E',
  goodSoft: 'rgba(16, 185, 129, 0.11)',
  goodDot: '#059669',
  accentDot: '#0284C7',
  warn: '#A14B08',
  warnSoft: 'rgba(245, 158, 11, 0.13)',
  warnDot: '#D97706',
  bad: '#BE123C',
  badSoft: 'rgba(244, 63, 94, 0.09)',
  badDot: '#F43F5E',
  dangerBg: '#9F1239',
  dangerFg: '#FFFFFF',
  iris: '#6D28D9',
  irisSoft: 'rgba(124, 58, 237, 0.09)',
  irisDot: '#8B5CF6',
  userBubble: '#0F172A',
  userInk: '#F8FAFC',
  stageStudio: '#F1F5F9',
  stageStudioEdge: '#E8EDF3',
  terminalBg: '#0F172A',
  terminalText: '#E2E8F0',
  terminalMuted: '#94A3B8',
  terminalBorder: 'rgba(148, 163, 184, 0.20)',
  tabBarBg: 'rgba(247, 248, 250, 0.94)',
  tabBarTintOverlay: 'rgba(251, 252, 253, 0.72)',
};

/** Paper (`[data-theme="clean"]`) — flatter, tint-free Web UI light tokens */
export const CLEAN_PALETTE: SuiPalette = {
  ...DAY_PALETTE,
  mode: 'clean',
  label: 'Paper',
  shell: '#FAFAFA',
  stage: '#FFFFFF',
  stageTint: '#F4F4F5',
  surfaceSunken: '#F4F4F5',
  stageStudio: '#F8FAFC',
  stageStudioEdge: '#F1F5F9',
  tabBarBg: 'rgba(250, 250, 250, 0.96)',
  tabBarTintOverlay: 'rgba(255, 255, 255, 0.82)',
};

/** Obsidian Aqua (`[data-theme="onsen"]`) — exact 1:1 Web UI dark tokens */
export const ONSEN_PALETTE: SuiPalette = {
  mode: 'onsen',
  label: 'Obsidian Aqua',
  shell: '#111621',
  stage: '#0B0E14',
  stageTint: '#0D1119',
  surface: '#111621',
  surfaceRaised: '#161C2A',
  surfaceSunken: '#0D1119',
  selected: '#232E43',
  border: 'rgba(255, 255, 255, 0.08)',
  borderStrong: 'rgba(255, 255, 255, 0.15)',
  fieldLine: '#5D6A81',
  ink: '#F1F5F9',
  ink2: '#A3B0C3',
  ink3: '#8290A6',
  primary: '#8FDCFF',
  onPrimary: '#06131D',
  accent: '#7DD8FF',
  accentBright: '#38BDF8',
  accentSoft: 'rgba(56, 189, 248, 0.13)',
  accentLine: 'rgba(125, 216, 255, 0.36)',
  accentText: '#06131D',
  good: '#4ADE9F',
  goodSoft: 'rgba(52, 211, 153, 0.13)',
  goodDot: '#34D399',
  accentDot: '#38BDF8',
  warn: '#FBC34A',
  warnSoft: 'rgba(251, 191, 36, 0.13)',
  warnDot: '#FBBF24',
  bad: '#FD8BA0',
  badSoft: 'rgba(251, 113, 133, 0.13)',
  badDot: '#FB7185',
  dangerBg: '#FB7185',
  dangerFg: '#2A020A',
  iris: '#BBA6FF',
  irisSoft: 'rgba(167, 139, 250, 0.15)',
  irisDot: '#A78BFA',
  userBubble: '#2457D6',
  userInk: '#FFFFFF',
  stageStudio: '#131A29',
  stageStudioEdge: '#0E121C',
  terminalBg: '#0F172A',
  terminalText: '#E2E8F0',
  terminalMuted: '#94A3B8',
  terminalBorder: 'rgba(148, 163, 184, 0.20)',
  tabBarBg: 'rgba(17, 22, 33, 0.94)',
  tabBarTintOverlay: 'rgba(11, 14, 20, 0.72)',
};

export function getPalette(mode: ThemeMode): SuiPalette {
  if (mode === 'onsen') return ONSEN_PALETTE;
  if (mode === 'clean') return CLEAN_PALETTE;
  return DAY_PALETTE;
}

/** Matches Web UI `--card-shadow` across Pure Mist, Paper, and Obsidian Aqua */
export function getCardShadow(mode: ThemeMode): ViewStyle {
  if (mode === 'clean') {
    return {
      shadowColor: '#0F172A',
      shadowOpacity: 0.04,
      shadowRadius: 3,
      shadowOffset: { width: 0, height: 1 },
      elevation: 1,
    };
  }
  if (mode === 'onsen') {
    return {
      shadowColor: '#000000',
      shadowOpacity: 0.35,
      shadowRadius: 12,
      shadowOffset: { width: 0, height: 4 },
      elevation: 3,
    };
  }
  return {
    shadowColor: '#0F172A',
    shadowOpacity: 0.06,
    shadowRadius: 10,
    shadowOffset: { width: 0, height: 3 },
    elevation: 2,
  };
}
