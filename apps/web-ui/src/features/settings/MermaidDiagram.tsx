import { useId, useMemo, useState } from 'react';
import { Check, Code2, Copy, Workflow } from 'lucide-react';
import { cx } from '../../lib/utils';
import { copyText } from '../../lib/clipboard';

type Direction = 'TB' | 'BT' | 'LR' | 'RL';
type NodeShape = 'rect' | 'round' | 'circle' | 'diamond';

export interface MermaidNode {
  id: string;
  label: string;
  shape: NodeShape;
  order: number;
}

export interface MermaidEdge {
  from: string;
  to: string;
  label?: string;
  dashed: boolean;
  thick: boolean;
  open: boolean;
  order: number;
}

export interface MermaidGraph {
  direction: Direction;
  nodes: MermaidNode[];
  edges: MermaidEdge[];
}

export interface MermaidMarkdownPart {
  kind: 'markdown' | 'mermaid';
  content: string;
}

interface PositionedNode extends MermaidNode {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface MermaidLayout {
  width: number;
  height: number;
  horizontal: boolean;
  nodes: PositionedNode[];
}

const LABEL_LINE_HEIGHT = 14;

function wrapLabelLines(label: string, width: number): string[] {
  const maxChars = Math.max(10, Math.floor((width - 22) / 7));
  const lines: string[] = [];
  let remaining = label.trim().replace(/\s+/g, ' ');
  while (remaining && lines.length < 3) {
    if (remaining.length <= maxChars) {
      lines.push(remaining);
      remaining = '';
      break;
    }
    const windowText = remaining.slice(0, maxChars + 1);
    const spaced = windowText.lastIndexOf(' ');
    const cut = spaced >= Math.floor(maxChars * 0.45) ? spaced : maxChars;
    lines.push(remaining.slice(0, cut).trimEnd());
    remaining = remaining.slice(cut).trimStart();
  }
  if (remaining && lines.length > 0) {
    const last = lines[lines.length - 1];
    lines[lines.length - 1] = `${last.slice(0, Math.max(1, maxChars - 1)).trimEnd()}…`;
  }
  return lines.length ? lines : [''];
}

function nodeWidthFor(node: MermaidNode): number {
  return Math.max(88, Math.min(188, node.label.length * 7.4 + 34));
}

function nodeHeightFor(node: MermaidNode): number {
  const lines = wrapLabelLines(node.label, nodeWidthFor(node)).length;
  return Math.max(44, lines * LABEL_LINE_HEIGHT + 18);
}

const IGNORED_STATEMENT = /^(?:subgraph\b|end\s*$|style\b|classdef\b|class\b|click\b|linkstyle\b|direction\b|acctitle\b|accdescr\b)/i;
const MAX_MERMAID_CHARS = 64_000;
const MAX_MERMAID_LINES = 500;
const MAX_MERMAID_NODES = 250;
const MAX_MERMAID_EDGES = 400;

function stripSurroundingQuotes(value: string): string {
  const trimmed = value.trim();
  if (trimmed.length >= 2 && ((trimmed.startsWith('"') && trimmed.endsWith('"')) || (trimmed.startsWith("'") && trimmed.endsWith("'")))) {
    const quote = trimmed[0];
    return trimmed.slice(1, -1).split(`\\${quote}`).join(quote);
  }
  return trimmed;
}

function trimTrailingSemicolons(value: string): string {
  let end = value.length;
  while (end > 0 && /\s/.test(value[end - 1])) end -= 1;
  while (end > 0 && value[end - 1] === ';') end -= 1;
  return value.slice(0, end).trimEnd();
}

function trimEdgeChars(value: string, leadingChars: string, trailingChars: string): string {
  let start = 0;
  let end = value.length;
  while (start < end && leadingChars.includes(value[start])) start += 1;
  while (end > start && trailingChars.includes(value[end - 1])) end -= 1;
  return value.slice(start, end);
}

function stripHtmlTagsLinear(value: string): string {
  let out = '';
  let i = 0;
  while (i < value.length) {
    if (value[i] === '<') {
      const close = value.indexOf('>', i + 1);
      if (close !== -1) {
        const tag = value.slice(i + 1, close).trim().toLowerCase();
        if (tag === 'br' || tag === 'br/') out += ' ';
        i = close + 1;
        continue;
      }
    }
    out += value[i];
    i += 1;
  }
  return out;
}

function cleanLabel(value: string): string {
  return stripHtmlTagsLinear(value)
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, '&')
    .replace(/\s+/g, ' ')
    .trim();
}

