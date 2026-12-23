import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  BookOpen,
  Check,
  CheckCircle2,
  CloudOff,
  Edit3,
  FileText,
  History,
  Library,
  Plus,
  RefreshCw,
  ScanSearch,
  Search,
  ShieldCheck,
  Sparkles,
  X,
} from 'lucide-react';
import { CitationBadge, Markdown } from '../../components/ui/Markdown';
import { EmptyState } from '../../components/ui/EmptyState';
import { InlineError } from '../../components/ui/PanelError';
import { api, isOfflineQueueReceipt } from '../../lib/api';
import { copyText } from '../../lib/clipboard';
import { cx, timeAgo } from '../../lib/utils';
import { isAbsoluteWorkspacePath } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type {
  WikiCatalogResponseDto,
  WikiCategory,
  WikiLintIssueDto,
  WikiLintReportDto,
  WikiPageDetailDto,
  WikiPageSourceDto,
  WikiPageSummaryDto,
} from '../../types/protocol';
import { MermaidDiagram, splitMermaidBlocks } from './MermaidDiagram';

const INITIAL_DEMO_WIKI_PAGES: WikiPageSummaryDto[] = [
  {
    id: 'demo_wiki_architecture',
    repo_index_id: 'demo_index',
    page_key: 'architecture',
    title: 'Architecture flow',
    purpose: 'How a prompt becomes verified, durable work',
    generated_at: '2026-11-29T15:30:00.000Z',
    source_count: 3,
    wiki_layer: 'CODE_MAP',
    category: 'architecture',
    tags: ['core', 'outbox'],
    wikilinks: ['vault-boundaries'],
  },
  {
    id: 'demo_wiki_vault',
    repo_index_id: 'demo_index',
    page_key: 'vault-boundaries',
    title: 'Vault and permission boundaries',
    purpose: 'Where secrets, policy, and sandbox ceilings are enforced',
    generated_at: '2026-11-28T10:15:00.000Z',
    source_count: 2,
    stale: true,
    wiki_layer: 'LLM_COMPILED',
    category: 'concepts',
    markdown_path: '.opensui/wiki/concepts/vault-boundaries.md',
    tags: ['security', 'vault'],
    wikilinks: ['architecture', 'missing-policy-doc'],
  },
  {
    id: 'demo_wiki_exp',
    repo_index_id: 'demo_index',
    page_key: 'retry-backoff-experiment',
    title: 'Retry backoff experiment',
    purpose: 'Lesson learned tuning exponential backoff under rate limits',
    generated_at: '2026-11-29T12:00:00.000Z',
    source_count: 1,
    wiki_layer: 'LLM_COMPILED',
    category: 'experiments',
    markdown_path: '.opensui/wiki/experiments/retry-backoff-experiment.md',
    tags: ['rsi', 'quota'],
    wikilinks: [],
  },
];

const INITIAL_DEMO_WIKI_DETAILS: Record<string, WikiPageDetailDto> = {
  demo_wiki_architecture: {
    ...INITIAL_DEMO_WIKI_PAGES[0],
    body_md: [
      '## Request flow',
      'OpenSUI keeps durable truth in SQLite and Git. The web UI sends commands; the pure core records events and outbox intents before any network or subprocess work begins.',
      '',
      'See [[vault-boundaries]] for security invariants.',
      '',
      '```mermaid',
      'flowchart LR',
      '  UI["Waterglass web UI"] -->|commands| Engine["Pure event engine"]',
      '  Engine --> Outbox[("SQLite outbox")]',
      '  Outbox --> Server["Connect server"]',
      '  Server --> Droplets{"Droplet fleet"}',
      '```',
      '',
      'Read `crates/opensui-engine/src/lib.rs:1` before changing state transitions.',
    ].join('\n'),
    sources: [
      { file_path: 'crates/opensui-engine/src/lib.rs', start_line: 1, end_line: 80, citation_note: 'command and event core' },
      { file_path: 'crates/opensui-db/src/schema.sql', start_line: 12, end_line: 44, citation_note: 'outbox tables' },
      { file_path: 'apps/web-ui/src/state/workspace.tsx', symbol_id: 'WorkspaceProvider' },
    ],
  },
  demo_wiki_vault: {
    ...INITIAL_DEMO_WIKI_PAGES[1],
    body_md: [
      '## Trust boundaries',
      'Secrets cross the UI only as write-only input. `opensui-vault` redacts them before transcripts, diffs, memory notes, and error strings can persist.',
      '',
      '- Permission ceilings are inherited downward, never upward.',
      '- Target-path locks stay enforced in Rust even when a prompt asks for more access.',
      '- Related: [[architecture]] and [[missing-policy-doc]].',
    ].join('\n'),
    sources: [
      { file_path: 'crates/opensui-vault/src/lib.rs', start_line: 1, end_line: 96, citation_note: 'secret broker' },
      { file_path: 'crates/opensui-sandbox/src/lib.rs', symbol_id: 'SandboxTier' },
    ],
  },
  demo_wiki_exp: {
    ...INITIAL_DEMO_WIKI_PAGES[2],
    body_md: [
      '## Lesson',
      'Adaptive jitter cut retry storms by 62% during transient provider outages.',
    ].join('\n'),
    sources: [
      { file_path: 'crates/opensui-quota/src/lib.rs', start_line: 1, end_line: 40, citation_note: 'backoff policy' },
    ],
  },
};

const CATEGORY_FILTERS: Array<{ id: 'all' | WikiCategory; label: string }> = [
  { id: 'all', label: 'All' },
  { id: 'architecture', label: 'Architecture' },
  { id: 'concepts', label: 'Concepts' },
  { id: 'entities', label: 'Entities' },
  { id: 'experiments', label: 'Experiments' },
  { id: 'custom', label: 'Custom' },
];

