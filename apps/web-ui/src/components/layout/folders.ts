import { pathSegments } from '../../lib/wire';
import type { Agent } from '../../types/protocol';

export interface FolderNode {
  id: string;
  name: string;
  agentIds: string[];
  children: FolderNode[];
}

/**
 * Live folders come from real workspace paths, three levels deep:
 * parent directory → workspace folder → the droplets working there.
 */
export function deriveWorkspaceFolders(agents: Agent[]): FolderNode[] {
  const parents = new Map<string, FolderNode>();
  for (const agent of agents) {
    if (agent.hidden_at) continue;
    const parts = pathSegments(agent.workspace_path);
    const leaf = parts[parts.length - 1] ?? 'no workspace';
    const parentName = parts[parts.length - 2] ?? '/';
    const parentId = parts.slice(0, -1).join('/') || '/';
    let parent = parents.get(parentId);
    if (!parent) {
      parent = { id: `dir:${parentId}`, name: parentName, agentIds: [], children: [] };
      parents.set(parentId, parent);
    }
    const leafId = `ws:${parts.join('/') || agent.id}`;
    let workspace = parent.children.find((child) => child.id === leafId);
    if (!workspace) {
      workspace = { id: leafId, name: leaf, agentIds: [], children: [] };
      parent.children.push(workspace);
    }
    workspace.agentIds.push(agent.id);
  }
  return Array.from(parents.values()).sort((a, b) => a.name.localeCompare(b.name));
}
