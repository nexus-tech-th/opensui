import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createDemoExternalChatGroups, createDemoProjectAssignments, createDemoProjects, createOfflineProject } from '../../lib/demo-data';
import { api, ApiError } from '../../lib/api';
import { isoNow } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type {
  CreateProjectRequest,
  ExternalChatGroupRecord,
  ProjectAgentAssignment,
  ProjectAgentAssignmentInput,
  ProjectSummary,
  ThreadRecord,
  UpdateProjectRequest,
} from '../../types/protocol';

export interface ProjectDetailState {
  agents: ProjectAgentAssignment[];
  bound_groups: ExternalChatGroupRecord[];
  threads: ThreadRecord[];
  error?: string | null;
}

const EMPTY_DETAIL: ProjectDetailState = { agents: [], bound_groups: [], threads: [] };

function describe(error: unknown): string {
  return error instanceof Error && error.message ? error.message : 'Project request failed';
}

function normalizeDetail(projectId: string, detail?: Partial<ProjectDetailState>): ProjectDetailState {
  return {
    agents: detail?.agents ?? [],
    bound_groups: detail?.bound_groups ?? [],
    threads: detail?.threads ?? [],
    error: detail?.error ?? null,
  };
}

export function useProjectsData() {
  const { state, notify } = useWorkspace();
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [details, setDetails] = useState<Record<string, ProjectDetailState>>({});
  const [demoAssignments, setDemoAssignments] = useState<Record<string, ProjectAgentAssignment[]>>(() => createDemoProjectAssignments());
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [busy, setBusy] = useState<Record<string, boolean>>({});
  const busyRef = useRef(new Set<string>());
  const demoSeededRef = useRef(false);
  const mountedRef = useRef(true);
  const demoGroups = useMemo(() => createDemoExternalChatGroups(), []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const markBusy = useCallback((key: string, value: boolean) => {
    if (value) busyRef.current.add(key);
    else busyRef.current.delete(key);
    setBusy((current) => ({ ...current, [key]: value }));
  }, []);

  const load = useCallback(async () => {
    if (state.connectionMode === 'connecting' || state.connectionMode === 'locked') return;
    if (state.connectionMode === 'demo') {
      if (!demoSeededRef.current) {
        demoSeededRef.current = true;
        setProjects(createDemoProjects());
        setDemoAssignments(createDemoProjectAssignments());
      }
      setError(null);
      setUnsupported(false);
      return;
    }

    setLoading(true);
    try {
      const reply = await api.listProjects();
      const summaries = reply.projects ?? [];
      const entries = await Promise.all(summaries.map(async (project) => {
        try {
          const detail = await api.getProject(project.id);
          return [project.id, normalizeDetail(project.id, detail)] as const;
        } catch (detailError) {
          return [project.id, normalizeDetail(project.id, { error: describe(detailError) })] as const;
        }
      }));
      if (!mountedRef.current) return;
      setProjects(summaries);
      setDetails(Object.fromEntries(entries));
      setError(null);
      setUnsupported(false);
    } catch (loadError) {
      if (!mountedRef.current) return;
      if (loadError instanceof ApiError && loadError.status === 404) {
        setProjects([]);
        setDetails({});
        setError(null);
        setUnsupported(true);
      } else {
        setError(describe(loadError));
      }
    } finally {
      if (mountedRef.current) setLoading(false);
    }
  }, [state.connectionMode]);

  useEffect(() => {
    void load();
  }, [load]);

  const detailFor = useCallback((projectId: string | null | undefined): ProjectDetailState => {
    if (!projectId) return EMPTY_DETAIL;
    if (state.connectionMode === 'demo') {
      return {
        agents: demoAssignments[projectId] ?? [],
        bound_groups: demoGroups.filter((group) => group.default_project_id === projectId),
        threads: state.threads.filter((thread) => thread.project_id === projectId),
      };
    }
    return details[projectId] ?? EMPTY_DETAIL;
  }, [demoAssignments, demoGroups, details, state.connectionMode, state.threads]);

  const runMutation = useCallback(async <T,>(key: string, success: string, task: () => Promise<T>): Promise<T | null> => {
    if (busyRef.current.has(key)) return null;
    markBusy(key, true);
    try {
      const result = await task();
      notify(success, 'success');
      return result;
    } catch (error) {
      notify(`${success.replace(/\.$/, '')} failed: ${describe(error)}`, 'error');
      return null;
    } finally {
      markBusy(key, false);
    }
  }, [markBusy, notify]);

  const createProject = useCallback(async (input: CreateProjectRequest): Promise<ProjectSummary | null> =>
    runMutation('create-project', `Project “${input.name}” created.`, async () => {
      if (state.connectionMode === 'live') {
        const reply = await api.createProject(input);
        setProjects((current) => [reply.project, ...current.filter((project) => project.id !== reply.project.id)]);
        setDetails((current) => ({ ...current, [reply.project.id]: EMPTY_DETAIL }));
        return reply.project;
      }
      const project = createOfflineProject(input);
      setProjects((current) => [project, ...current]);
      setDemoAssignments((current) => ({ ...current, [project.id]: [] }));
      return project;
    }), [runMutation, state.connectionMode]);

  const updateProject = useCallback(async (projectId: string, input: UpdateProjectRequest): Promise<ProjectSummary | null> =>
    runMutation(`project:${projectId}:update`, 'Project routing saved.', async () => {
      if (state.connectionMode === 'live') {
        const reply = await api.updateProject(projectId, input);
        setProjects((current) => current.map((project) => project.id === projectId ? reply.project : project));
        return reply.project;
      }
      const existing = projects.find((project) => project.id === projectId);
      if (!existing) throw new Error('Project is no longer available');
      const updated: ProjectSummary = {
        ...existing,
        ...input,
        description: input.description !== undefined ? input.description.trim() || null : existing.description,
        aliases: input.aliases ?? existing.aliases,
        tags: input.tags ?? existing.tags,
        updated_at: isoNow(),
      };
      setProjects((current) => current.map((project) => project.id === projectId ? updated : project));
      return updated;
    }), [projects, runMutation, state.connectionMode]);

  const saveProjectAgents = useCallback(async (projectId: string, assignments: ProjectAgentAssignmentInput[]): Promise<boolean> => {
    const result = await runMutation(`project:${projectId}:agents`, 'Project team roster saved.', async () => {
      if (state.connectionMode === 'live') {
        const reply = await api.setProjectAgents(projectId, assignments);
        setDetails((current) => ({ ...current, [projectId]: { ...(current[projectId] ?? EMPTY_DETAIL), agents: reply.agents ?? [] } }));
        return reply.agents ?? [];
      }
      const now = isoNow();
      const rows = assignments.map((assignment) => ({
        project_id: projectId,
        agent_id: assignment.agent_id,
        role_in_project: assignment.role_in_project,
        is_primary: assignment.is_primary,
        created_at: now,
        updated_at: now,
      }));
      setDemoAssignments((current) => ({ ...current, [projectId]: rows }));
      setProjects((current) => current.map((project) => project.id === projectId ? { ...project, agent_count: rows.length, updated_at: now } : project));
      return rows;
    });
    return result !== null;
  }, [runMutation, state.connectionMode]);

  const removeProjectAgent = useCallback(async (projectId: string, agentId: string): Promise<boolean> => {
    const result = await runMutation(`project:${projectId}:agents`, 'Agent removed from project.', async () => {
      if (state.connectionMode === 'live') {
        await api.removeProjectAgent(projectId, agentId);
        setDetails((current) => ({
          ...current,
          [projectId]: {
            ...(current[projectId] ?? EMPTY_DETAIL),
            agents: (current[projectId]?.agents ?? []).filter((assignment) => assignment.agent_id !== agentId),
          },
        }));
      } else {
        setDemoAssignments((current) => ({
          ...current,
          [projectId]: (current[projectId] ?? []).filter((assignment) => assignment.agent_id !== agentId),
        }));
      }
      return true;
    });
    return result === true;
  }, [runMutation, state.connectionMode]);

  const deleteProject = useCallback(async (projectId: string): Promise<boolean> => {
    const result = await runMutation(`project:${projectId}:delete`, 'Project deleted.', async () => {
      if (state.connectionMode === 'live') await api.deleteProject(projectId);
      setProjects((current) => current.filter((project) => project.id !== projectId));
      setDetails((current) => {
        const next = { ...current };
        delete next[projectId];
        return next;
      });
      setDemoAssignments((current) => {
        const next = { ...current };
        delete next[projectId];
        return next;
      });
      return true;
    });
    return result === true;
  }, [runMutation, state.connectionMode]);

  return {
    projects,
    detailFor,
    loading,
    error,
    unsupported,
    busy,
    reload: load,
    createProject,
    updateProject,
    saveProjectAgents,
    removeProjectAgent,
    deleteProject,
  };
}
