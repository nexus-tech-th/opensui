import { useMemo, useRef } from 'react';
import { api, ApiError } from '../../lib/api';
import { useWorkspace } from '../../state/workspace';
import type { BrowseDirRequest, BrowseDirResponse, DiscoverProjectsResponse, MakeDirRequest, MakeDirResponse } from '../../types/protocol';
import { demoBrowseDir, demoDiscoverProjects, demoMakeDir } from './demo-fs';

export interface FsOperations {
  browseDir: (request?: BrowseDirRequest) => Promise<BrowseDirResponse>;
  discoverProjects: () => Promise<DiscoverProjectsResponse>;
  makeDirectory: (request: MakeDirRequest) => Promise<MakeDirResponse>;
}

export function isFolderBrowsingUnsupported(error: unknown): boolean {
  return error instanceof ApiError && (error.status === 405 || (error.status === 404 && error.code !== 'folder_not_found'));
}

export function describeFsError(error: unknown): string {
  return error instanceof Error && error.message ? error.message : 'Folder browsing failed.';
}

/** One filesystem operations seam: a live daemon when connected, the canned tree in demo mode. */
export function useFsOperations(): FsOperations {
  const { state } = useWorkspace();
  const live = state.connectionMode === 'live';
  const projectsRef = useRef(state.projects);
  projectsRef.current = state.projects;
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
      discoverProjects: () => demoDiscoverProjects(projectsRef.current),
      makeDirectory: (request) => demoMakeDir(request),
    };
  }, [live]);
}
