import { useMemo } from 'react';
import { api } from '../../lib/api';
import { useWorkspace } from '../../state/workspace';
import type { BrowseDirRequest, BrowseDirResponse, DiscoverProjectsResponse, MakeDirRequest, MakeDirResponse } from '../../types/protocol';
import { demoBrowseDir, demoDiscoverProjects, demoMakeDir } from './demo-fs';

export interface FsOperations {
  browseDir: (request?: BrowseDirRequest) => Promise<BrowseDirResponse>;
  discoverProjects: () => Promise<DiscoverProjectsResponse>;
  makeDirectory: (request: MakeDirRequest) => Promise<MakeDirResponse>;
}

/** One filesystem operations seam: a live daemon when connected, the canned tree in demo mode. */
export function useFsOperations(): FsOperations {
  const { state } = useWorkspace();
  const live = state.connectionMode === 'live';
  const projects = state.projects;
  return useMemo<FsOperations>(() => {
    if (live) {
      return {
        browseDir: (request = {}) => api.browseDir(request),
        discoverProjects: () => api.discoverProjects(),
        makeDirectory: (request) => api.makeDirectory(request),
      };
    }
    return {
      browseDir: (request = {}) => demoBrowseDir(request),
      discoverProjects: () => demoDiscoverProjects(projects),
      makeDirectory: (request) => demoMakeDir(request),
    };
  }, [live, projects]);
}
