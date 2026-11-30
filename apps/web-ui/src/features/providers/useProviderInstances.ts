import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, ApiError } from '../../lib/api';
import { useWorkspace } from '../../state/workspace';
import type { ProviderCapability, ProviderCatalogEntry, ProviderInstance } from '../../types/protocol';

export interface ProviderInstancesSnapshot {
  instances: ProviderInstance[];
  catalog: ProviderCatalogEntry[];
  loading: boolean;
  error: string | null;
  /** The daemon predates `/api/provider-instances`; legacy provider capabilities still work. */
  unsupported: boolean;
  reload: () => Promise<boolean>;
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function fallbackCatalogEntry(provider: ProviderCapability): ProviderCatalogEntry {
  const local = /ollama|local|openai-compatible/i.test(provider.provider_id);
  return {
    provider_id: provider.provider_id,
    display_name: provider.display_name,
    description: local ? 'Local OpenAI-compatible endpoint.' : 'Built-in provider adapter.',
    category: local ? 'local_endpoint' : 'cli',
    supported_auth_methods: local ? ['local_endpoint', 'api_key'] : ['cli_hosted', 'api_key'],
    default_auth_method: local ? 'local_endpoint' : 'cli_hosted',
    api_key_env_var: null,
    supports_base_url: local,
    default_base_url: local ? 'http://127.0.0.1:11434/v1' : null,
    models: provider.models,
    binary_available: provider.binary_available,
    supports_resume: provider.supports_resume,
    supports_mcp: provider.supports_mcp,
  };
}

export function mergeProviderCatalog(catalog: ProviderCatalogEntry[], providers: ProviderCapability[]): ProviderCatalogEntry[] {
  const merged = new Map<string, ProviderCatalogEntry>();
  for (const entry of catalog) merged.set(entry.provider_id, entry);
  for (const provider of providers) {
    if (provider.provider_id === 'mock') continue;
    const existing = merged.get(provider.provider_id);
    merged.set(provider.provider_id, existing ? { ...existing, binary_available: existing.binary_available || provider.binary_available } : fallbackCatalogEntry(provider));
  }
  return Array.from(merged.values()).sort((a, b) => a.display_name.localeCompare(b.display_name));
}

export function useProviderInstances(enabled = true): ProviderInstancesSnapshot {
  const { state } = useWorkspace();
  const live = state.connectionMode === 'live';
  const [instances, setInstances] = useState<ProviderInstance[]>([]);
  const [catalog, setCatalog] = useState<ProviderCatalogEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [settled, setSettled] = useState(false);
  const requestRef = useRef(0);

  const reload = useCallback(async () => {
    if (!live || !enabled) return false;
    const request = ++requestRef.current;
    setLoading(true);
    setError(null);
    try {
      const reply = await api.listProviderInstances();
      if (request !== requestRef.current) return false;
      setInstances(reply.instances ?? []);
      setCatalog(reply.catalog ?? []);
      setUnsupported(false);
      return true;
    } catch (loadError) {
      if (request !== requestRef.current) return false;
      if (loadError instanceof ApiError && loadError.status === 404) {
        setInstances([]);
        setCatalog([]);
        setUnsupported(true);
        setError(null);
      } else {
        setError(errorMessage(loadError, 'Unable to load provider accounts.'));
      }
      return false;
    } finally {
      if (request === requestRef.current) {
        setLoading(false);
        setSettled(true);
      }
    }
  }, [enabled, live]);

  useEffect(() => {
    requestRef.current += 1;
    setLoading(false);
    setError(null);
    setSettled(false);
    if (!enabled || !live) {
      setInstances([]);
      setCatalog([]);
      setUnsupported(false);
      return;
    }
    void reload();
  }, [enabled, live, reload]);

  const mergedCatalog = useMemo(() => mergeProviderCatalog(catalog, state.providers), [catalog, state.providers]);
  return { instances, catalog: mergedCatalog, loading: loading || (live && enabled && !settled), error, unsupported, reload };
}
