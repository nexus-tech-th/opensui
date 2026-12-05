import { useCallback } from 'react';
import { useWorkspace } from '../../state/workspace';

/** Shared project summaries loaded once by the workspace shell. */
export function useProjectsList(enabled = true) {
  const { state, retryPanel } = useWorkspace();
  const reload = useCallback(async () => enabled ? retryPanel('projects') : false, [enabled, retryPanel]);
  return {
    projects: enabled ? state.projects : [],
    loading: Boolean(state.retryingPanels.projects),
    unsupported: state.projectsUnsupported,
    reload,
  };
}
