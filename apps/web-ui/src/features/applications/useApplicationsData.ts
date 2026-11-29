import { applicationNetworkAfterPatch, applicationWiringChanged, nextDemoApplicationRevision } from '../../lib/wire';
import { useCallback, useEffect, useRef, useState } from 'react';
import { api, ApiError } from '../../lib/api';
import { isExplicitlyLocked } from '../../lib/runtime-config';
import { createDemoApplicationCatalog, createDemoApplicationTools, createDemoApplications, demoApplicationHeaderPrefixes } from '../../lib/demo-data';
import { isoNow, uid } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type {
  ApplicationAgentToolPermissions,
  ApplicationToolGrantSnapshot,
  ApplicationCatalogEntry,
  ApplicationToolSummary,
  CreateApplicationRequest,
  InstalledApplication,
  UpdateApplicationRequest,
} from '../../types/protocol';

export interface ApplicationsData {
  applications: InstalledApplication[];
  catalog: ApplicationCatalogEntry[];
  loading: boolean;
  error: string | null;
  unsupported: boolean;
  reload: () => Promise<boolean>;
  createApplication: (body: CreateApplicationRequest) => Promise<InstalledApplication>;
  updateApplication: (appId: string, body: UpdateApplicationRequest) => Promise<InstalledApplication>;
  deleteApplication: (appId: string) => Promise<void>;
  probeApplication: (application: InstalledApplication) => Promise<{ application: InstalledApplication; tools: ApplicationToolSummary[]; summary: string }>;
  getApplicationAgentTools: (appId: string) => Promise<ApplicationAgentToolPermissions>;
  putApplicationAgentTools: (appId: string, tools: string[], snapshot: ApplicationToolGrantSnapshot) => Promise<ApplicationAgentToolPermissions>;
}

