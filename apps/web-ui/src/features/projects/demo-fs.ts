import { ApiError } from '../../lib/api';
import type {
  BrowseDirRequest,
  BrowseDirResponse,
  DirEntryInfo,
  DiscoverProjectsResponse,
  MakeDirRequest,
  MakeDirResponse,
  ProjectSummary,
} from '../../types/protocol';

const HOME = '/home/demo';
const HOST = 'demo-workstation';

interface DemoDirectory {
  entries: DirEntryInfo[];
  gitBranch?: string | null;
  permissionDenied?: boolean;
}

type DemoTree = Record<string, DemoDirectory>;

function entry(name: string, path: string, options: Partial<Omit<DirEntryInfo, 'name' | 'path'>> = {}): DirEntryInfo {
  return {
    name,
    path,
    is_git_repo: options.is_git_repo ?? false,
    git_branch: options.git_branch ?? null,
    is_symlink: options.is_symlink ?? false,
    hidden: options.hidden ?? name.startsWith('.'),
  };
}

function initialTree(): DemoTree {
  return {
    '/': {
      entries: [
        entry('home', '/home'),
        entry('workspace', '/workspace'),
      ],
    },
    '/home': {
      entries: [entry('demo', HOME)],
    },
    [HOME]: {
      entries: [
        entry('projects', `${HOME}/projects`),
        entry('Documents', `${HOME}/Documents`),
        entry('Downloads', `${HOME}/Downloads`),
        entry('.config', `${HOME}/.config`),
      ],
    },
    [`${HOME}/Documents`]: { entries: [], permissionDenied: true },
    [`${HOME}/Downloads`]: { entries: [entry('compressed-kit', `${HOME}/Downloads/compressed-kit`)] },
    [`${HOME}/Downloads/compressed-kit`]: { entries: [] },
    [`${HOME}/.config`]: { entries: [entry('opensui-demo', `${HOME}/.config/opensui-demo`)] },
    [`${HOME}/.config/opensui-demo`]: { entries: [] },
    [`${HOME}/projects`]: {
      entries: [
        entry('tea-shop', `${HOME}/projects/tea-shop`, { is_git_repo: true, git_branch: 'main' }),
        entry('open-cafe', `${HOME}/projects/open-cafe`, { is_git_repo: true, git_branch: 'develop' }),
        entry('plain-notes', `${HOME}/projects/plain-notes`),
        entry('.hidden-lab', `${HOME}/projects/.hidden-lab`, { is_git_repo: true, git_branch: 'experiment' }),
      ],
    },
    [`${HOME}/projects/tea-shop`]: {
      gitBranch: 'main',
      entries: [
        entry('web', `${HOME}/projects/tea-shop/web`),
        entry('server', `${HOME}/projects/tea-shop/server`),
      ],
    },
    [`${HOME}/projects/tea-shop/web`]: { entries: [] },
    [`${HOME}/projects/tea-shop/server`]: { entries: [] },
    [`${HOME}/projects/open-cafe`]: {
      gitBranch: 'develop',
      entries: [entry('app', `${HOME}/projects/open-cafe/app`)],
    },
    [`${HOME}/projects/open-cafe/app`]: { entries: [] },
    [`${HOME}/projects/plain-notes`]: { entries: [] },
    [`${HOME}/projects/.hidden-lab`]: { gitBranch: 'experiment', entries: [] },
    '/workspace': {
      entries: [
        entry('opensui-mobile', '/workspace/opensui-mobile', { is_git_repo: true, git_branch: 'main' }),
        entry('opensui-ops', '/workspace/opensui-ops', { is_git_repo: true, git_branch: 'main' }),
      ],
    },
    '/workspace/opensui-mobile': {
      gitBranch: 'main',
      entries: [entry('app', '/workspace/opensui-mobile/app'), entry('docs', '/workspace/opensui-mobile/docs')],
    },
    '/workspace/opensui-mobile/app': { entries: [] },
    '/workspace/opensui-mobile/docs': { entries: [] },
    '/workspace/opensui-ops': { gitBranch: 'main', entries: [] },
  };
}

let tree = initialTree();

function apiError(message: string, status: number, code: string): ApiError {
  const error = new ApiError(message, status);
  error.code = code;
  return error;
}

function normalizePath(input: string | null | undefined): string {
  const trimmed = (input ?? '').trim();
  if (trimmed.includes('\0')) throw apiError('That path is not valid.', 400, 'invalid_path');
  let value = trimmed || HOME;
  if (value === '~') value = HOME;
  else if (value.startsWith('~/')) value = `${HOME}/${value.slice(2)}`;
  else if (value.startsWith('~')) throw apiError('OpenSUI can only browse your own home folder.', 400, 'invalid_path');
  if (!value.startsWith('/')) throw apiError('Use an absolute path, or start with ~ for your home folder.', 400, 'invalid_path');

  const parts: string[] = [];
  for (const part of value.split('/')) {
    if (!part || part === '.') continue;
    if (part === '..') parts.pop();
    else parts.push(part);
  }
  return `/${parts.join('/')}`;
}