function stripMermaidComment(raw: string): string {
  let inQuotes = false;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i];
    if (ch === '"' && (i === 0 || raw[i - 1] !== '\\')) {
      inQuotes = !inQuotes;
      continue;
    }
    if (!inQuotes && ch === '%' && raw[i + 1] === '%') {
      return raw.slice(0, i);
    }
  }
  return raw;
}

function splitEdgeTokens(line: string): { segments: string[]; operators: string[] } {
  const segments: string[] = [];
  const operators: string[] = [];
  let inQuotes = false;
  let bracketDepth = 0;
  let start = 0;

  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i];
    if (ch === '"' && (i === 0 || line[i - 1] !== '\\')) {
      inQuotes = !inQuotes;
      continue;
    }
    if (inQuotes) continue;
    if (ch === '[' || ch === '(' || ch === '{') {
      bracketDepth += 1;
      continue;
    }
    if ((ch === ']' || ch === ')' || ch === '}') && bracketDepth > 0) {
      bracketDepth -= 1;
      continue;
    }
    if (bracketDepth > 0) continue;

    let op: string | null = null;
    if (line.startsWith('-.->', i)) op = '-.->';
    else if (line.startsWith('==>', i)) op = '==>';
    else if (line.startsWith('-->', i)) op = '-->';
    else if (line.startsWith('---', i)) op = '---';

    if (op) {
      segments.push(line.slice(start, i).trim());
      operators.push(op);
      i += op.length - 1;
      start = i + 1;
    }
  }

  segments.push(line.slice(start).trim());
  return { segments, operators };
}

function splitInlineEdgeLabel(segment: string): { nodePart: string; label?: string } {
  let inQuotes = false;
  let bracketDepth = 0;
  for (let i = 0; i < segment.length; i += 1) {
    const ch = segment[i];
    if (ch === '"' && (i === 0 || segment[i - 1] !== '\\')) {
      inQuotes = !inQuotes;
      continue;
    }
    if (inQuotes) continue;
    if (ch === '[' || ch === '(' || ch === '{') {
      bracketDepth += 1;
      continue;
    }
    if ((ch === ']' || ch === ')' || ch === '}') && bracketDepth > 0) {
      bracketDepth -= 1;
      continue;
    }
    if (bracketDepth > 0) continue;

    if (
      i > 0
      && /\s/.test(segment[i - 1])
      && ch === '-'
      && segment[i + 1] === '-'
      && i + 2 < segment.length
      && /\s/.test(segment[i + 2])
    ) {
      const nodePart = segment.slice(0, i).trim();
      const rawLabel = segment.slice(i + 2).trim();
      if (nodePart) {
        const cleaned = cleanLabel(stripSurroundingQuotes(rawLabel));
        return { nodePart, label: cleaned || undefined };
      }
    }
  }
  return { nodePart: segment.trim() };
}

function stripLeadingPipedLabel(segment: string): { rest: string; label?: string } {
  const trimmed = segment.trim();
  if (!trimmed.startsWith('|')) return { rest: trimmed };
  const closeIndex = trimmed.indexOf('|', 1);
  if (closeIndex <= 0) return { rest: trimmed };
  const label = cleanLabel(stripSurroundingQuotes(trimmed.slice(1, closeIndex))) || undefined;
  return { rest: trimmed.slice(closeIndex + 1).trim(), label };
}

function fallbackId(label: string, order: number): string {
  const slug = label
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
  return slug || `node_${order}`;
}

