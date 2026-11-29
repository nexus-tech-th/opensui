import { pathSegments } from '../../lib/wire';
import type { Agent } from '../../types/protocol';

export interface FolderNode {
  id: string;
  name: string;
  agentIds: string[];
  children: FolderNode[];
}

export interface FlatFolder {
  node: FolderNode;
  depth: number;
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
export function deriveWorkspaceFolders(agents: Agent[]): FolderNode[] {
  const roots: FolderNode[] = [];
  for (const agent of agents) {
    if (agent.hidden_at) continue;
    const parts = pathSegments(agent.workspace_path);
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

    leaf?.agentIds.push(agent.id);
  }
  return sortFolderTree(roots);
}

export function flattenFolders(nodes: FolderNode[], depth = 0): FlatFolder[] {
  return nodes.flatMap((node) => [{ node, depth }, ...flattenFolders(node.children, depth + 1)]);
}

export function folderTreeDepth(nodes: FolderNode[]): number {
  if (nodes.length === 0) return 0;
  return Math.max(...nodes.map((node) => 1 + folderTreeDepth(node.children)));
}

export function findFolderForAgent(nodes: FolderNode[], agentId: string): FolderNode | null {
  for (const node of nodes) {
    if (node.agentIds.includes(agentId)) return node;
    const child = findFolderForAgent(node.children, agentId);
    if (child) return child;
  }
  return null;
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
