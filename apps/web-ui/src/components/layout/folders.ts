import { pathSegments } from '../../lib/wire';
import type { Agent, ProjectSummary } from '../../types/protocol';

export interface FolderNode {
  id: string;
  name: string;
  agentIds: string[];
  children: FolderNode[];
  /** Viewer-created organisational folder, rather than a folder derived from a workspace path. */
  custom?: boolean;
  /** Team project whose canonical repository folder is this workspace leaf. */
  project?: { id: string; name: string; path: string };
}

export interface FlatFolder {
  node: FolderNode;
  depth: number;
  /** Folder names from the root down to this folder, used when sibling names are not unique. */
  path: string[];
}

export interface CustomFolder {
  id: string;
  name: string;
  parentId: string | null;
}

function sortFolderTree(nodes: FolderNode[]): FolderNode[] {
  nodes.sort((a, b) => a.name.localeCompare(b.name));
  nodes.forEach((node) => sortFolderTree(node.children));
  return nodes;
}

function folderChain(parts: string[]): string[] {
  if (parts.length === 0) return ['no workspace'];
  // The leaf is the workspace itself; up to two parents above it make the three folder levels.
  return parts.slice(-3);
}

/**
 * Live folders come from real workspace paths, at most three levels deep:
 * grandparent directory → parent directory → workspace folder → the droplets working there.
 * Shorter paths simply produce a shallower tree.
 */
function insertWorkspacePath(roots: FolderNode[], rawPath: string): { leaf: FolderNode | null; parts: string[] } {
  const parts = pathSegments(rawPath);
  const chain = folderChain(parts);
  const prefix = parts.slice(0, Math.max(0, parts.length - chain.length));
  let siblings = roots;
  let leaf: FolderNode | null = null;

  for (let index = 0; index < chain.length; index += 1) {
    const name = chain[index];
    const consumed = [...prefix, ...chain.slice(0, index + 1)].join('/');
    const leafFolder = index === chain.length - 1;
    const id = `${leafFolder ? 'ws' : 'dir'}:${consumed || name}`;
    let node = siblings.find((item) => item.id === id);
    if (!node) {
      node = { id, name, agentIds: [], children: [] };
      siblings.push(node);
    }
    if (leafFolder) leaf = node;
    siblings = node.children;
  }
  return { leaf, parts };
}

function sameWorkspacePath(left: string, right: string): boolean {
  return left.replace(/[\/]+$/, '') === right.replace(/[\/]+$/, '');
}

function attachProject(roots: FolderNode[], project: ProjectSummary): void {
  const repoPath = project.repo_path.trim();
  if (!repoPath || project.archived_at) return;
  const { leaf } = insertWorkspacePath(roots, repoPath);
  if (!leaf) return;
  leaf.project = { id: project.id, name: project.name, path: repoPath.replace(/[\/]+$/, '') || repoPath };
  leaf.name = project.name;
}

/** Add project names and metadata to a folder tree whose workspace ids came from deriveWorkspaceFolders. */
export function annotateProjectFolders(nodes: FolderNode[], projects: ProjectSummary[]): FolderNode[] {
  const cloned = nodes.map((node) => ({
    ...node,
    agentIds: [...node.agentIds],
    children: annotateProjectFolders(node.children, projects),
  }));
  for (const project of projects) {
    const repoPath = project.repo_path.trim();
    if (!repoPath || project.archived_at) continue;
    const parts = pathSegments(repoPath);
    const leafId = `ws:${parts.join('/')}`;
    const leaf = findFolderById(cloned, leafId);
    if (leaf && sameWorkspacePath(parts.join('/'), pathSegments(leaf.project?.path ?? repoPath).join('/'))) {
      leaf.project = { id: project.id, name: project.name, path: repoPath.replace(/[\/]+$/, '') || repoPath };
      leaf.name = project.name;
    }
  }
  return sortFolderTree(cloned);
}

/**
 * Live folders come from real workspace paths, at most three levels deep:
 * grandparent directory → parent directory → workspace folder → the droplets working there.
 * Projects with repository paths join the same leaf nodes even before any droplet works there.
 */
export function deriveWorkspaceFolders(agents: Agent[], projects: ProjectSummary[] = []): FolderNode[] {
  const roots: FolderNode[] = [];
  for (const agent of agents) {
    if (agent.hidden_at) continue;
    const { leaf } = insertWorkspacePath(roots, agent.workspace_path);
    leaf?.agentIds.push(agent.id);
  }
  for (const project of projects) attachProject(roots, project);
  return sortFolderTree(roots);
}

function flattenInto(nodes: FolderNode[], depth: number, parentPath: string[], output: FlatFolder[]): FlatFolder[] {
  for (const node of nodes) {
    const path = [...parentPath, node.name];
    output.push({ node, depth, path });
    flattenInto(node.children, depth + 1, path, output);
  }
  return output;
}

export function flattenFolders(nodes: FolderNode[]): FlatFolder[] {
  return flattenInto(nodes, 0, [], []);
}