function parseNodeRef(input: string, order: number): { id: string; label: string; shape: NodeShape } | null {
  const raw = trimTrailingSemicolons(input.trim());
  if (!raw) return null;
  const match = /^([A-Za-z0-9_.$:-]+)([\s\S]*)$/.exec(raw);
  if (!match) {
    const label = cleanLabel(stripSurroundingQuotes(raw));
    return label ? { id: fallbackId(label, order), label, shape: 'rect' } : null;
  }

  const [, id, restRaw] = match;
  const rest = restRaw.trim();
  let label = id;
  let shape: NodeShape = 'rect';
  if (rest) {
    let inner = '';
    if (rest.startsWith('[(') && rest.endsWith(')]')) {
      inner = rest.slice(2, -2);
      shape = 'circle';
    } else if (rest.startsWith('([') && rest.endsWith('])')) {
      inner = rest.slice(2, -2);
      shape = 'round';
    } else if (rest.startsWith('((') && rest.endsWith('))')) {
      inner = rest.slice(2, -2);
      shape = 'circle';
    } else if (rest.startsWith('[[') && rest.endsWith(']]')) {
      inner = rest.slice(2, -2);
      shape = 'rect';
    } else if (rest.startsWith('{{') && rest.endsWith('}}')) {
      inner = rest.slice(2, -2);
      shape = 'diamond';
    } else if (rest.startsWith('[') && rest.endsWith(']')) {
      inner = rest.slice(1, -1);
      shape = 'rect';
    } else if (rest.startsWith('(') && rest.endsWith(')')) {
      inner = rest.slice(1, -1);
      shape = 'round';
    } else if (rest.startsWith('{') && rest.endsWith('}')) {
      inner = rest.slice(1, -1);
      shape = 'diamond';
    } else if (rest.startsWith('>') && rest.endsWith(']')) {
      inner = rest.slice(1, -1);
      shape = 'rect';
    } else {
      inner = trimEdgeChars(rest, '[({>', '])}');
    }
    const trimmedInner = inner.trim();
    const isQuoted = trimmedInner.length >= 2
      && ((trimmedInner.startsWith('"') && trimmedInner.endsWith('"')) || (trimmedInner.startsWith("'") && trimmedInner.endsWith("'")));
    const unwrapped = isQuoted
      ? stripSurroundingQuotes(trimmedInner)
      : stripSurroundingQuotes(trimEdgeChars(trimmedInner, '/\\', '/\\'));
    label = cleanLabel(unwrapped) || id;
  }
  return { id, label, shape };
}

function upsertNode(nodes: Map<string, MermaidNode>, parsed: { id: string; label: string; shape: NodeShape }, order: number): void {
  const existing = nodes.get(parsed.id);
  if (!existing) {
    nodes.set(parsed.id, { ...parsed, order });
    return;
  }
  if (existing.label === existing.id && parsed.label !== parsed.id) existing.label = parsed.label;
  if (existing.shape === 'rect' && parsed.shape !== 'rect') existing.shape = parsed.shape;
}