export function applicationError(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function requiresCredentials(application: Pick<InstalledApplication, 'auth_kind'>): boolean {
  return application.auth_kind === 'api_key' || application.auth_kind === 'oauth_link';
}

function deriveStatus(application: Pick<InstalledApplication, 'enabled' | 'auth_kind' | 'has_credentials' | 'discovered_tools' | 'last_error' | 'last_probed_at'>): InstalledApplication['status'] {
  if (!application.enabled) return 'disabled';
  if (requiresCredentials(application) && !application.has_credentials) return 'needs_credentials';
  if (application.last_error) return 'error';
  return application.last_probed_at || application.discovered_tools.length > 0 ? 'connected' : 'not_tested';
}

function upsertApplication(items: InstalledApplication[], application: InstalledApplication): InstalledApplication[] {
  return items.some((item) => item.id === application.id)
    ? items.map((item) => (item.id === application.id ? application : item))
    : [application, ...items];
}

function applicationMetadata(body: UpdateApplicationRequest) {
  const { credentials: _credentials, clear_credentials: _clear, base_revision: _revision, ...metadata } = body;
  return metadata;
}

function sortedExactTools(tools: string[]): string[] {
  return [...new Set(tools)].sort();
}

function unavailableInMode(): Error {
  return new Error('Applications are available only while the daemon is live or demo mode is active.');
}

async function whileUnlocked<T>(request: () => Promise<T>): Promise<T> {
  if (isExplicitlyLocked()) throw unavailableInMode();
  const reply = await request();
  if (isExplicitlyLocked()) throw unavailableInMode();
  return reply;
}

export function useApplicationsData(): ApplicationsData {
  const { state } = useWorkspace();
  const [applications, setApplications] = useState<InstalledApplication[]>([]);
  const [catalog, setCatalog] = useState<ApplicationCatalogEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const demoAgentToolsRef = useRef<Record<string, string[]>>({});
  const requestRef = useRef(0);
  const demoSeededRef = useRef(false);

  const invalidatePendingListResponses = useCallback(() => {
    requestRef.current += 1;
    setLoading(false);
  }, []);

  const reload = useCallback(async () => {
    if (state.connectionMode === 'connecting' || state.connectionMode === 'locked') return false;
    if (state.connectionMode === 'demo') {
      if (!demoSeededRef.current) {
        demoSeededRef.current = true;
        setApplications(createDemoApplications());
        setCatalog(createDemoApplicationCatalog());
      }
      setError(null);
      setUnsupported(false);
      return true;
    }
    const request = ++requestRef.current;
    setLoading(true);
    try {
      const reply = await whileUnlocked(() => api.listApplications());
      if (request !== requestRef.current) return false;
      setApplications(reply.applications ?? []);
      setCatalog(reply.catalog ?? []);
      setError(null);
      setUnsupported(false);
      return true;
    } catch (loadError) {
      if (request !== requestRef.current) return false;
      if (loadError instanceof ApiError && loadError.status === 404) {
        setApplications([]);
        setCatalog([]);
        setUnsupported(true);
        setError(null);
      } else {
        setError(applicationError(loadError, 'Unable to load applications.'));
      }
      return false;
    } finally {
      if (request === requestRef.current) setLoading(false);
    }
  }, [state.connectionMode]);

  useEffect(() => {
    requestRef.current += 1;
    demoSeededRef.current = false;
    setApplications([]);
    setCatalog([]);
    demoAgentToolsRef.current = {};
    setUnsupported(false);
    setLoading(false);
    setError(null);
    if (state.connectionMode === 'connecting' || state.connectionMode === 'locked') return;
    void reload();
  }, [reload, state.connectionMode]);

  const createApplication = useCallback(async (body: CreateApplicationRequest): Promise<InstalledApplication> => {
    if (state.connectionMode === 'live') {
      const reply = await whileUnlocked(() => api.createApplication(body));
      invalidatePendingListResponses();
      setApplications((current) => upsertApplication(current, reply.application));
      return reply.application;
    }
    if (state.connectionMode !== 'demo') throw unavailableInMode();
    invalidatePendingListResponses();
    const now = isoNow();
    const entry = catalog.find((item) => item.slug === body.slug) ?? createDemoApplicationCatalog().find((item) => item.slug === body.slug);
    const authKind = body.auth_kind ?? entry?.auth_kind ?? 'none';
    const hasCredentials = Object.values(body.credentials ?? {}).some(Boolean);
    const application: InstalledApplication = {
      id: uid('app'),
      slug: body.slug ?? null,
      name: body.name,
      tagline: body.tagline ?? entry?.tagline ?? 'Custom MCP application',
      category: body.category ?? entry?.category ?? 'Custom',
      transport: body.transport,
      allow_stdio_network: body.allow_stdio_network ?? false,
      url: body.url ?? entry?.default_url ?? null,
      command: body.command ?? entry?.default_command ?? null,
      args: body.args ?? entry?.default_args ?? [],
      auth_kind: authKind,
      credential_keys: entry?.credential_fields.map((field) => field.key) ?? [...new Set([...Object.keys(body.header_prefixes ?? {}), ...Object.keys(body.credentials ?? {})])],
      header_prefixes: body.header_prefixes ?? demoApplicationHeaderPrefixes(entry?.credential_fields ?? []),
      has_credentials: hasCredentials,
      enabled: body.enabled !== false,
      status: 'not_tested',
      agent_access_mode: body.agent_access_mode ?? 'all_agents',
      allowed_agent_ids: body.allowed_agent_ids ?? [],
      discovered_tools: [],
      last_probed_at: null,
      last_error: null,
      created_at: now,
      updated_at: now,
    };
    application.status = deriveStatus(application);
    setApplications((current) => [application, ...current]);
    return application;
  }, [catalog, invalidatePendingListResponses, state.connectionMode]);

  const updateApplication = useCallback(async (appId: string, body: UpdateApplicationRequest): Promise<InstalledApplication> => {
    if (state.connectionMode === 'live') {
      const reply = await whileUnlocked(() => api.updateApplication(appId, body));
      invalidatePendingListResponses();
      setApplications((current) => upsertApplication(current, reply.application));
      return reply.application;
    }
    if (state.connectionMode !== 'demo') throw unavailableInMode();
    const existing = applications.find((item) => item.id === appId);
    if (!existing) throw new Error('This application is no longer installed.');
    if (existing.updated_at !== body.base_revision) throw new ApiError('This application has changed.', 409);
    invalidatePendingListResponses();
    const rotated = Object.values(body.credentials ?? {}).some(Boolean);
    if (body.clear_credentials && rotated) throw new Error('Choose either clearing or replacing the stored keys.');
    const wiringChanged = applicationWiringChanged(existing, body);
    const resetTools = wiringChanged || rotated || body.clear_credentials;
    const updated: InstalledApplication = {
      ...existing,
      ...applicationMetadata(body),
      allow_stdio_network: applicationNetworkAfterPatch(existing, body),
      credential_keys: [...new Set([...existing.credential_keys, ...Object.keys(body.credentials ?? {}), ...Object.keys(body.header_prefixes ?? {})])],
      has_credentials: !body.clear_credentials && (rotated || (!wiringChanged && existing.has_credentials)),
      ...(resetTools ? { discovered_tools: [], last_probed_at: null, last_error: null } : {}),
      updated_at: nextDemoApplicationRevision(existing.updated_at),
    };
    updated.status = deriveStatus(updated);
    if (resetTools) delete demoAgentToolsRef.current[appId];
    setApplications((current) => current.map((item) => (item.id === appId ? updated : item)));
    return updated;
  }, [applications, invalidatePendingListResponses, state.connectionMode]);

  const deleteApplication = useCallback(async (appId: string) => {
    if (state.connectionMode === 'live') {
      await whileUnlocked(() => api.deleteApplication(appId));
      invalidatePendingListResponses();
    } else if (state.connectionMode !== 'demo') {
      throw unavailableInMode();
    } else {
      invalidatePendingListResponses();
    }
    delete demoAgentToolsRef.current[appId];
    setApplications((current) => current.filter((item) => item.id !== appId));
  }, [invalidatePendingListResponses, state.connectionMode]);

  const probeApplication = useCallback(async (existing: InstalledApplication) => {
    const appId = existing.id;
    if (state.connectionMode === 'live') {
      const reply = await whileUnlocked(() => api.probeApplication(appId));
      invalidatePendingListResponses();
      setApplications((current) => upsertApplication(current, reply.application));
      return reply;
    }
    if (state.connectionMode !== 'demo') throw unavailableInMode();
    if (!existing.enabled) throw new Error('Enable this application before testing it.');
    if (requiresCredentials(existing) && !existing.has_credentials) throw new Error('Add credentials before testing this connection.');
    invalidatePendingListResponses();
    const tools = createDemoApplicationTools(existing);
    const application: InstalledApplication = {
      ...existing,
      discovered_tools: tools,
      status: 'connected',
      last_probed_at: isoNow(),
      last_error: null,
      updated_at: nextDemoApplicationRevision(existing.updated_at),
    };
    setApplications((current) => current.map((item) => (item.id === appId ? application : item)));
    return { application, tools, summary: `${application.name} connected — ${tools.length} tools discovered.` };
  }, [invalidatePendingListResponses, state.connectionMode]);

  const getApplicationAgentTools = useCallback(async (appId: string): Promise<ApplicationAgentToolPermissions> => {
    if (state.connectionMode === 'live') {
      const reply = await whileUnlocked(() => api.getApplicationAgentTools(appId));
      return { tools: sortedExactTools(reply.tools ?? []) };
    }
    if (state.connectionMode !== 'demo') throw unavailableInMode();
    return { tools: sortedExactTools(demoAgentToolsRef.current[appId] ?? []) };
  }, [state.connectionMode]);

  const putApplicationAgentTools = useCallback(async (appId: string, tools: string[], snapshot: ApplicationToolGrantSnapshot): Promise<ApplicationAgentToolPermissions> => {
    const exactTools = sortedExactTools(tools);
    if (state.connectionMode === 'live') {
      const reply = await whileUnlocked(() => api.putApplicationAgentTools(appId, exactTools, snapshot));
      return { tools: sortedExactTools(reply.tools ?? exactTools) };
    }
    if (state.connectionMode !== 'demo') throw unavailableInMode();
    const application = applications.find((app) => app.id === appId);
    const stored = demoAgentToolsRef.current[appId] ?? [];
    if (!application || snapshot.application_revision !== application.updated_at
      || stored.length !== snapshot.tools.length || stored.some((tool) => !snapshot.tools.includes(tool))) {
      throw new ApiError('Tool permissions have changed.', 409);
    }
    if (exactTools.some((name) => !application.discovered_tools.some((tool) => tool.name === name))) {
      throw new Error('Only currently discovered tools can be allowed.');
    }
    demoAgentToolsRef.current = { ...demoAgentToolsRef.current, [appId]: exactTools };
    return { tools: exactTools };
  }, [applications, state.connectionMode]);

  return {
    applications,
    catalog,
    loading,
    error,
    unsupported,
    reload,
    createApplication,
    updateApplication,
    deleteApplication,
    probeApplication,
    getApplicationAgentTools,
    putApplicationAgentTools,
  };
}