const CATEGORY_OPTIONS: Array<{ id: WikiCategory; label: string }> = [
  { id: 'architecture', label: 'Architecture' },
  { id: 'concepts', label: 'Concepts' },
  { id: 'entities', label: 'Entities' },
  { id: 'experiments', label: 'Experiments' },
  { id: 'custom', label: 'Custom' },
];

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

export function wikiSourceReference(source: WikiPageSourceDto): string {
  let reference = source.file_path;
  if (typeof source.start_line === 'number' && source.start_line > 0) {
    reference += `:${source.start_line}`;
    if (typeof source.end_line === 'number' && source.end_line > source.start_line) reference += `-${source.end_line}`;
  }
  return reference;
}

function pageMarkdown(page: WikiPageDetailDto): string {
  return page.body_md ?? page.markdown ?? '';
}

function slugifyKey(raw: string): string {
  const cleaned = raw
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64);
  return cleaned || 'wiki-note';
}

function layerBadgeLabel(page: WikiPageSummaryDto): string {
  return page.wiki_layer === 'LLM_COMPILED' ? 'LLM Wiki' : 'Code Map';
}

function lintKindLabel(kind: WikiLintIssueDto['kind']): string {
  switch (kind) {
    case 'broken_wikilink': return 'Broken link';
    case 'orphan_page': return 'Orphan';
    case 'stale_page': return 'Stale';
    case 'missing_source_file': return 'Missing source';
    case 'duplicate_page_candidate': return 'Duplicate';
  }
}

function buildDemoCatalog(pages: WikiPageSummaryDto[]): WikiCatalogResponseDto {
  const categoryCounts: Record<string, number> = {};
  const layerCounts: Record<string, number> = {};
  let staleCount = 0;
  const groups = new Map<string, WikiPageSummaryDto[]>();
  for (const page of pages) {
    const cat = page.category ?? 'architecture';
    const layer = page.wiki_layer ?? 'CODE_MAP';
    categoryCounts[cat] = (categoryCounts[cat] ?? 0) + 1;
    layerCounts[layer] = (layerCounts[layer] ?? 0) + 1;
    if (page.stale) staleCount += 1;
    const list = groups.get(cat) ?? [];
    list.push(page);
    groups.set(cat, list);
  }
  const lines = ['# OpenSUI Living Wiki Catalog', ''];
  for (const [cat, items] of groups) {
    lines.push(`## ${cat.charAt(0).toUpperCase() + cat.slice(1)}`, '');
    for (const item of items) {
      const layer = item.wiki_layer === 'LLM_COMPILED' ? 'llm_compiled' : 'code_map';
      lines.push(`- [[${item.page_key}]] — ${item.purpose ?? item.title} [${layer}]${item.stale ? ' [stale]' : ''}`);
    }
    lines.push('');
  }
  const logMd = [
    '# OpenSUI Wiki Change Log',
    '',
    '- 2026-11-29T15:30:00Z | UPSERT | vault-boundaries | demo000 | - | Demo LLM wiki note compiled',
    '- 2026-11-29T15:35:00Z | LINT | - | demo000 | - | Checked demo catalog',
  ].join('\n');
  return {
    repo_index_id: 'demo_index',
    index_md: lines.join('\n'),
    log_md: logMd,
    category_counts: categoryCounts,
    layer_counts: layerCounts,
    stale_count: staleCount,
    recent_log: [
      {
        id: 'demo_log_1',
        repo_index_id: 'demo_index',
        action: 'UPSERT',
        page_key: 'vault-boundaries',
        summary: 'Demo LLM wiki note compiled',
        source_head_sha: 'demo000',
        created_at: '2026-11-29T15:30:00Z',
      },
      {
        id: 'demo_log_2',
        repo_index_id: 'demo_index',
        action: 'LINT',
        page_key: null,
        summary: 'Checked demo catalog',
        source_head_sha: 'demo000',
        created_at: '2026-11-29T15:35:00Z',
      },
    ],
  };
}

function buildDemoLint(pages: WikiPageSummaryDto[], details: Record<string, WikiPageDetailDto>): WikiLintReportDto {
  const keys = new Set(pages.map((p) => p.page_key));
  const inbound = new Set<string>();
  const issues: WikiLintIssueDto[] = [];
  let llmCount = 0;
  let codeCount = 0;
  let staleCount = 0;
  for (const page of pages) {
    if (page.wiki_layer === 'LLM_COMPILED') llmCount += 1;
    else codeCount += 1;
    if (page.stale) {
      staleCount += 1;
      issues.push({
        kind: 'stale_page',
        severity: 'warning',
        page_key: page.page_key,
        detail: `page '${page.page_key}' is stale`,
      });
    }
    const links = page.wikilinks ?? details[page.id]?.wikilinks ?? [];
    for (const link of links) {
      if (keys.has(link)) {
        if (link !== page.page_key) inbound.add(link);
      } else {
        issues.push({
          kind: 'broken_wikilink',
          severity: 'error',
          page_key: page.page_key,
          detail: `broken wikilink [[${link}]]`,
          target: link,
        });
      }
    }
  }
  for (const page of pages) {
    if (page.wiki_layer === 'LLM_COMPILED' && !inbound.has(page.page_key)) {
      issues.push({
        kind: 'orphan_page',
        severity: 'warning',
        page_key: page.page_key,
        detail: `LLM wiki page '${page.page_key}' has no inbound [[wikilinks]]`,
      });
    }
  }
  return {
    repo_index_id: 'demo_index',
    checked_pages: pages.length,
    llm_page_count: llmCount,
    code_map_page_count: codeCount,
    stale_count: staleCount,
    newly_marked_stale: 0,
    issues,
    generated_at: new Date().toISOString(),
  };
}

interface EditorState {
  isNew: boolean;
  pageKey: string;
  keyTouched: boolean;
  title: string;
  category: WikiCategory;
  purpose: string;
  tagsText: string;
  sourcesText: string;
  bodyMd: string;
  preview: boolean;
}