export function parseMermaidFlowchart(source: string): MermaidGraph | null {
  if (source.length > MAX_MERMAID_CHARS) return null;
  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  if (lines.length > MAX_MERMAID_LINES) return null;
  const firstIndex = lines.findIndex((line) => line.trim().length > 0);
  if (firstIndex < 0) return null;
  const header = /^\s*(flowchart|graph)(?:\s+(TD|TB|BT|LR|RL))?\s*$/i.exec(lines[firstIndex]);
  if (!header) return null;
  const direction = ((header[2] ?? 'TB').toUpperCase() === 'TD' ? 'TB' : (header[2] ?? 'TB').toUpperCase()) as Direction;
  const nodes = new Map<string, MermaidNode>();
  const edges: MermaidEdge[] = [];
  let nodeOrder = 0;

  const addNode = (input: string): MermaidNode | null => {
    const parsed = parseNodeRef(input, nodeOrder);
    if (!parsed) return null;
    if (!nodes.has(parsed.id)) {
      if (nodes.size >= MAX_MERMAID_NODES) return null;
      nodeOrder += 1;
    }
    upsertNode(nodes, parsed, nodeOrder - 1);
    return nodes.get(parsed.id) ?? null;
  };

  for (const original of lines.slice(firstIndex + 1)) {
    const line = trimTrailingSemicolons(stripMermaidComment(original).trim());
    if (!line || IGNORED_STATEMENT.test(line)) continue;

    const { segments, operators } = splitEdgeTokens(line);
    if (operators.length > 0) {
      const firstSplit = operators[0] === '-->' || operators[0] === '---'
        ? splitInlineEdgeLabel(segments[0])
        : { nodePart: segments[0], label: undefined };
      let leftToken = firstSplit.nodePart;
      let pendingInlineLabel = firstSplit.label;

      for (let index = 0; index < operators.length; index += 1) {
        const operator = operators[index];
        const rawRight = segments[index + 1] ?? '';
        const { rest: rightAfterPipe, label: pipedLabel } = stripLeadingPipedLabel(rawRight);
        const nextOperator = operators[index + 1];
        const rightSplit = nextOperator === '-->' || nextOperator === '---'
          ? splitInlineEdgeLabel(rightAfterPipe)
          : { nodePart: rightAfterPipe, label: undefined };
        const rightToken = rightSplit.nodePart;
        const edgeLabel = pipedLabel ?? pendingInlineLabel;

        const left = addNode(leftToken);
        const right = addNode(rightToken);
        if (left && right) {
          if (edges.length >= MAX_MERMAID_EDGES) return null;
          edges.push({
            from: left.id,
            to: right.id,
            label: edgeLabel,
            dashed: operator === '-.->',
            thick: operator === '==>',
            open: operator === '---',
            order: edges.length,
          });
        } else if (nodes.size >= MAX_MERMAID_NODES) {
          return null;
        }
        leftToken = rightToken;
        pendingInlineLabel = rightSplit.label;
      }
    } else {
      if (!addNode(line) && nodes.size >= MAX_MERMAID_NODES) return null;
    }
  }

  const orderedNodes = Array.from(nodes.values()).sort((a, b) => a.order - b.order);
  return orderedNodes.length ? { direction, nodes: orderedNodes, edges } : null;
}

export function splitMermaidBlocks(source: string): MermaidMarkdownPart[] {
  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  const parts: MermaidMarkdownPart[] = [];
  const markdown: string[] = [];
  const flushMarkdown = () => {
    const content = markdown.join('\n');
    if (content.trim()) parts.push({ kind: 'markdown', content });
    markdown.length = 0;
  };

  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    const fence = /^\s*(`{3,}|~{3,})\s*([^\s`]*)\s*$/.exec(line);
    if (!fence || fence[2].toLowerCase() !== 'mermaid') {
      markdown.push(line);
      continue;
    }

    const body: string[] = [];
    let closed = false;
    for (index += 1; index < lines.length; index += 1) {
      if (lines[index].trim().startsWith(fence[1])) {
        closed = true;
        break;
      }
      body.push(lines[index]);
    }
    if (closed || body.length) {
      flushMarkdown();
      const content = body.join('\n').trim();
      if (content) parts.push({ kind: 'mermaid', content });
    } else {
      markdown.push(line);
    }
  }
  flushMarkdown();
  return parts;
}

