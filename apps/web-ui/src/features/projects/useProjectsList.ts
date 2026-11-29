import { useCallback, useEffect, useRef, useState } from 'react';
import { api, ApiError } from '../../lib/api';
import { createDemoProjects } from '../../lib/demo-data';
import { useWorkspace } from '../../state/workspace';
import type { ProjectSummary } from '../../types/protocol';

export function useProjectsList(enabled = true) {
  const { state } = useWorkspace();
  const live = state.connectionMode === 'live';
  const demo = state.connectionMode === 'demo';
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [loading, setLoading] = useState(false);
  const [unsupported, setUnsupported] = useState(false);
  const requestRef = useRef(0);

  const reload = useCallback(async () => {
    if (!enabled) return false;
    if (demo) {
      setProjects(createDemoProjects());
      return true;
    }
    if (!live) return false;
    const request = ++requestRef.current;
    setLoading(true);
    try {
      const reply = await api.listProjects();
      if (request !== requestRef.current) return false;
      setProjects(reply.projects ?? []);
      setUnsupported(false);
      return true;
    } catch (error) {
      if (request !== requestRef.current) return false;
      if (error instanceof ApiError && error.status === 404) {
        setProjects([]);
        setUnsupported(true);
      }
      return false;
    } finally {
      if (request === requestRef.current) setLoading(false);
    }
  }, [demo, enabled, live]);

  useEffect(() => {
    if (!enabled) return;
    void reload();
  }, [enabled, reload]);

  return { projects, loading, unsupported, reload };
}
