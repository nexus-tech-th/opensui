import { useMemo, useState, type DragEvent, type FormEvent, type KeyboardEvent } from 'react';
import { ChevronDown, ChevronRight, Folder, FolderInput, FolderOpen, FolderPlus, GripVertical, Pencil, Pin, PinOff, Plus } from 'lucide-react';
import { cx, statusLabel, uid } from '../../lib/utils';
import { effectivePinnedIds, useWorkspace } from '../../state/workspace';
import type { Agent } from '../../types/protocol';
import { DropletView } from '../sui-droplet-3d';
import { StatusDot } from '../ui/primitives';
import {
  applyFolderCustomization,
  findFolderForAgent,
  flattenFolders,
  folderDepth,
  moveAgentToFolder,
  type CustomFolder,
  type FlatFolder,
  type FolderNode,
} from './folders';

const FOLDER_OVERRIDES_KEY = 'opensui.folderAssignments';
const CUSTOM_FOLDERS_KEY = 'opensui.customFolders';
const FOLDER_NAMES_KEY = 'opensui.folderNames';
const FOLDER_OPEN_KEY = 'opensui.folderOpen';
export const FOLDER_DRAG_MIME = 'application/x-opensui-agent-id';

function readJson(key: string): unknown {
  try {
    return JSON.parse(window.localStorage.getItem(key) ?? 'null');
  } catch {
    return null;
  }
}

function writeJson(key: string, value: unknown): void {
  try {
    window.localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Folder arrangement is a convenience preference; a full or unavailable store must not break the roster.
  }
}

function readStringMap(key: string): Record<string, string> {
  const parsed = readJson(key);
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return {};
  return Object.fromEntries(
    Object.entries(parsed).filter((entry): entry is [string, string] =>
      typeof entry[0] === 'string' && typeof entry[1] === 'string' && entry[0].length <= 160 && entry[1].length <= 160,
    ),
  );
}

function readFolderOverrides(): Record<string, string> {
  return readStringMap(FOLDER_OVERRIDES_KEY);
}

function readFolderNames(): Record<string, string> {
  return readStringMap(FOLDER_NAMES_KEY);
}

function readOpenFolders(): Record<string, boolean> {
  const parsed = readJson(FOLDER_OPEN_KEY);
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return {};
  return Object.fromEntries(Object.entries(parsed).filter((entry): entry is [string, boolean] => typeof entry[0] === 'string' && typeof entry[1] === 'boolean'));
}

function readCustomFolders(): CustomFolder[] {
  const parsed = readJson(CUSTOM_FOLDERS_KEY);
  if (!Array.isArray(parsed)) return [];
  return parsed
    .filter((item): item is CustomFolder =>
      typeof item === 'object'
      && item !== null
      && typeof (item as CustomFolder).id === 'string'
      && typeof (item as CustomFolder).name === 'string'
      && ((item as CustomFolder).parentId === null || typeof (item as CustomFolder).parentId === 'string')
      && (item as CustomFolder).id.length <= 160
      && (item as CustomFolder).name.trim().length > 0
      && (item as CustomFolder).name.length <= 80,
    )
    .slice(0, 100)
    .map((item) => ({ id: item.id, name: item.name.trim(), parentId: item.parentId }));
}

type FolderEditorState =
  | { mode: 'create'; parentId: string | null; depth: number }
  | { mode: 'rename'; folderId: string; depth: number };

interface FolderTreeInteractions {
  dragAgentId: string | null;
  dropFolderId: string | null;
  moveOpenAgentId: string | null;
  options: FlatFolder[];
  editor: FolderEditorState | null;
  editorName: string;
  onEditorNameChange: (name: string) => void;
  onEditorSubmit: () => void;
  onEditorCancel: () => void;
  onCreateFolder: (parentId: string | null) => void;
  onRenameFolder: (node: FolderNode, depth: number) => void;
  onDragStart: (agentId: string, event: DragEvent<HTMLElement>) => void;
  onDragEnd: () => void;
  onFolderDragOver: (folderId: string, event: DragEvent<HTMLElement>) => void;
  onFolderDragLeave: (event: DragEvent<HTMLElement>) => void;
  onFolderDrop: (folderId: string, event: DragEvent<HTMLElement>) => void;
  onMoveOpen: (agentId: string | null) => void;
  onMoveAgent: (agentId: string, folderId: string) => void;
}