function nodeDepths(graph: MermaidGraph): Map<string, number> {
  const outgoing = new Map<string, string[]>();
  const incoming = new Map<string, string[]>();
  const inDegree = new Map<string, number>();
  const seenEdges = new Set<string>();
  const depths = new Map<string, number>();

  for (const node of graph.nodes) {
    outgoing.set(node.id, []);
    incoming.set(node.id, []);
    inDegree.set(node.id, 0);
    depths.set(node.id, 0);
  }

  for (const edge of graph.edges) {
    if (edge.from === edge.to) continue;
    if (!inDegree.has(edge.from) || !inDegree.has(edge.to)) continue;
    const key = `${edge.from}\0${edge.to}`;
    if (seenEdges.has(key)) continue;
    seenEdges.add(key);
    outgoing.get(edge.from)!.push(edge.to);
    incoming.get(edge.to)!.push(edge.from);
    inDegree.set(edge.to, (inDegree.get(edge.to) ?? 0) + 1);
  }

  const queue: string[] = [];
  for (const node of graph.nodes) {
    if ((inDegree.get(node.id) ?? 0) === 0) queue.push(node.id);
  }

  const settled = new Set<string>();
  let head = 0;
  while (head < queue.length) {
    const current = queue[head++];
    settled.add(current);
    const nextDepth = (depths.get(current) ?? 0) + 1;
    for (const target of outgoing.get(current) ?? []) {
      if (nextDepth > (depths.get(target) ?? 0)) depths.set(target, nextDepth);
      const remaining = (inDegree.get(target) ?? 1) - 1;
      inDegree.set(target, remaining);
      if (remaining === 0) queue.push(target);
    }
  }

  // Iteratively settle any cyclic components without recursion.
  if (settled.size < graph.nodes.length) {
    const maxDepthCap = graph.nodes.length;
    for (const node of graph.nodes) {
      if (settled.has(node.id)) continue;
      let baseDepth = depths.get(node.id) ?? 0;
      for (const parent of incoming.get(node.id) ?? []) {
        if (settled.has(parent)) {
          baseDepth = Math.max(baseDepth, Math.min((depths.get(parent) ?? 0) + 1, maxDepthCap));
        }
      }
      depths.set(node.id, baseDepth);
      settled.add(node.id);
      const cycleQueue: string[] = [node.id];
      let cycleHead = 0;
      while (cycleHead < cycleQueue.length) {
        const current = cycleQueue[cycleHead++];
        const nextDepth = Math.min((depths.get(current) ?? 0) + 1, maxDepthCap);
        for (const target of outgoing.get(current) ?? []) {
          if (settled.has(target)) continue;
          if (nextDepth > (depths.get(target) ?? 0)) depths.set(target, nextDepth);
          settled.add(target);
          cycleQueue.push(target);
        }
      }
    }
  }

  return depths;
}

function layoutGraph(graph: MermaidGraph): MermaidLayout {
  const horizontal = graph.direction === 'LR' || graph.direction === 'RL';
  const depths = nodeDepths(graph);
  const layers = new Map<number, MermaidNode[]>();
  let maxDepth = 0;
  for (const node of graph.nodes) {
    const depth = depths.get(node.id) ?? 0;
    maxDepth = Math.max(maxDepth, depth);
    layers.set(depth, [...(layers.get(depth) ?? []), node]);
  }

  const maxNodeWidth = Math.max(...graph.nodes.map(nodeWidthFor), 88);
  const maxNodeHeight = Math.max(...graph.nodes.map(nodeHeightFor), 44);
  const maxLayerSize = Math.max(...Array.from(layers.values()).map((layer) => layer.length), 1);
  const margin = 34;

  if (horizontal) {
    const layerPitch = maxNodeWidth + 92;
    const rowPitch = maxNodeHeight + 26;
    const positions: PositionedNode[] = [];
    for (const [depth, layer] of layers) {
      const visualDepth = graph.direction === 'RL' ? maxDepth - depth : depth;
      layer.forEach((node, index) => {
        positions.push({
          ...node,
          width: nodeWidthFor(node),
          height: nodeHeightFor(node),
          x: margin + visualDepth * layerPitch,
          y: margin + index * rowPitch + ((maxLayerSize - layer.length) * rowPitch) / 2,
        });
      });
    }
    return {
      width: margin * 2 + (maxDepth + 1) * layerPitch - 92,
      height: margin * 2 + maxLayerSize * rowPitch - 26,
      horizontal,
      nodes: positions.sort((a, b) => a.order - b.order),
    };
  }

  const columnPitch = maxNodeWidth + 30;
  const layerPitch = maxNodeHeight + 78;
  const positions: PositionedNode[] = [];
  for (const [depth, layer] of layers) {
    const visualDepth = graph.direction === 'BT' ? maxDepth - depth : depth;
    layer.forEach((node, index) => {
      positions.push({
        ...node,
        width: nodeWidthFor(node),
        height: nodeHeightFor(node),
        x: margin + index * columnPitch + ((maxLayerSize - layer.length) * columnPitch) / 2,
        y: margin + visualDepth * layerPitch,
      });
    });
  }
  return {
    width: margin * 2 + maxLayerSize * columnPitch - 30,
    height: margin * 2 + (maxDepth + 1) * layerPitch - 78,
    horizontal,
    nodes: positions.sort((a, b) => a.order - b.order),
  };
}

