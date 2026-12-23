import type { ViewKey } from '../state/workspace-reducer';

export type SettingsCategory = 'providers' | 'general' | 'channels' | 'workspace' | 'security';

const SETTINGS_CATEGORIES: ReadonlySet<string> = new Set<SettingsCategory>([
  'providers',
  'general',
  'channels',
  'workspace',
  'security',
]);

export function isSettingsCategory(value: string | undefined): value is SettingsCategory {
  return Boolean(value && SETTINGS_CATEGORIES.has(value));
}

export interface HashRoute {
  view: ViewKey;
  agentId?: string;
  threadId?: string;
  missionId?: string;
  studioAgentId?: string | null;
  deskPet?: boolean;
  settingsCategory?: SettingsCategory;
  settingsAnchor?: string;
}

const VIEW_HASHES: Partial<Record<ViewKey, string>> = {
  home: 'chat',
  attention: 'needs-you',
  projects: 'projects',
  missions: 'missions',
  playbooks: 'playbooks',
  rsi: 'rsi',
  apps: 'apps',
  quota: 'quota',
  connect: 'connect',
  settings: 'settings',
};

function segment(value: string | undefined): string {
  return value ? encodeURIComponent(value) : '';
}

function unsegment(value: string | undefined): string | undefined {
  if (!value) return undefined;
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

/** Parse refresh-safe SPA hashes. Unknown or malformed hashes intentionally fall back to chat. */
export function parseHashRoute(hash: string = typeof window === 'undefined' ? '' : window.location.hash): HashRoute {
  const clean = hash.replace(/^#\/?/, '').replace(/\/+$/, '');
  const parts = clean ? clean.split('/') : [];
  const [head, second, third] = parts;
  switch (head) {
    case '':
    case 'chat':
    case 'home':
      return { view: 'home', agentId: unsegment(second), threadId: unsegment(third) };
    case 'needs-you':
    case 'attention':
      return { view: 'attention' };
    case 'projects':
      return { view: 'projects' };
    case 'missions':
      return { view: 'missions', missionId: unsegment(second) };
    case 'playbooks':
      return { view: 'playbooks' };
    case 'rsi':
      return { view: 'rsi' };
    case 'apps':
    case 'applications':
      return { view: 'apps' };
    case 'quota':
      return { view: 'quota' };
    case 'studio':
      return { view: 'home', studioAgentId: second ? unsegment(second) : null };
    case 'connect':
      return { view: 'connect' };
    case 'settings': {
      const parsedCategory = unsegment(second);
      const settingsCategory = isSettingsCategory(parsedCategory) ? parsedCategory : undefined;
      const parsedAnchor = settingsCategory ? unsegment(third) : undefined;
      return {
        view: 'settings',
        ...(settingsCategory ? { settingsCategory } : {}),
        ...(parsedAnchor ? { settingsAnchor: parsedAnchor } : {}),
      };
    }
    case 'line-oa-channels':
      return {
        view: 'settings',
        settingsCategory: 'channels',
        settingsAnchor: 'line-oa-channels',
      };
    case 'desk-pet':
      return { view: 'home', deskPet: true };
    default:
      return { view: 'home' };
  }
}

export function isInternalHashRoute(value: unknown): value is string {
  return typeof value === 'string' && value.startsWith('#/') && !/[\u0000-\u001f\u007f\s]/.test(value);
}

export function hashForRoute(route: HashRoute): string {
  if (route.deskPet) return '#/desk-pet';
  if (route.studioAgentId !== undefined) return `#/studio${route.studioAgentId ? `/${segment(route.studioAgentId)}` : ''}`;
  const base = VIEW_HASHES[route.view] ?? 'chat';
  if (route.view === 'home') {
    return `#/${base}${route.agentId ? `/${segment(route.agentId)}` : ''}${route.agentId && route.threadId ? `/${segment(route.threadId)}` : ''}`;
  }
  if (route.view === 'missions' && route.missionId) return `#/missions/${segment(route.missionId)}`;
  if (route.view === 'settings' && (route.settingsCategory || route.settingsAnchor)) {
    const category = route.settingsCategory ?? 'providers';
    if (route.settingsAnchor) return `#/settings/${segment(category)}/${segment(route.settingsAnchor)}`;
    return category === 'providers' ? '#/settings' : `#/settings/${segment(category)}`;
  }
  return `#/${base}`;
}

export function routeFromWorkspace(state: {
  activeView: ViewKey;
  selectedAgentId: string | null;
  selectedThreadId: string | null;
  selectedMissionId: string | null;
  studioOpen: boolean;
  studioAgentId: string | null;
}): HashRoute {
  if (state.studioOpen) return { view: state.activeView, studioAgentId: state.studioAgentId };
  return {
    view: state.activeView,
    agentId: state.selectedAgentId ?? undefined,
    threadId: state.selectedThreadId ?? undefined,
    missionId: state.selectedMissionId ?? undefined,
  };
}

export function routesEquivalent(a: HashRoute, b: HashRoute): boolean {
  return JSON.stringify({ ...a, missionId: a.missionId ?? undefined }) === JSON.stringify({ ...b, missionId: b.missionId ?? undefined });
}