function compactStatus(agent: Agent): string {
  switch (agent.status) {
    case 'WAITING_FOR_CHILDREN':
      return 'Waiting on children';
    case 'RATE_LIMIT_WAITING':
      return 'Rate limited';
    case 'ROUTINE_CHECKING':
      return 'Checking';
    case 'SELF_HEALING':
      return 'Healing';
    case 'FAILOVER_SWITCHING':
      return 'Failover';
    case 'HUMAN_TAKEOVER':
      return 'Human control';
    default:
      return statusLabel(agent.status);
  }
}

function FolderEditorForm({ editor, name, onNameChange, onSubmit, onCancel }: {
  editor: FolderEditorState;
  name: string;
  onNameChange: (name: string) => void;
  onSubmit: () => void;
  onCancel: () => void;
}) {
  const create = editor.mode === 'create';
  const label = create ? 'Folder name' : 'Rename folder';
  const submit = (event: FormEvent) => {
    event.preventDefault();
    onSubmit();
  };
  const escape = (event: KeyboardEvent<HTMLFormElement>) => {
    if (event.key !== 'Escape') return;
    event.stopPropagation();
    onCancel();
  };
  return (
    <form onSubmit={submit} onKeyDown={escape} className="mx-1 mt-1 mb-1.5 rounded-[10px] border border-accent-line bg-surface p-2 shadow-sm" style={{ marginLeft: `${editor.depth * 12 + 8}px` }}>
      <label className="field-label text-[11.5px]">
        {label}
        <input
          autoFocus
          value={name}
          onChange={(event) => onNameChange(event.target.value)}
          maxLength={64}
          required
          placeholder="Release crew"
          className="field h-9 text-xs"
        />
      </label>
      {create && <p className="hint mt-1.5">Groups droplets in the sidebar. Doesn't touch your files.</p>}
      <div className="mt-2 flex gap-1.5">
        <button type="submit" disabled={!name.trim()} className="cute-button h-8 px-2.5 text-xs max-md:min-h-11">
          {create ? 'Create group' : 'Save name'}
        </button>
        <button type="button" onClick={onCancel} className="outline-button h-8 px-2.5 text-xs max-md:min-h-11">Cancel</button>
      </div>
    </form>
  );
}

function FolderAgentRow({ agent, depth, folderId, interactions, providerLabel }: { agent: Agent; depth: number; folderId: string; interactions: FolderTreeInteractions; providerLabel: (provider: string) => string }) {
  const { state, selectAgent, togglePin } = useWorkspace();
  const open = interactions.moveOpenAgentId === agent.id;
  const pinned = effectivePinnedIds(state).includes(agent.id);
  const selected = state.selectedAgentId === agent.id && state.activeView === 'home';
  const status = compactStatus(agent);
  return (
    <div
      draggable
      onDragStart={(event) => interactions.onDragStart(agent.id, event)}
      onDragEnd={interactions.onDragEnd}
      data-drag-agent={agent.id}
      data-agent-row={agent.id}
      className={cx('group rounded-[10px] transition-colors', interactions.dragAgentId === agent.id && 'opacity-55')}
    >
      <div className="flex items-center pr-1" style={{ paddingLeft: `${depth * 12 + 20}px` }}>
        <span className="mr-0.5 grid size-4 shrink-0 cursor-grab place-items-center text-ink-3 opacity-0 transition-opacity group-focus-within:opacity-100 group-hover:opacity-100 max-md:opacity-70" title={`Drag ${agent.name} to another folder`} aria-hidden>
          <GripVertical className="size-3.5" />
        </span>
        <button
          type="button"
          onClick={() => selectAgent(agent.id)}
          aria-current={selected ? 'true' : undefined}
          className={cx(
            'flex min-h-9 min-w-0 flex-1 items-center gap-2 rounded-[9px] px-1 py-0.5 text-left transition-colors max-md:min-h-11',
            selected ? 'bg-accent-soft text-ink' : 'text-ink-2 hover:bg-hover',
          )}
          title={`Open ${agent.name} — ${agent.role_title} — ${providerLabel(agent.primary_provider)} — ${statusLabel(agent.status)}`}
        >
          <span className="relative block size-6 shrink-0" aria-hidden>
            <DropletView size="sm" config={agent.droplet_config} status={agent.status} className="absolute inset-0" label="" />
          </span>
          <span className="min-w-0 flex-1">
            <span className="block truncate text-[12.5px] leading-tight font-medium text-ink" title={agent.name}>{agent.name}</span>
            <span className="mt-0.5 flex min-w-0 items-center gap-1 text-[10.5px] leading-none text-ink-3">
              <StatusDot status={agent.status} />
              <span className="truncate">{status}</span>
            </span>
          </span>
        </button>
        <button
          type="button"
          onClick={() => togglePin(agent.id)}
          aria-label={`${pinned ? 'Unpin' : 'Pin'} ${agent.name}`}
          aria-pressed={pinned}
          title={`${pinned ? 'Unpin' : 'Pin'} ${agent.name}`}
          className="grid place-items-center rounded-full text-ink-3 transition-colors hover:bg-hover hover:text-ink size-6 shrink-0 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 focus-visible:opacity-100 max-md:size-11 max-md:opacity-100 pointer-coarse:size-11 pointer-coarse:opacity-100"
        >
          {pinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />}
        </button>
        <button
          type="button"
          onClick={() => interactions.onMoveOpen(open ? null : agent.id)}
          aria-label={`Move ${agent.name} to folder`}
          aria-expanded={open}
          title={`Move ${agent.name} to another folder`}
          className="grid place-items-center rounded-full text-ink-3 transition-colors hover:bg-hover hover:text-ink size-6 shrink-0 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 focus-visible:opacity-100 max-md:size-11 max-md:opacity-100 pointer-coarse:size-11 pointer-coarse:opacity-100"
        >
          <FolderInput className="size-3.5" />
        </button>
      </div>
      {open && (
        <div
          role="group"
          aria-label={`Move ${agent.name} to folder`}
          className="card mx-1 mt-1 mb-1.5 p-1"
          onKeyDown={(event) => {
            if (event.key === 'Escape') {
              event.stopPropagation();
              interactions.onMoveOpen(null);
            }
          }}
        >
          <div className="eyebrow px-1.5 py-1">Move to folder</div>
          <p className="hint px-1.5 pb-1">Keyboard-friendly placement; drag and drop works too.</p>
          {interactions.options.map(({ node: target, depth: targetDepth, path }) => {
            const current = target.id === folderId;
            const targetPath = path.join(' / ');
            return (
              <button
                key={target.id}
                type="button"
                disabled={current}
                onClick={() => interactions.onMoveAgent(agent.id, target.id)}
                className="ghost-button h-7 w-full justify-start pr-2 text-xs text-ink-2 disabled:opacity-45 max-md:min-h-11"
                style={{ paddingLeft: `${targetDepth * 12 + 6}px` }}
                title={targetPath}
              >
                <Folder className="size-3 shrink-0 text-ink-3" />
                <span className="truncate">{target.name}</span>
                {current && <span className="ml-auto text-[10px] text-ink-3">current</span>}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

function visibleAgentCountInFolder(node: FolderNode, knownAgentIds: ReadonlySet<string>): number {
  const own = node.agentIds.filter((id) => knownAgentIds.has(id)).length;
  return own + node.children.reduce((count, child) => count + visibleAgentCountInFolder(child, knownAgentIds), 0);
}

function folderHasVisibleContent(node: FolderNode, knownAgentIds: ReadonlySet<string>): boolean {
  return Boolean(node.custom || node.project)
    || node.agentIds.some((id) => knownAgentIds.has(id))
    || node.children.some((child) => folderHasVisibleContent(child, knownAgentIds));
}

function FolderNodeView({ node, depth, open, toggle, interactions, knownAgentIds, providerLabel }: {
  node: FolderNode;
  depth: number;
  open: Record<string, boolean>;
  toggle: (id: string, expanded: boolean) => void;
  interactions: FolderTreeInteractions;
  knownAgentIds: ReadonlySet<string>;
  providerLabel: (provider: string) => string;
}) {
  const { state, openStudio } = useWorkspace();
  // The first two levels start open, so the workspace leaf is visible while grandchildren stay tucked away.
  const expanded = open[node.id] ?? (depth < 2 || node.agentIds.length > 0 || Boolean(node.project));
  const visibleCount = visibleAgentCountInFolder(node, knownAgentIds);
  const agents = node.agentIds
    .map((id) => state.agents.find((agent) => agent.id === id && !agent.hidden_at))
    .filter((agent): agent is Agent => Boolean(agent));
  const Chevron = expanded ? ChevronDown : ChevronRight;
  const FolderGlyph = expanded ? FolderOpen : Folder;
  const canNest = depth < 2;
  const editingThis = interactions.editor?.mode === 'rename' && interactions.editor.folderId === node.id;
  const creatingChild = interactions.editor?.mode === 'create' && interactions.editor.parentId === node.id;

  if (!folderHasVisibleContent(node, knownAgentIds)) return null;

  return (
    <div
      className={cx('select-none rounded-[10px] transition-colors', interactions.dropFolderId === node.id && 'bg-accent-soft ring-1 ring-accent-line ring-inset')}
      data-folder-drop-target={node.id}
      onDragOver={(event) => interactions.onFolderDragOver(node.id, event)}
      onDragLeave={interactions.onFolderDragLeave}
      onDrop={(event) => interactions.onFolderDrop(node.id, event)}
    >
      <div className="group flex items-center pr-1" style={{ paddingLeft: `${depth * 12}px` }}>
        <button
          type="button"
          onClick={() => toggle(node.id, expanded)}
          aria-expanded={expanded}
          aria-label={`${expanded ? 'Collapse' : 'Expand'} folder ${node.name}, ${visibleCount} teammate${visibleCount === 1 ? '' : 's'}`}
          className="ghost-button h-8 min-w-0 flex-1 justify-start gap-1.5 pr-1.5 text-ink-2 max-md:min-h-11"
          title={node.project ? `${node.project.name} — ${node.project.path}` : node.name}
        >
          <Chevron className="size-3.5 shrink-0 text-ink-3" />
          <FolderGlyph className="size-3.5 shrink-0 text-ink-3" />
          <span className="truncate">{node.name}</span>
          {visibleCount > 0 && (
            <span className="ml-auto text-[10.5px] text-ink-3 tabular-nums" aria-hidden>
              {visibleCount}
            </span>
          )}
        </button>
        <span className="flex shrink-0 items-center opacity-0 transition-opacity group-focus-within:opacity-100 group-hover:opacity-100 max-md:opacity-100 pointer-coarse:opacity-100">
          {node.project && agents.length > 0 && (
            <button
              type="button"
              onClick={() => openStudio(null, { workspacePath: node.project?.path, projectId: node.project?.id })}
              aria-label={`Summon a droplet in project ${node.project.name}`}
              title="Summon a droplet here"
              className="grid place-items-center rounded-full text-ink-3 transition-colors hover:bg-hover hover:text-ink size-6 max-md:size-11 pointer-coarse:size-11"
            >
              <Plus className="size-3.5" />
            </button>
          )}
          <button
            type="button"
            onClick={() => interactions.onCreateFolder(node.id)}
            disabled={!canNest}
            aria-label={canNest ? `New folder inside ${node.name}` : `Folders can only nest three levels deep`}
            title={canNest ? `New folder inside ${node.name}` : 'Folders already use the deepest of three levels'}
            className="grid place-items-center rounded-full text-ink-3 transition-colors hover:bg-hover hover:text-ink size-6 max-md:size-11 pointer-coarse:size-11"
          >
            <FolderPlus className="size-3.5" />
          </button>
          <button
            type="button"
            onClick={() => interactions.onRenameFolder(node, depth)}
            aria-label={`Rename folder ${node.name}`}
            title={`Rename folder ${node.name}`}
            className="grid place-items-center rounded-full text-ink-3 transition-colors hover:bg-hover hover:text-ink size-6 max-md:size-11 pointer-coarse:size-11"
          >
            <Pencil className="size-3.5" />
          </button>
        </span>
      </div>
      {editingThis && interactions.editor && (
        <FolderEditorForm editor={interactions.editor} name={interactions.editorName} onNameChange={interactions.onEditorNameChange} onSubmit={interactions.onEditorSubmit} onCancel={interactions.onEditorCancel} />
      )}
      {expanded && (
        <div>
          {node.project && agents.length === 0 && (
            <button
              type="button"
              onClick={() => openStudio(null, { workspacePath: node.project?.path, projectId: node.project?.id })}
              className="mx-1 mb-1 flex min-h-9 w-[calc(100%-0.5rem)] items-center gap-1.5 rounded-lg border border-dashed border-accent-line bg-accent-soft/55 px-2 text-left text-[11.5px] font-medium text-accent hover:bg-accent-soft max-md:min-h-11"
              style={{ marginLeft: `${depth * 12 + 8}px`, width: `calc(100% - ${depth * 12 + 12}px)` }}
            >
              <Plus className="size-3.5 shrink-0" /> Summon a droplet here
            </button>
          )}
          {agents.map((agent) => (
            <FolderAgentRow key={`${node.id}-${agent.id}`} agent={agent} depth={depth} folderId={node.id} interactions={interactions} providerLabel={providerLabel} />
          ))}
          {creatingChild && interactions.editor && (
            <FolderEditorForm editor={interactions.editor} name={interactions.editorName} onNameChange={interactions.onEditorNameChange} onSubmit={interactions.onEditorSubmit} onCancel={interactions.onEditorCancel} />
          )}
          {node.children.map((child) => (
            <FolderNodeView key={child.id} node={child} depth={depth + 1} open={open} toggle={toggle} interactions={interactions} knownAgentIds={knownAgentIds} providerLabel={providerLabel} />
          ))}
        </div>
      )}
    </div>
  );
}

export function SidebarFolders({ baseFolders, providerLabel }: { baseFolders: FolderNode[]; providerLabel: (provider: string) => string }) {
  const { state, openAddProject } = useWorkspace();
  const [treeOpen, setTreeOpen] = useState(true);
  const [openFolders, setOpenFolders] = useState<Record<string, boolean>>(readOpenFolders);
  const [folderOverrides, setFolderOverrides] = useState<Record<string, string>>(readFolderOverrides);
  const [customFolders, setCustomFolders] = useState<CustomFolder[]>(readCustomFolders);
  const [folderNames, setFolderNames] = useState<Record<string, string>>(readFolderNames);
  const [dragAgentId, setDragAgentId] = useState<string | null>(null);
  const [dropFolderId, setDropFolderId] = useState<string | null>(null);
  const [moveOpenAgentId, setMoveOpenAgentId] = useState<string | null>(null);
  const [editor, setEditor] = useState<FolderEditorState | null>(null);
  const [editorName, setEditorName] = useState('');
  const [announcement, setAnnouncement] = useState('');

  const customizedFolders = useMemo(
    () => applyFolderCustomization(baseFolders, customFolders, folderNames),
    [baseFolders, customFolders, folderNames],
  );
  const folders = useMemo(() => {
    let tree = customizedFolders;
    const validFolderIds = new Set(flattenFolders(tree).map(({ node }) => node.id));
    Object.entries(folderOverrides).forEach(([agentId, folderId]) => {
      if (validFolderIds.has(folderId)) tree = moveAgentToFolder(tree, agentId, folderId);
    });
    return tree;
  }, [customizedFolders, folderOverrides]);
  const folderOptions = useMemo(() => flattenFolders(folders), [folders]);
  const knownAgentIds = useMemo(() => new Set(state.agents.filter((agent) => !agent.hidden_at).map((agent) => agent.id)), [state.agents]);
  const organizedCount = useMemo(() => {
    const ids = new Set<string>();
    const collect = (nodes: FolderNode[]) => nodes.forEach((node) => {
      node.agentIds.forEach((id) => {
        if (knownAgentIds.has(id)) ids.add(id);
      });
      collect(node.children);
    });
    collect(folders);
    return ids.size;
  }, [folders, knownAgentIds]);

  const persistOpenFolders = (next: Record<string, boolean>) => {
    writeJson(FOLDER_OPEN_KEY, next);
    setOpenFolders(next);
  };
  const toggle = (id: string, expanded: boolean) => persistOpenFolders({ ...openFolders, [id]: !expanded });
  const expandFolder = (id: string) => persistOpenFolders({ ...openFolders, [id]: true });

  const moveAgentTo = (agentId: string, folderId: string) => {
    const original = findFolderForAgent(customizedFolders, agentId);
    const target = folderOptions.find(({ node }) => node.id === folderId);
    const next = { ...folderOverrides };
    if (original?.id === folderId) delete next[agentId];
    else next[agentId] = folderId;
    writeJson(FOLDER_OVERRIDES_KEY, next);
    setFolderOverrides(next);
    setMoveOpenAgentId(null);
    setDropFolderId(null);
    setDragAgentId(null);
    expandFolder(folderId);
    const agentName = state.agents.find((agent) => agent.id === agentId)?.name ?? 'Droplet';
    if (target) setAnnouncement(`${agentName} moved to ${target.path.join(' / ')}.`);
  };

  const closeEditor = () => {
    setEditor(null);
    setEditorName('');
  };

  const startCreateFolder = (parentId: string | null) => {
    const parentDepth = parentId ? folderDepth(folders, parentId) : null;
    if (parentId && (parentDepth === null || parentDepth >= 2)) return;
    if (parentId) expandFolder(parentId);
    setEditor({ mode: 'create', parentId, depth: parentId ? (parentDepth ?? 0) + 1 : 0 });
    setEditorName('');
  };

  const startRenameFolder = (node: FolderNode, depth: number) => {
    setEditor({ mode: 'rename', folderId: node.id, depth });
    setEditorName(node.name);
  };

  const submitEditor = () => {
    if (!editor) return;
    const name = editorName.trim().replace(/\s+/g, ' ');
    if (!name) return;
    if (editor.mode === 'create') {
      const folder: CustomFolder = { id: uid('custom_folder'), name, parentId: editor.parentId };
      const next = [...customFolders, folder];
      writeJson(CUSTOM_FOLDERS_KEY, next);
      setCustomFolders(next);
      if (editor.parentId) expandFolder(editor.parentId);
      setAnnouncement(`Group ${name} created.`);
    } else {
      if (customFolders.some((folder) => folder.id === editor.folderId)) {
        const next = customFolders.map((folder) => (folder.id === editor.folderId ? { ...folder, name } : folder));
        writeJson(CUSTOM_FOLDERS_KEY, next);
        setCustomFolders(next);
      } else {
        const next = { ...folderNames, [editor.folderId]: name };
        writeJson(FOLDER_NAMES_KEY, next);
        setFolderNames(next);
      }
      setAnnouncement(`Folder renamed to ${name}.`);
    }
    closeEditor();
  };

  const folderInteractions: FolderTreeInteractions = {
    dragAgentId,
    dropFolderId,
    moveOpenAgentId,
    options: folderOptions,
    editor,
    editorName,
    onEditorNameChange: setEditorName,
    onEditorSubmit: submitEditor,
    onEditorCancel: closeEditor,
    onCreateFolder: startCreateFolder,
    onRenameFolder: startRenameFolder,
    onDragStart: (agentId, event) => {
      setDragAgentId(agentId);
      if (event.dataTransfer) {
        event.dataTransfer.effectAllowed = 'move';
        event.dataTransfer.setData(FOLDER_DRAG_MIME, agentId);
        event.dataTransfer.setData('text/plain', agentId);
      }
    },
    onDragEnd: () => {
      setDragAgentId(null);
      setDropFolderId(null);
    },
    onFolderDragOver: (folderId, event) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
      if (dropFolderId !== folderId) setDropFolderId(folderId);
    },
    onFolderDragLeave: (event) => {
      const related = event.relatedTarget;
      if (!(related instanceof Node) || !event.currentTarget.contains(related)) setDropFolderId(null);
    },
    onFolderDrop: (folderId, event) => {
      event.preventDefault();
      event.stopPropagation();
      const agentId = event.dataTransfer?.getData(FOLDER_DRAG_MIME) || event.dataTransfer?.getData('text/plain') || dragAgentId;
      if (agentId) moveAgentTo(agentId, folderId);
      setDragAgentId(null);
      setDropFolderId(null);
    },
    onMoveOpen: setMoveOpenAgentId,
    onMoveAgent: moveAgentTo,
  };

  const rootEditor = editor?.mode === 'create' && editor.parentId === null;
  const hasVisibleFolders = folders.some((node) => folderHasVisibleContent(node, knownAgentIds));

  return (
    <section aria-label="Projects">
      <div className="mt-4 mb-1 flex items-center gap-1 px-1.5">
        <button type="button" onClick={() => setTreeOpen((value) => !value)} aria-expanded={treeOpen} className="flex min-h-7 min-w-0 flex-1 items-center gap-1 rounded-md py-0.5 text-left hover:bg-hover max-md:min-h-11">
          {treeOpen ? <ChevronDown className="size-3 shrink-0 text-ink-3" /> : <ChevronRight className="size-3 shrink-0 text-ink-3" />}
          <span className="eyebrow truncate">Projects</span>
          {organizedCount > 0 && <span className="ml-auto text-[11px] text-ink-3 tabular-nums">{organizedCount}</span>}
        </button>
        <button
          type="button"
          onClick={openAddProject}
          className="ghost-button h-7 shrink-0 px-1.5 text-[11px] text-accent max-md:min-h-11 max-md:px-2.5"
          title="Add an existing project folder"
        >
          <FolderOpen className="size-3.5" /> Add project
        </button>
        <button
          type="button"
          onClick={() => startCreateFolder(null)}
          aria-label="New group"
          className="ghost-button grid size-7 shrink-0 place-items-center px-0 text-[11px] max-md:size-11"
          title="New group: organises droplets in the sidebar; doesn't touch your files"
        >
          <FolderPlus className="size-3.5" />
        </button>
      </div>
      <div className="sr-only" role="status" aria-live="polite">{announcement}</div>
      {treeOpen && (
        <div>
          {rootEditor && editor && (
            <FolderEditorForm editor={editor} name={editorName} onNameChange={setEditorName} onSubmit={submitEditor} onCancel={closeEditor} />
          )}
          {folders.map((node) => (
            <FolderNodeView key={node.id} node={node} depth={0} open={openFolders} toggle={toggle} interactions={folderInteractions} knownAgentIds={knownAgentIds} providerLabel={providerLabel} />
          ))}
          {!hasVisibleFolders && !rootEditor && (
            <div className="mx-0.5 rounded-[12px] border border-dashed border-line-strong bg-surface/70 p-3">
              <div className="flex items-center gap-2 text-[13px] font-semibold text-ink">
                <span className="grid size-8 place-items-center rounded-lg bg-accent-soft text-accent"><FolderOpen className="size-4" /></span>
                No projects yet
              </div>
              <p className="hint mt-2">
                Add a folder you already work in, then summon a droplet there. Groups only organise droplets in the sidebar and never touch your files.
              </p>
              <div className="mt-2.5 flex flex-wrap gap-1.5">
                <button type="button" onClick={openAddProject} className="cute-button h-8 px-2.5 text-xs max-md:min-h-11">
                  <FolderOpen className="size-3.5" /> Add existing project
                </button>
                <button type="button" onClick={() => startCreateFolder(null)} aria-label="New group" className="outline-button grid size-8 place-items-center px-0 text-xs max-md:size-11" title="New group: organises droplets in the sidebar; doesn't touch your files">
                  <FolderPlus className="size-3.5" />
                </button>
              </div>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