function edgePath(from: PositionedNode, to: PositionedNode, horizontal: boolean): string {
  if (horizontal) {
    const forward = to.x + to.width / 2 >= from.x + from.width / 2;
    const x1 = forward ? from.x + from.width : from.x;
    const y1 = from.y + from.height / 2;
    const x2 = forward ? to.x : to.x + to.width;
    const y2 = to.y + to.height / 2;
    const bend = Math.max(32, Math.abs(x2 - x1) / 2);
    const c1x = x1 + (forward ? bend : -bend);
    const c2x = x2 - (forward ? bend : -bend);
    return `M ${x1} ${y1} C ${c1x} ${y1}, ${c2x} ${y2}, ${x2} ${y2}`;
  }
  const forward = to.y + to.height / 2 >= from.y + from.height / 2;
  const x1 = from.x + from.width / 2;
  const y1 = forward ? from.y + from.height : from.y;
  const x2 = to.x + to.width / 2;
  const y2 = forward ? to.y : to.y + to.height;
  const bend = Math.max(30, Math.abs(y2 - y1) / 2);
  const c1y = y1 + (forward ? bend : -bend);
  const c2y = y2 - (forward ? bend : -bend);
  return `M ${x1} ${y1} C ${x1} ${c1y}, ${x2} ${c2y}, ${x2} ${y2}`;
}

function NodeShapeView({ node }: { node: PositionedNode }) {
  const common = {
    fill: 'var(--surface)',
    stroke: 'var(--accent-line)',
    strokeWidth: 1.4,
  };
  if (node.shape === 'circle') {
    return <ellipse cx={node.x + node.width / 2} cy={node.y + node.height / 2} rx={node.width / 2} ry={node.height / 2} {...common} />;
  }
  if (node.shape === 'diamond') {
    const cx = node.x + node.width / 2;
    const cy = node.y + node.height / 2;
    const points = `${cx},${node.y} ${node.x + node.width},${cy} ${cx},${node.y + node.height} ${node.x},${cy}`;
    return <polygon points={points} {...common} />;
  }
  return <rect x={node.x} y={node.y} width={node.width} height={node.height} rx={node.shape === 'round' ? 20 : 11} {...common} />;
}

