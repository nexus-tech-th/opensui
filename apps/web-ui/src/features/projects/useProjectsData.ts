import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createDemoExternalChatGroups, createDemoProjectAssignments } from '../../lib/demo-data';
import { api } from '../../lib/api';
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

function normalizeDetail(detail?: Partial<ProjectDetailState>): ProjectDetailState {
  return {
    agents: detail?.agents ?? [],
    bound_groups: detail?.bound_groups ?? [],
    threads: detail?.threads ?? [],
    error: detail?.error ?? null,
  };
}

/**
 * Project summaries are owned by the workspace shell so the Projects page, sidebar and Studio all
 * see the same list. This hook adds the detail panel data and project mutations on top of that list.
 */
export function useProjectsData() {
  const workspace = useWorkspace();
  const { state, notify, retryPanel } = workspace;
  const projects = state.projects;
  const [details, setDetails] = useState<Record<string, ProjectDetailState>>({});
  const [demoAssignments, setDemoAssignments] = useState<Record<string, ProjectAgentAssignment[]>>(() => createDemoProjectAssignments());
  const [detailsLoading, setDetailsLoading] = useState(false);
  const [busy, setBusy] = useState<Record<string, boolean>>({});
  const busyRef = useRef(new Set<string>());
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

  const loadDetails = useCallback(async () => {
    if (state.connectionMode !== 'live') return;
    setDetailsLoading(true);
    try {
      const entries = await Promise.all(projects.map(async (project) => {
        try {
          const detail = await api.getProject(project.id);
          return [project.id, normalizeDetail(detail)] as const;
        } catch (detailError) {
          return [project.id, normalizeDetail({ error: describe(detailError) })] as const;
        }
      }));
      if (mountedRef.current) setDetails(Object.fromEntries(entries));
    } finally {
      if (mountedRef.current) setDetailsLoading(false);
    }
  }, [projects, state.connectionMode]);

  useEffect(() => {
    void loadDetails();
  }, [loadDetails]);

  const load = useCallback(async () => {
    const loaded = await retryPanel('projects');
    if (loaded) await loadDetails();
    return loaded;
  }, [loadDetails, retryPanel]);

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
    runMutation('create-project', `Project “${input.name}” created.`, () => workspace.createProject(input)),
    [runMutation, workspace]);

  const updateProject = useCallback(async (projectId: string, input: UpdateProjectRequest): Promise<ProjectSummary | null> =>
    runMutation(`project:${projectId}:update`, 'Project routing saved.', async () => {
      if (state.connectionMode === 'live') {
        const reply = await api.updateProject(projectId, input);
        workspace.upsertProject(reply.project);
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
      workspace.upsertProject(updated);
      return updated;
    }), [projects, runMutation, state.connectionMode, workspace]);

  const saveProjectAgents = useCallback(async (projectId: string, assignments: ProjectAgentAssignmentInput[]): Promise<boolean> => {
    const result = await runMutation(`project:${projectId}:agents`, 'Project team roster saved.', async () => {
      if (state.connectionMode === 'live') {
        const reply = await api.setProjectAgents(projectId, assignments);
        setDetails((current) => ({ ...current, [projectId]: { ...(current[projectId] ?? EMPTY_DETAIL), agents: reply.agents ?? [] } }));
        const existing = projects.find((project) => project.id === projectId);
        if (existing) workspace.upsertProject({ ...existing, agent_count: (reply.agents ?? []).length, updated_at: isoNow() });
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
      const existing = projects.find((project) => project.id === projectId);
      if (existing) workspace.upsertProject({ ...existing, agent_count: rows.length, updated_at: now });
      return rows;
    });
    return result !== null;
  }, [projects, runMutation, state.connectionMode, workspace]);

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
      const existing = projects.find((project) => project.id === projectId);
      if (existing) {
        const count = Math.max(0, (existing.agent_count ?? 0) - 1);
        workspace.upsertProject({ ...existing, agent_count: count, updated_at: isoNow() });
      }
      return true;
    });
    return result === true;
  }, [projects, runMutation, state.connectionMode, workspace]);

  const deleteProject = useCallback(async (projectId: string): Promise<boolean> => {
    const result = await runMutation(`project:${projectId}:delete`, 'Project deleted.', async () => {
      if (state.connectionMode === 'live') await api.deleteProject(projectId);
      workspace.removeProject(projectId);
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
  }, [runMutation, state.connectionMode, workspace]);

  return {
    projects,
    detailFor,
    loading: Boolean(state.retryingPanels.projects) || detailsLoading,
    error: state.panelErrors.projects ?? null,
    unsupported: state.projectsUnsupported,
    busy,
    reload: load,
    createProject,
    updateProject,
    saveProjectAgents,
    removeProjectAgent,
    deleteProject,
  };
}