function emptyEditor(): EditorState {
  return {
    isNew: true,
    pageKey: '',
    keyTouched: false,
    title: '',
    category: 'concepts',
    purpose: '',
    tagsText: '',
    sourcesText: '',
    bodyMd: '',
    preview: false,
  };
}

function editorFromDetail(page: WikiPageDetailDto): EditorState {
  return {
    isNew: false,
    pageKey: page.page_key,
    keyTouched: true,
    title: page.title,
    category: page.category ?? 'concepts',
    purpose: page.purpose ?? '',
    tagsText: (page.tags ?? []).join(', '),
    sourcesText: (page.sources ?? []).map(wikiSourceReference).join('\n'),
    bodyMd: pageMarkdown(page),
    preview: false,
  };
}

export function LivingWikiCard() {
  const { state, notify } = useWorkspace();
  const selectedPath = state.agents.find((agent) => agent.id === state.selectedAgentId)?.workspace_path
    ?? state.agents.find((agent) => !agent.hidden_at)?.workspace_path
    ?? '';
  const [typedPath, setTypedPath] = useState<string | null>(null);
  const [pages, setPages] = useState<WikiPageSummaryDto[]>([]);
  const [demoPages, setDemoPages] = useState<WikiPageSummaryDto[]>(INITIAL_DEMO_WIKI_PAGES);
  const [demoDetails, setDemoDetails] = useState<Record<string, WikiPageDetailDto>>(INITIAL_DEMO_WIKI_DETAILS);
  const [selectedPageId, setSelectedPageId] = useState<string | null>(null);
  const [detail, setDetail] = useState<WikiPageDetailDto | null>(null);
  const [loadingPages, setLoadingPages] = useState(false);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [regenerating, setRegenerating] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [scanStatus, setScanStatus] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [copiedReference, setCopiedReference] = useState<string | null>(null);

  const [searchQuery, setSearchQuery] = useState('');
  const [searchNonce, setSearchNonce] = useState(0);
  const [searchResults, setSearchResults] = useState<WikiPageSummaryDto[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [categoryFilter, setCategoryFilter] = useState<'all' | WikiCategory>('all');
  const [viewMode, setViewMode] = useState<'pages' | 'index' | 'log'>('pages');
  const [catalog, setCatalog] = useState<WikiCatalogResponseDto | null>(null);
  const [loadingCatalog, setLoadingCatalog] = useState(false);
  const [lintReport, setLintReport] = useState<WikiLintReportDto | null>(null);
  const [linting, setLinting] = useState(false);

  const [editor, setEditor] = useState<EditorState | null>(null);
  const [savingNote, setSavingNote] = useState(false);
  const [editorError, setEditorError] = useState<string | null>(null);

  const listRequest = useRef(0);
  const detailRequest = useRef(0);
  const regenerateRequest = useRef(0);
  const searchRequest = useRef(0);
  const catalogRequest = useRef(0);
  const lintRequest = useRef(0);
  const saveRequest = useRef(0);
  const activeRepoPath = useRef('');
  const repoPath = (typedPath ?? selectedPath).trim();
  activeRepoPath.current = repoPath;
  const ready = isAbsoluteWorkspacePath(repoPath);
  const live = state.connectionMode === 'live';
  const demo = state.connectionMode === 'demo';
  const canRead = live || demo;

  const copyReference = useCallback(async (reference: string) => {
    if (await copyText(reference)) {
      setCopiedReference(reference);
      window.setTimeout(() => setCopiedReference((current) => (current === reference ? null : current)), 1400);
      notify(`Copied ${reference}`, 'success');
    } else {
      notify(`Could not copy. The citation is ${reference}`, 'info');
    }
  }, [notify]);

  const loadPage = useCallback(async (pageId: string) => {
    const request = ++detailRequest.current;
    setSelectedPageId(pageId);
    setDetailError(null);
    setViewMode('pages');
    if (demo) {
      setLoadingDetail(false);
      const page = demoDetails[pageId] ?? null;
      setDetail(page);
      if (!page) setDetailError('This demo wiki page is not available.');
      return;
    }
    setLoadingDetail(true);
    try {
      const page = await api.getWikiPage(pageId);
      if (request !== detailRequest.current) return;
      setDetail(page);
    } catch (loadError) {
      if (request !== detailRequest.current) return;
      setDetail(null);
      setDetailError(errorMessage(loadError, 'Unable to load this wiki page.'));
    } finally {
      if (request === detailRequest.current) setLoadingDetail(false);
    }
  }, [demo, demoDetails]);

  const loadPages = useCallback(async (selectFirst = false) => {
    if (!ready || !canRead) return false;
    if (demo) {
      setError(null);
      setPages(demoPages);
      if (selectFirst && demoPages[0]) void loadPage(demoPages[0].id);
      return true;
    }
    const request = ++listRequest.current;
    setLoadingPages(true);
    setError(null);
    try {
      const result = await api.getWikiPages(repoPath);
      if (request !== listRequest.current) return false;
      setPages(result.pages);
      if (selectFirst && result.pages[0]) void loadPage(result.pages[0].id);
      return true;
    } catch (loadError) {
      if (request !== listRequest.current) return false;
      setPages([]);
      setError(errorMessage(loadError, 'Unable to load the living wiki.'));
      return false;
    } finally {
      if (request === listRequest.current) setLoadingPages(false);
    }
  }, [canRead, demo, demoPages, loadPage, ready, repoPath]);

  const loadCatalog = useCallback(async () => {
    if (!ready || !canRead) return;
    if (demo) {
      setCatalog(buildDemoCatalog(demoPages));
      return;
    }
    const request = ++catalogRequest.current;
    setLoadingCatalog(true);
    try {
      const result = await api.getWikiCatalog(repoPath);
      if (request !== catalogRequest.current) return;
      setCatalog(result);
    } catch (catalogError) {
      if (request !== catalogRequest.current) return;
      setError(errorMessage(catalogError, 'Unable to load the wiki catalog and change log.'));
    } finally {
      if (request === catalogRequest.current) setLoadingCatalog(false);
    }
  }, [canRead, demo, demoPages, ready, repoPath]);

  useEffect(() => {
    listRequest.current += 1;
    detailRequest.current += 1;
    regenerateRequest.current += 1;
    searchRequest.current += 1;
    catalogRequest.current += 1;
    lintRequest.current += 1;
    saveRequest.current += 1;
    setLoadingPages(false);
    setLoadingDetail(false);
    setLoadingCatalog(false);
    setSearching(false);
    setRegenerating(false);
    setLinting(false);
    setSavingNote(false);
    setDetail(null);
    setDetailError(null);
    setSelectedPageId(null);
    setSearchResults(null);
    setLintReport(null);
    setCatalog(null);
    if (!canRead || !ready) {
      setPages([]);
      setError(null);
      return;
    }
    const timer = window.setTimeout(() => void loadPages(true), typedPath === null ? 0 : 250);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [canRead, ready, repoPath, typedPath]);

  useEffect(() => {
    const trimmed = searchQuery.trim();
    if (!trimmed) {
      searchRequest.current += 1;
      setSearchResults(null);
      setSearching(false);
      return;
    }
    if (!ready || !canRead) return;
    if (demo) {
      const q = trimmed.toLowerCase();
      setSearchResults(
        demoPages.filter((page) => {
          if (categoryFilter !== 'all' && (page.category ?? 'architecture') !== categoryFilter) return false;
          const body = demoDetails[page.id]?.body_md ?? '';
          const haystack = `${page.page_key} ${page.title} ${page.purpose ?? ''} ${(page.tags ?? []).join(' ')} ${body}`.toLowerCase();
          return haystack.includes(q);
        }),
      );
      return;
    }
    const token = ++searchRequest.current;
    setSearching(true);
    const timer = window.setTimeout(() => {
      void api.searchWiki({
        repoPath,
        q: trimmed,
        category: categoryFilter === 'all' ? null : categoryFilter,
        limit: 40,
      }).then((res) => {
        if (token !== searchRequest.current) return;
        setSearchResults(res.results.map((r) => ({
          id: r.id,
          repo_index_id: r.repo_index_id,
          page_key: r.page_key,
          title: r.title,
          purpose: r.purpose,
          wiki_layer: r.wiki_layer,
          category: r.category,
          markdown_path: r.markdown_path,
          tags: r.tags,
          wikilinks: r.wikilinks,
          stale: r.stale,
          generated_at: r.generated_at,
        })));
      }).catch((searchError) => {
        if (token !== searchRequest.current) return;
        setError(errorMessage(searchError, 'Unable to search the wiki.'));
      }).finally(() => {
        if (token === searchRequest.current) setSearching(false);
      });
    }, 180);
    return () => window.clearTimeout(timer);
  }, [canRead, categoryFilter, demo, demoDetails, demoPages, ready, repoPath, searchNonce, searchQuery]);

  const displayedPages = useMemo(() => {
    const base = searchResults ?? pages;
    if (categoryFilter === 'all') return base;
    return base.filter((page) => (page.category ?? 'architecture') === categoryFilter);
  }, [categoryFilter, pages, searchResults]);

  const regenerate = async () => {
    if (!live) {
      setError('Connect to the daemon before regenerating the living wiki.');
      return;
    }
    if (!ready) {
      setError('Enter an absolute repository path before regenerating the wiki.');
      return;
    }
    const targetPath = repoPath;
    const regenToken = ++regenerateRequest.current;
    listRequest.current += 1;
    detailRequest.current += 1;
    setRegenerating(true);
    setError(null);
    try {
      const result = await api.regenerateWiki(targetPath);
      if (regenToken !== regenerateRequest.current || activeRepoPath.current !== targetPath) return;
      notify(`Living wiki regenerated with ${result.page_count} page${result.page_count === 1 ? '' : 's'}.`, 'success');
      if (searchQuery.trim()) setSearchNonce((n) => n + 1);
      await loadPages(true);
    } catch (regenerateError) {
      if (regenToken !== regenerateRequest.current) return;
      const message = errorMessage(regenerateError, 'Unable to regenerate the living wiki.');
      setError(message);
      notify(message, 'error');
    } finally {
      if (regenToken === regenerateRequest.current) setRegenerating(false);
    }
  };

  const scanRepoIndex = async () => {
    if (!live) {
      setScanStatus('Connect to the daemon before scanning the repository index.');
      return;
    }
    if (!ready) {
      setScanStatus('Enter an absolute repository path before scanning.');
      return;
    }
    setScanning(true);
    setScanStatus(null);
    setError(null);
    try {
      const result = await api.scanRepoIndex(repoPath);
      const message = isOfflineQueueReceipt(result)
        ? 'Offline — repo index scan will replay after reconnect.'
        : `Repo index scan complete: ${result.file_count} files · ${result.symbol_count} symbols · ${result.edge_count} edges · ${result.chunk_count} chunks · ${result.recipe_count} recipes${result.cache_hit ? ' · cache hit' : ''}.`;
      setScanStatus(message);
      notify(message, 'success');
    } catch (scanError) {
      const message = errorMessage(scanError, 'Unable to scan the repository index.');
      setScanStatus(message);
      notify(message, 'error');
    } finally {
      setScanning(false);
    }
  };

  const runLint = async () => {
    if (!ready || !canRead) return;
    setError(null);
    if (demo) {
      setLintReport(buildDemoLint(demoPages, demoDetails));
      notify('Demo wiki lint finished.', 'info');
      return;
    }
    const targetPath = repoPath;
    const token = ++lintRequest.current;
    setLinting(true);
    try {
      const report = await api.lintWiki(targetPath);
      if (token !== lintRequest.current || activeRepoPath.current !== targetPath) return;
      setLintReport(report);
      notify(`Wiki lint found ${report.issues.length} issue${report.issues.length === 1 ? '' : 's'}.`, report.issues.length ? 'info' : 'success');
      if (searchQuery.trim()) setSearchNonce((n) => n + 1);
      await loadPages(false);
    } catch (lintError) {
      if (token !== lintRequest.current || activeRepoPath.current !== targetPath) return;
      const message = errorMessage(lintError, 'Unable to lint the wiki.');
      setError(message);
      notify(message, 'error');
    } finally {
      if (token === lintRequest.current) setLinting(false);
    }
  };

  const saveNote = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!editor) return;
    const key = editor.pageKey.trim();
    const title = editor.title.trim();
    const purpose = editor.purpose.trim();
    if (!key || !title || !purpose) {
      setEditorError('Page key, title, and purpose are required.');
      return;
    }
    const tags = editor.tagsText
      .split(',')
      .map((t) => t.trim())
      .filter(Boolean);
    const sources = editor.sourcesText
      .split('\n')
      .map((line) => line.trim())
      .filter(Boolean);
    setEditorError(null);

    if (demo) {
      const id = `demo_wiki_${key}`;
      const summary: WikiPageSummaryDto = {
        id,
        repo_index_id: 'demo_index',
        page_key: key,
        title,
        purpose,
        generated_at: new Date().toISOString(),
        source_count: sources.length,
        stale: false,
        wiki_layer: 'LLM_COMPILED',
        category: editor.category,
        markdown_path: `.opensui/wiki/${editor.category}/${key}.md`,
        tags,
        wikilinks: [],
      };
      const parsedSources: WikiPageSourceDto[] = sources.map((entry) => ({ file_path: entry }));
      const full: WikiPageDetailDto = { ...summary, body_md: editor.bodyMd, sources: parsedSources };
      setDemoPages((prev) => {
        const next = prev.filter((p) => p.page_key !== key);
        return [summary, ...next];
      });
      setDemoDetails((prev) => ({ ...prev, [id]: full }));
      setPages((prev) => {
        const next = prev.filter((p) => p.page_key !== key);
        return [summary, ...next];
      });
      setSelectedPageId(id);
      setDetail(full);
      setEditor(null);
      setViewMode('pages');
      notify(`Saved demo note ${key}.`, 'success');
      return;
    }

    if (!ready) {
      setEditorError('Enter an absolute repository path before saving.');
      return;
    }
    const targetPath = repoPath;
    const token = ++saveRequest.current;
    setSavingNote(true);
    try {
      const saved = await api.upsertWikiPage({
        repo_path: targetPath,
        page_key: key,
        title,
        category: editor.category,
        purpose,
        body_md: editor.bodyMd,
        tags,
        sources,
      });
      if (token !== saveRequest.current || activeRepoPath.current !== targetPath) return;
      setDetail(saved);
      setSelectedPageId(saved.id);
      setEditor(null);
      setViewMode('pages');
      if (searchQuery.trim()) setSearchNonce((n) => n + 1);
      else setSearchResults(null);
      notify(`Saved LLM wiki note ${saved.page_key}.`, 'success');
      await loadPages(false);
    } catch (saveError) {
      if (token !== saveRequest.current || activeRepoPath.current !== targetPath) return;
      setEditorError(errorMessage(saveError, 'Unable to save the wiki note.'));
    } finally {
      if (token === saveRequest.current) setSavingNote(false);
    }
  };

  const openCatalogView = (mode: 'index' | 'log') => {
    setViewMode(mode);
    void loadCatalog();
  };

  const markdown = detail ? pageMarkdown(detail) : '';
  const parts = useMemo(() => splitMermaidBlocks(markdown), [markdown]);
  const hasMermaid = parts.some((part) => part.kind === 'mermaid' && part.content.trim());
  const separateDiagram = detail?.diagram_mermaid?.trim() ?? '';
  const sources = detail?.sources ?? [];

  return (
    <section className="card min-w-0 p-4" aria-labelledby="living-wiki-title">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 id="living-wiki-title" className="section-title flex items-center gap-2">
            <Library className="size-4 text-accent" /> Living repo wiki
          </h2>
          <div className="hint mt-0.5">Layer 1 code maps + Layer 2 Git-backed LLM notes with FTS5 search, citations, and zero-LLM lint.</div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <span className="chip tabular-nums" data-tone="accent">{pages.length} page{pages.length === 1 ? '' : 's'}</span>
          <button
            type="button"
            onClick={() => { setEditorError(null); setEditor(emptyEditor()); }}
            disabled={!canRead}
            className="outline-button h-9"
          >
            <Plus className="size-3.5" /> New note
          </button>
        </div>
      </div>

      <div className="mt-3 grid gap-2.5 md:grid-cols-[minmax(0,1fr)_auto]">
        <label className="field-label">Repository path
          <input
            value={typedPath ?? selectedPath}
            onChange={(event) => setTypedPath(event.target.value)}
            placeholder="/absolute/path/to/repo"
            spellCheck={false}
            className="field min-h-11 font-mono placeholder:font-sans md:min-h-9"
          />
        </label>
        <div className="flex flex-wrap items-end gap-2 max-md:w-full">
          <button type="button" onClick={() => void loadPages(true)} disabled={!ready || !canRead || loadingPages} className="outline-button h-11 max-md:w-full md:h-9">
            <RefreshCw className={cx('size-3.5', loadingPages && 'animate-spin')} /> Refresh
          </button>
          <button type="button" onClick={() => void scanRepoIndex()} disabled={!ready || !live || scanning} className="outline-button h-11 max-md:w-full md:h-9">
            <ScanSearch className={cx('size-3.5', scanning && 'animate-pulse')} /> {scanning ? 'Scanning…' : 'Scan repo index'}
          </button>
          <button type="button" onClick={() => void runLint()} disabled={!ready || !canRead || linting} className="outline-button h-11 max-md:w-full md:h-9">
            <ShieldCheck className={cx('size-3.5', linting && 'animate-pulse')} /> {linting ? 'Linting…' : 'Lint wiki'}
          </button>
          <button type="button" onClick={() => void regenerate()} disabled={!ready || !live || regenerating} className="cute-button h-11 max-md:w-full md:h-9">
            <Sparkles className={cx('size-3.5', regenerating && 'animate-pulse')} /> {regenerating ? 'Regenerating…' : 'Regenerate wiki'}
          </button>
        </div>
      </div>

      {!ready && <p className="hint mt-2">Choose a droplet workspace or type an absolute repository path. Relative paths are never guessed.</p>}
      {!live && (
        <p className="inset mt-3 flex items-start gap-2 px-3 py-2 text-[13px] text-ink-2">
          <CloudOff className="mt-0.5 size-4 shrink-0 text-ink-3" />
          <span>{demo ? 'Demo wiki pages support local search, lint, catalog, and draft notes. Connect to the daemon to scan or regenerate this repository.' : 'The living wiki loads after the daemon connection is live.'}</span>
        </p>
      )}
      {scanStatus && <p role="status" className="hint mt-2 rounded-lg bg-sunken px-2.5 py-1.5 break-words">{scanStatus}</p>}
      {error && <InlineError title="Couldn’t load the living wiki" detail={error} busy={loadingPages} onRetry={() => void loadPages(true)} className="mt-3" />}

      <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
        <div className="relative min-w-[200px] flex-1 max-w-md">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-ink-3" />
          <input
            aria-label="Search wiki"
            value={searchQuery}
            onChange={(event) => setSearchQuery(event.target.value)}
            placeholder="Search wiki pages, tags, or Thai/Unicode…"
            className="field h-9 w-full pl-8 text-[13px]"
          />
          {searching && <span className="hint absolute top-1/2 right-2.5 -translate-y-1/2 text-[11px]">…</span>}
        </div>
        <div className="flex flex-wrap items-center gap-1" role="group" aria-label="Wiki view toggle">
          <button type="button" aria-pressed={viewMode === 'pages'} onClick={() => setViewMode('pages')} className={cx('pill h-8 px-2.5 text-[12px]', viewMode === 'pages' && 'bg-accent-soft text-accent')}>
            <BookOpen className="size-3.5" /> Pages
          </button>
          <button type="button" aria-pressed={viewMode === 'index'} onClick={() => openCatalogView('index')} className={cx('pill h-8 px-2.5 text-[12px]', viewMode === 'index' && 'bg-accent-soft text-accent')}>
            <FileText className="size-3.5" /> index.md
          </button>
          <button type="button" aria-pressed={viewMode === 'log'} onClick={() => openCatalogView('log')} className={cx('pill h-8 px-2.5 text-[12px]', viewMode === 'log' && 'bg-accent-soft text-accent')}>
            <History className="size-3.5" /> log.md
          </button>
        </div>
      </div>

      <div className="mt-2.5 flex flex-wrap gap-1.5" role="group" aria-label="Wiki categories">
        {CATEGORY_FILTERS.map((cat) => (
          <button
            key={cat.id}
            type="button"
            aria-pressed={categoryFilter === cat.id}
            onClick={() => setCategoryFilter(cat.id)}
            className={cx(
              'chip cursor-pointer transition-colors',
              categoryFilter === cat.id ? 'ring-1 ring-accent' : 'opacity-80 hover:opacity-100',
            )}
            data-tone={categoryFilter === cat.id ? 'accent' : 'neutral'}
          >
            {cat.label}
          </button>
        ))}
      </div>

      {lintReport && (
        <section aria-label="Wiki lint report" className="mt-3 rounded-xl border border-line bg-sunken p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-[13px] font-semibold text-ink">
              {lintReport.issues.length === 0 ? (
                <CheckCircle2 className="size-4 text-good" />
              ) : (
                <AlertTriangle className="size-4 text-warn" />
              )}
              <span>
                Lint: {lintReport.checked_pages} page{lintReport.checked_pages === 1 ? '' : 's'} checked · {lintReport.issues.length} issue{lintReport.issues.length === 1 ? '' : 's'} · {lintReport.stale_count} stale
              </span>
            </div>
            <button type="button" onClick={() => setLintReport(null)} className="pill h-6 px-2 text-[11px]" aria-label="Dismiss lint report">
              <X className="size-3" />
            </button>
          </div>
          {lintReport.issues.length > 0 && (
            <ul className="mt-2 space-y-1.5">
              {lintReport.issues.map((issue, idx) => (
                <li key={`${issue.kind}-${issue.page_key}-${issue.target ?? ''}-${idx}`} className="flex flex-wrap items-center gap-2 rounded-lg bg-surface px-2.5 py-1.5 text-[12px]">
                  <span className="chip shrink-0" data-tone={issue.severity === 'error' ? 'bad' : 'warn'}>{lintKindLabel(issue.kind)}</span>
                  <span className="font-mono text-[11px] font-semibold text-ink">{issue.page_key}</span>
                  <span className="min-w-0 break-words text-ink-2">{issue.detail}</span>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      {viewMode === 'index' && (
        <div className="mt-4 min-w-0 rounded-xl border border-line bg-surface p-3.5" aria-label="Wiki catalog index.md">
          {loadingCatalog && <p role="status" className="hint">Loading index.md…</p>}
          {!loadingCatalog && catalog && (
            <Markdown source={catalog.index_md} onCitation={(reference) => void copyReference(reference)} />
          )}
          {!loadingCatalog && !catalog && <p className="hint">No catalog loaded yet.</p>}
        </div>
      )}

      {viewMode === 'log' && (
        <div className="mt-4 min-w-0 rounded-xl border border-line bg-surface p-3.5" aria-label="Wiki change log.md">
          {loadingCatalog && <p role="status" className="hint">Loading log.md…</p>}
          {!loadingCatalog && catalog && (
            <div className="space-y-2">
              {catalog.recent_log.length > 0 ? (
                <ul className="divide-y divide-line">
                  {catalog.recent_log.map((entry) => (
                    <li key={entry.id} className="flex flex-wrap items-center gap-2 py-2 text-[12px]">
                      <span className="chip shrink-0" data-tone={entry.action === 'LINT' ? 'accent' : 'good'}>{entry.action}</span>
                      {entry.page_key && <span className="font-mono text-[11px] font-semibold text-ink">{entry.page_key}</span>}
                      <span className="min-w-0 flex-1 break-words text-ink-2">{entry.summary}</span>
                      <span className="hint text-[11px]">{timeAgo(entry.created_at)}</span>
                    </li>
                  ))}
                </ul>
              ) : (
                <Markdown source={catalog.log_md} onCitation={(reference) => void copyReference(reference)} />
              )}
            </div>
          )}
          {!loadingCatalog && !catalog && <p className="hint">No change log entries yet.</p>}
        </div>
      )}

      {viewMode === 'pages' && (
        <div className="mt-4 grid min-w-0 items-start gap-4 lg:grid-cols-[280px_minmax(0,1fr)]">
          <div className="min-w-0">
            <div className="eyebrow">Wiki pages</div>
            {displayedPages.length > 0 && (
              <div className="chat-scroll mt-2 max-h-[420px] divide-y divide-line overflow-y-auto rounded-xl border border-line bg-surface max-md:max-h-72">
                {displayedPages.map((page) => {
                  const active = selectedPageId === page.id;
                  const isLlm = page.wiki_layer === 'LLM_COMPILED';
                  return (
                    <button
                      key={page.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => void loadPage(page.id)}
                      className={cx('block min-h-11 w-full px-3 py-2.5 text-left transition-colors hover:bg-hover', active && 'bg-accent-soft')}
                    >
                      <span className="flex items-start justify-between gap-2">
                        <span className="min-w-0 break-words text-[13px] font-semibold text-ink">{page.title}</span>
                        <span className="flex shrink-0 items-center gap-1">
                          <span className="chip" data-tone={isLlm ? 'accent' : 'neutral'}>{layerBadgeLabel(page)}</span>
                          {page.stale && <span className="chip" data-tone="warn">stale</span>}
                        </span>
                      </span>
                      <span className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px] text-ink-3">
                        <span className="break-all">{page.page_key}</span>
                        {page.category && <span>{page.category}</span>}
                        {typeof page.source_count === 'number' && <span>{page.source_count} citation{page.source_count === 1 ? '' : 's'}</span>}
                        {page.generated_at && <span>{timeAgo(page.generated_at)}</span>}
                      </span>
                    </button>
                  );
                })}
              </div>
            )}
            {loadingPages && <p role="status" className="hint mt-2">Loading wiki pages…</p>}
            {!loadingPages && displayedPages.length === 0 && ready && canRead && !error && (
              <div className="mt-2 rounded-xl border border-dashed border-line-strong p-3 text-center">
                <BookOpen className="mx-auto size-5 text-ink-3" />
                <p className="hint mt-1">
                  {searchQuery.trim() || categoryFilter !== 'all'
                    ? 'No pages match your search or category filter.'
                    : 'No generated pages yet. Regenerate the wiki or create an LLM note.'}
                </p>
              </div>
            )}
          </div>

          <div className="min-w-0 rounded-xl border border-line bg-surface p-3.5">
            {loadingDetail && <p role="status" className="hint">Opening the cited page…</p>}
            {detailError && <p role="alert" className="rounded-xl bg-bad-soft px-3 py-2 text-[13px] break-words text-bad">{detailError}</p>}
            {!loadingDetail && !detail && !detailError && (
              <EmptyState title={canRead ? 'Choose a wiki page' : 'Connect to open the living wiki'} mascot="curious" className="border-none shadow-none">
                {canRead
                  ? 'Architecture notes, citations, and diagrams appear here without ever injecting daemon HTML.'
                  : 'The read-only demo shows the shape of the wiki; a live daemon generates pages for this repository.'}
              </EmptyState>
            )}
            {detail && !loadingDetail && (
              <article className="min-w-0">
                <div className="flex flex-wrap items-start justify-between gap-2 border-b border-line pb-3">
                  <div className="min-w-0 flex-1">
                    <h3 className="section-title flex min-w-0 items-center gap-2">
                      <FileText className="size-4 shrink-0 text-iris" />
                      <span className="min-w-0 break-words">{detail.title}</span>
                    </h3>
                    {detail.purpose && <p className="hint mt-0.5 break-words">{detail.purpose}</p>}
                  </div>
                  <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                    <span className="chip" data-tone={detail.wiki_layer === 'LLM_COMPILED' ? 'accent' : 'neutral'}>{layerBadgeLabel(detail)}</span>
                    {detail.category && <span className="chip" data-tone="neutral">{detail.category}</span>}
                    <span className="chip" data-tone={detail.stale ? 'warn' : 'good'}>{detail.stale ? 'stale' : 'current'}</span>
                    <button
                      type="button"
                      onClick={() => { setEditorError(null); setEditor(editorFromDetail(detail)); }}
                      className="outline-button h-7 px-2 text-[11px]"
                    >
                      <Edit3 className="size-3" /> Edit
                    </button>
                  </div>
                </div>

                {detail.tags && detail.tags.length > 0 && (
                  <div className="mt-2.5 flex flex-wrap gap-1.5">
                    {detail.tags.map((tag) => (
                      <span key={tag} className="chip" data-tone="neutral">#{tag}</span>
                    ))}
                  </div>
                )}

                {sources.length > 0 && (
                  <div className="mt-3 min-w-0">
                    <div className="eyebrow">File citations</div>
                    <div className="mt-1.5 flex flex-wrap gap-1.5">
                      {sources.map((source, sourceIndex) => {
                        const reference = wikiSourceReference(source);
                        return (
                          <span key={`${reference}-${source.symbol_id ?? ''}-${sourceIndex}`} className="inline-flex min-w-0 items-center gap-1">
                            <CitationBadge reference={reference} onCitation={(value) => void copyReference(value)} />
                            {copiedReference === reference && <Check className="size-3 shrink-0 text-good" aria-label="Copied" />}
                          </span>
                        );
                      })}
                    </div>
                  </div>
                )}

                <div className="mt-3 min-w-0 space-y-3">
                  {parts.map((part, index) => part.kind === 'mermaid' ? (
                    <MermaidDiagram key={`mermaid-${index}`} source={part.content} />
                  ) : (
                    <Markdown key={`markdown-${index}`} source={part.content} onCitation={(reference) => void copyReference(reference)} />
                  ))}
                  {!hasMermaid && separateDiagram && <MermaidDiagram source={separateDiagram} />}
                  {!markdown.trim() && !separateDiagram && <p className="hint">This page has no markdown body yet.</p>}
                </div>
              </article>
            )}
          </div>
        </div>
      )}

      {editor && (
        <div role="dialog" aria-modal="true" aria-labelledby="wiki-editor-title" className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4 backdrop-blur-xs">
          <form onSubmit={(event) => void saveNote(event)} className="card max-h-[90vh] w-full max-w-2xl overflow-y-auto p-4 shadow-xl">
            <div className="flex items-start justify-between gap-3">
              <div>
                <h3 id="wiki-editor-title" className="section-title">{editor.isNew ? 'New LLM wiki note' : `Edit ${editor.pageKey}`}</h3>
                <p className="hint mt-0.5">Saved as redacted Obsidian-compatible Markdown under <code>.opensui/wiki/&lt;category&gt;/&lt;page_key&gt;.md</code>.</p>
              </div>
              <button type="button" onClick={() => setEditor(null)} className="pill h-8 w-8 p-0" aria-label="Close editor">
                <X className="size-4" />
              </button>
            </div>

            {editorError && <p role="alert" className="mt-3 rounded-lg bg-bad-soft px-3 py-2 text-[12px] text-bad">{editorError}</p>}

            <div className="mt-3 grid gap-3 sm:grid-cols-2">
              <label className="field-label">Title
                <input
                  value={editor.title}
                  onChange={(event) => {
                    const nextTitle = event.target.value;
                    setEditor((prev) => prev ? {
                      ...prev,
                      title: nextTitle,
                      pageKey: prev.keyTouched ? prev.pageKey : slugifyKey(nextTitle),
                    } : prev);
                  }}
                  placeholder="Auth session flow"
                  className="field h-9"
                  required
                />
              </label>
              <label className="field-label">Page key
                <input
                  value={editor.pageKey}
                  onChange={(event) => setEditor((prev) => prev ? { ...prev, pageKey: event.target.value, keyTouched: true } : prev)}
                  placeholder="auth-session-flow"
                  readOnly={!editor.isNew}
                  className="field h-9 font-mono"
                  required
                />
              </label>
              <label className="field-label">Category
                <select
                  value={editor.category}
                  onChange={(event) => setEditor((prev) => prev ? { ...prev, category: event.target.value as WikiCategory } : prev)}
                  className="field h-9"
                >
                  {CATEGORY_OPTIONS.map((opt) => (
                    <option key={opt.id} value={opt.id}>{opt.label}</option>
                  ))}
                </select>
              </label>
              <label className="field-label">Tags (comma-separated)
                <input
                  value={editor.tagsText}
                  onChange={(event) => setEditor((prev) => prev ? { ...prev, tagsText: event.target.value } : prev)}
                  placeholder="security, auth, sqlite"
                  className="field h-9"
                />
              </label>
            </div>

            <label className="field-label mt-3 block">Purpose
              <input
                value={editor.purpose}
                onChange={(event) => setEditor((prev) => prev ? { ...prev, purpose: event.target.value } : prev)}
                placeholder="One-line summary shown in index.md and context packs"
                className="field h-9"
                required
              />
            </label>

            <label className="field-label mt-3 block">Source citations (one path or path:start-end per line)
              <textarea
                value={editor.sourcesText}
                onChange={(event) => setEditor((prev) => prev ? { ...prev, sourcesText: event.target.value } : prev)}
                rows={2}
                placeholder={'crates/opensui-index/src/llm_wiki.rs:1-40\ncrates/opensui-server/src/lib.rs'}
                className="field font-mono text-[12px]"
              />
            </label>

            <div className="mt-3">
              <div className="flex items-center justify-between gap-2">
                <span className="field-label">Markdown body</span>
                <div className="flex gap-1">
                  <button type="button" onClick={() => setEditor((prev) => prev ? { ...prev, preview: false } : prev)} className={cx('pill h-7 px-2 text-[11px]', !editor.preview && 'bg-accent-soft text-accent')}>Write</button>
                  <button type="button" onClick={() => setEditor((prev) => prev ? { ...prev, preview: true } : prev)} className={cx('pill h-7 px-2 text-[11px]', editor.preview && 'bg-accent-soft text-accent')}>Preview</button>
                </div>
              </div>
              {editor.preview ? (
                <div className="mt-1.5 min-h-36 rounded-xl border border-line bg-sunken p-3">
                  <Markdown source={editor.bodyMd || '_Nothing to preview yet._'} />
                </div>
              ) : (
                <textarea
                  aria-label="Markdown body"
                  value={editor.bodyMd}
                  onChange={(event) => setEditor((prev) => prev ? { ...prev, bodyMd: event.target.value } : prev)}
                  rows={7}
                  placeholder="Write grounded notes using [[wikilinks]] and optional ```mermaid blocks…"
                  className="field mt-1.5 font-mono text-[12px]"
                />
              )}
            </div>

            <div className="mt-4 flex flex-wrap justify-end gap-2">
              <button type="button" onClick={() => setEditor(null)} className="outline-button h-9">Cancel</button>
              <button type="submit" disabled={savingNote} className="cute-button h-9">
                {savingNote ? 'Saving…' : 'Save note'}
              </button>
            </div>
          </form>
        </div>
      )}
    </section>
  );
}