function MermaidSvg({ graph }: { graph: MermaidGraph }) {
  const layout = layoutGraph(graph);
  const positions = new Map(layout.nodes.map((node) => [node.id, node]));
  const idSuffix = useId().replace(/[^A-Za-z0-9_-]/g, '');
  const markerId = `mermaid-arrow-${idSuffix}`;
  const descriptionId = `mermaid-desc-${idSuffix}`;
  const description = `Flowchart with ${graph.nodes.length} nodes: ${graph.nodes.map((node) => node.label).join(', ')}.`;
  return (
    <svg
      width={layout.width}
      height={layout.height}
      viewBox={`0 0 ${layout.width} ${layout.height}`}
      role="img"
      aria-label="Mermaid architecture diagram"
      aria-describedby={descriptionId}
      className="mx-auto block h-auto min-w-full max-w-none"
    >
      <title>Mermaid architecture diagram</title>
      <desc id={descriptionId}>{description}</desc>
      <defs>
        <marker id={markerId} viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
          <path d="M 0 0 L 10 5 L 0 10 z" fill="var(--ink-3)" />
        </marker>
      </defs>
      {graph.edges.map((edge) => {
        const from = positions.get(edge.from);
        const to = positions.get(edge.to);
        if (!from || !to) return null;
        const path = edgePath(from, to, layout.horizontal);
        const midX = (from.x + from.width / 2 + to.x + to.width / 2) / 2;
        const midY = (from.y + from.height / 2 + to.y + to.height / 2) / 2;
        return (
          <g key={`edge-${edge.order}`}>
            <path
              d={path}
              fill="none"
              stroke="var(--ink-3)"
              strokeWidth={edge.thick ? 2.4 : 1.35}
              strokeDasharray={edge.dashed ? '5 5' : undefined}
              markerEnd={edge.open ? undefined : `url(#${markerId})`}
            />
            {edge.label && (
              <text
                x={midX}
                y={midY - 5}
                textAnchor="middle"
                fill="var(--ink-2)"
                stroke="var(--surface)"
                strokeWidth={4}
                paintOrder="stroke"
                fontSize="11"
                fontFamily="var(--font-sans)"
              >
                {edge.label}
              </text>
            )}
          </g>
        );
      })}
      {layout.nodes.map((node) => {
        const lines = wrapLabelLines(node.label, node.width);
        const firstBaseline = node.y + node.height / 2 + 4 - ((lines.length - 1) * LABEL_LINE_HEIGHT) / 2;
        return (
          <g key={node.id}>
            <title>{node.label}</title>
            <NodeShapeView node={node} />
            <text
              x={node.x + node.width / 2}
              y={firstBaseline}
              textAnchor="middle"
              fill="var(--ink)"
              fontSize="12.5"
              fontWeight="600"
              fontFamily="var(--font-sans)"
            >
              {lines.map((line, index) => (
                <tspan key={`${node.id}-line-${index}`} x={node.x + node.width / 2} y={firstBaseline + index * LABEL_LINE_HEIGHT}>
                  {line}
                </tspan>
              ))}
            </text>
          </g>
        );
      })}
    </svg>
  );
}

export function MermaidDiagram({ source, className }: { source: string; className?: string }) {
  const graph = useMemo(() => parseMermaidFlowchart(source), [source]);
  const [showSource, setShowSource] = useState(false);
  const [copied, setCopied] = useState(false);

  const copySource = async () => {
    if (await copyText(source)) {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1200);
    } else {
      setCopied(false);
    }
  };

  return (
    <figure className={cx('min-w-0 overflow-hidden rounded-xl border border-line bg-sunken', className)} data-testid="mermaid-diagram">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-2.5 py-1.5">
        <span className="chip" data-tone="accent"><Workflow className="size-3" /> architecture flow</span>
        <span className="flex items-center gap-1">
          {graph && (
            <button type="button" onClick={() => setShowSource((value) => !value)} className="ghost-button h-7 px-2">
              <Code2 className="size-3.5" /> {showSource ? 'View diagram' : 'View Mermaid source'}
            </button>
          )}
          <button type="button" onClick={() => void copySource()} className="ghost-button h-7 px-2" aria-label="Copy Mermaid source">
            {copied ? <Check className="size-3.5 text-good" /> : <Copy className="size-3.5" />} Copy
          </button>
        </span>
      </div>
      {graph && !showSource ? (
        <div className="overflow-x-auto overscroll-x-contain bg-surface px-3 py-3">
          <MermaidSvg graph={graph} />
        </div>
      ) : (
        <div className="bg-surface px-3 py-2.5">
          {!graph && <p className="hint mb-2">This Mermaid block is not a flowchart/graph yet, so the safe renderer shows its source.</p>}
          <pre className="overflow-x-auto font-mono text-[11.5px] leading-relaxed text-ink-2"><code>{source}</code></pre>
        </div>
      )}
      <p className="border-t border-line px-3 py-1.5 text-[11px] text-ink-3 md:hidden">Wide diagrams scroll sideways.</p>
    </figure>
  );
}