export function folderTreeDepth(nodes: FolderNode[]): number {
  if (nodes.length === 0) return 0;
  return Math.max(...nodes.map((node) => 1 + folderTreeDepth(node.children)));
}

export function findFolderById(nodes: FolderNode[], folderId: string): FolderNode | null {
  for (const node of nodes) {
    if (node.id === folderId) return node;
    const child = findFolderById(node.children, folderId);
    if (child) return child;
  }
  return null;
}

export function folderDepth(nodes: FolderNode[], folderId: string): number | null {
  return flattenFolders(nodes).find(({ node }) => node.id === folderId)?.depth ?? null;
}

export function findFolderForAgent(nodes: FolderNode[], agentId: string): FolderNode | null {
  for (const node of nodes) {
    if (node.agentIds.includes(agentId)) return node;
    const child = findFolderForAgent(node.children, agentId);
    if (child) return child;
  }
  return null;
}

function cloneWithRenames(nodes: FolderNode[], renamedFolders: Record<string, string>): FolderNode[] {
  return nodes.map((node) => ({
    ...node,
    name: renamedFolders[node.id]?.trim() || node.name,
    agentIds: [...node.agentIds],
    project: node.project ? { ...node.project } : undefined,
    children: cloneWithRenames(node.children, renamedFolders),
  }));
}

function indexFolderTree(nodes: FolderNode[], byId: Map<string, FolderNode>, depths: Map<string, number>, depth = 0): void {
  for (const node of nodes) {
    byId.set(node.id, node);
    depths.set(node.id, depth);
    indexFolderTree(node.children, byId, depths, depth + 1);
  }
}

/**
 * Apply viewer-owned organisational folders and display-name overrides without mutating the
 * workspace-derived tree. Invalid or cyclic persisted customisation is ignored rather than
 * allowed to break the roster; custom folders may occupy root, level two, or level three only.
 */
export function applyFolderCustomization(
  nodes: FolderNode[],
  customFolders: CustomFolder[],
  renamedFolders: Record<string, string> = {},
): FolderNode[] {
  const roots = cloneWithRenames(nodes, renamedFolders);
  const byId = new Map<string, FolderNode>();
  const depths = new Map<string, number>();
  indexFolderTree(roots, byId, depths);

  const pending: CustomFolder[] = [];
  const pendingIds = new Set<string>();
  for (const folder of customFolders) {
    if (!folder.id.trim() || !folder.name.trim() || byId.has(folder.id) || pendingIds.has(folder.id)) continue;
    pendingIds.add(folder.id);
    pending.push({ id: folder.id, name: folder.name.trim(), parentId: folder.parentId });
  }

  let progressed = true;
  while (pending.length > 0 && progressed) {
    progressed = false;
    for (let index = 0; index < pending.length; index += 1) {
      const folder = pending[index];
      if (byId.has(folder.id)) {
        pending.splice(index, 1);
        index -= 1;
        progressed = true;
        continue;
      }

      const parent = folder.parentId ? byId.get(folder.parentId) : undefined;
      if (folder.parentId && !parent) continue;
      const parentDepth = parent ? depths.get(parent.id) ?? 0 : -1;
      if (parentDepth >= 2) {
        // A stale preference must never create a fourth nesting level.
        pending.splice(index, 1);
        index -= 1;
        progressed = true;
        continue;
      }

      const depth = parentDepth + 1;
      const node: FolderNode = { id: folder.id, name: folder.name, agentIds: [], children: [], custom: true };
      if (parent) parent.children.push(node);
      else roots.push(node);
      byId.set(node.id, node);
      depths.set(node.id, depth);
      pending.splice(index, 1);
      index -= 1;
      progressed = true;
    }
  }

  return sortFolderTree(roots);
}

function cloneWithoutAgent(nodes: FolderNode[], agentId: string): { nodes: FolderNode[]; existed: boolean } {
  let existed = false;
  const cloned = nodes.map((node) => {
    if (node.agentIds.includes(agentId)) existed = true;
    const children = cloneWithoutAgent(node.children, agentId);
    if (children.existed) existed = true;
    return {
      ...node,
      agentIds: node.agentIds.filter((id) => id !== agentId),
      children: children.nodes,
    };
  });
  return { nodes: cloned, existed };
}

function addAgentToFolder(nodes: FolderNode[], folderId: string, agentId: string): boolean {
  for (const node of nodes) {
    if (node.id === folderId) {
      if (!node.agentIds.includes(agentId)) node.agentIds.push(agentId);
      return true;
    }
    if (addAgentToFolder(node.children, folderId, agentId)) return true;
  }
  return false;
}

/** Move one droplet between folder nodes without mutating the input tree. Unknown moves are a no-op. */
export function moveAgentToFolder(nodes: FolderNode[], agentId: string, folderId: string): FolderNode[] {
  const { nodes: without, existed } = cloneWithoutAgent(nodes, agentId);
  if (!existed) return nodes;
  return addAgentToFolder(without, folderId, agentId) ? without : nodes;
}