function parentOf(path: string): string | null {
  if (path === '/') return null;
  const index = path.lastIndexOf('/');
  return index <= 0 ? '/' : path.slice(0, index);
}

function displayPath(path: string): string {
  if (path === HOME) return '~';
  if (path.startsWith(`${HOME}/`)) return `~/${path.slice(HOME.length + 1)}`;
  return path;
}

function isRepo(node: DemoDirectory | undefined): boolean {
  return node !== undefined && Object.prototype.hasOwnProperty.call(node, 'gitBranch');
}

function sorted(entries: DirEntryInfo[]): DirEntryInfo[] {
  return [...entries].sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' }));
}

export async function demoBrowseDir(request: BrowseDirRequest = {}): Promise<BrowseDirResponse> {
  const path = normalizePath(request.path);
  const directory = tree[path];
  if (!directory) throw apiError("That folder doesn't exist on this computer.", 404, 'folder_not_found');
  if (directory.permissionDenied) throw apiError("OpenSUI can't open that folder (permission denied).", 403, 'permission_denied');
  const visible = sorted(directory.entries.filter((item) => request.show_hidden || !item.hidden));
  return {
    path,
    display_path: displayPath(path),
    parent: parentOf(path),
    home: HOME,
    roots: ['/'],
    host_label: HOST,
    is_git_repo: isRepo(directory),
    git_branch: directory.gitBranch ?? null,
    entries: visible.slice(0, 2_000),
    truncated: visible.length > 2_000,
  };
}

const DEMO_ACTIVITY: Record<string, string | null> = {
  '/workspace/opensui-mobile': new Date(Date.now() - 2 * 86_400_000).toISOString(),
  '/workspace/opensui-ops': new Date(Date.now() - 5 * 86_400_000).toISOString(),
  [`${HOME}/projects/tea-shop`]: new Date(Date.now() - 3_600_000).toISOString(),
  [`${HOME}/projects/open-cafe`]: new Date(Date.now() - 9 * 86_400_000).toISOString(),
  [`${HOME}/projects/.hidden-lab`]: null,
};

function normalizeExistingPath(path: string): string {
  return path.replace(/[\\/]+$/, '') || '/';
}

export async function demoDiscoverProjects(projects: ProjectSummary[] = []): Promise<DiscoverProjectsResponse> {
  const activeByPath = new Map(
    projects
      .filter((project) => !project.archived_at && project.repo_path.trim())
      .map((project) => [normalizeExistingPath(project.repo_path), project.id]),
  );
  const candidates = Object.entries(tree)
    .filter(([path, directory]) => isRepo(directory) && !(path.split('/').filter(Boolean).pop() ?? '').startsWith('.'))
    .map(([path, directory]) => ({
      name: path.split('/').filter(Boolean).pop() ?? path,
      path,
      display_path: displayPath(path),
      git_branch: directory.gitBranch ?? null,
      last_activity_at: DEMO_ACTIVITY[path] ?? null,
      existing_project_id: activeByPath.get(normalizeExistingPath(path)) ?? null,
    }))
    .sort((a, b) => (b.last_activity_at ?? '').localeCompare(a.last_activity_at ?? '') || a.name.localeCompare(b.name));
  return {
    host_label: HOST,
    roots_scanned: ['~', '/workspace'],
    candidates,
    truncated: false,
  };
}

export async function demoMakeDir(request: MakeDirRequest): Promise<MakeDirResponse> {
  const parent = normalizePath(request.parent);
  const parentDirectory = tree[parent];
  if (!parentDirectory) throw apiError("That folder doesn't exist on this computer.", 404, 'folder_not_found');
  if (parentDirectory.permissionDenied) throw apiError("OpenSUI can't open that folder (permission denied).", 403, 'permission_denied');
  if (parent === '/') throw apiError("OpenSUI can't create project folders at the filesystem root here.", 400, 'protected_path');
  const name = request.name.trim().replace(/\s+/g, ' ');
  if (!name || name === '.' || name === '..' || /[\\/\0]/.test(name)) {
    throw apiError('Use a simple folder name without slashes.', 400, 'invalid_name');
  }
  const path = parent === '/' ? `/${name}` : `${parent}/${name}`;
  if (tree[path] || parentDirectory.entries.some((item) => item.name.toLowerCase() === name.toLowerCase())) {
    throw apiError('A folder with that name already exists.', 409, 'already_exists');
  }
  const created = entry(name, path);
  parentDirectory.entries.push(created);
  tree[path] = { entries: [] };
  return { path };
}

/** Test-only reset for the mutable offline demo filesystem. */
export function resetDemoFilesystem(): void {
  tree = initialTree();
}
