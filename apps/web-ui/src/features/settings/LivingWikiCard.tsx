import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { BookOpen, Check, FileText, Library, RefreshCw, ScanSearch, Sparkles } from 'lucide-react';
import { CitationBadge, Markdown } from '../../components/ui/Markdown';
import { EmptyState } from '../../components/ui/EmptyState';
import { api, isOfflineQueueReceipt } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { isAbsoluteWorkspacePath } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { WikiPageDetailDto, WikiPageSourceDto, WikiPageSummaryDto } from '../../types/protocol';
import { MermaidDiagram, splitMermaidBlocks } from './MermaidDiagram';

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

export function LivingWikiCard() {
  const { state, notify } = useWorkspace();
  const selectedPath = state.agents.find((agent) => agent.id === state.selectedAgentId)?.workspace_path
    ?? state.agents.find((agent) => !agent.hidden_at)?.workspace_path
    ?? '';
  const [typedPath, setTypedPath] = useState<string | null>(null);
  const [pages, setPages] = useState<WikiPageSummaryDto[]>([]);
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
  const listRequest = useRef(0);
  const detailRequest = useRef(0);
  const regenerateRequest = useRef(0);
  const repoPath = (typedPath ?? selectedPath).trim();
  const ready = isAbsoluteWorkspacePath(repoPath);
  const live = state.connectionMode === 'live';

  const copyReference = useCallback(async (reference: string) => {
    try {
      await navigator.clipboard.writeText(reference);
      setCopiedReference(reference);
      window.setTimeout(() => setCopiedReference((current) => (current === reference ? null : current)), 1400);
      notify(`Copied ${reference}`, 'success');
    } catch {
      notify(`Could not copy. The citation is ${reference}`, 'info');
    }
  }, [notify]);

  const loadPage = useCallback(async (pageId: string) => {
    const request = ++detailRequest.current;
    setSelectedPageId(pageId);
    setLoadingDetail(true);
    setDetailError(null);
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
  }, []);

  const loadPages = useCallback(async (selectFirst = false) => {
    if (!ready || !live) return false;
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
  }, [live, loadPage, ready, repoPath]);

  useEffect(() => {
    listRequest.current += 1;
    detailRequest.current += 1;
    regenerateRequest.current += 1;
    setLoadingPages(false);
    setLoadingDetail(false);
    setRegenerating(false);
    setDetail(null);
    setDetailError(null);
    setSelectedPageId(null);
    if (!live || !ready) {
      setPages([]);
      setError(null);
      return;
    }
    const timer = window.setTimeout(() => void loadPages(true), typedPath === null ? 0 : 250);
    return () => window.clearTimeout(timer);
  }, [live, loadPages, ready, repoPath, typedPath]);

  const regenerate = async () => {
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
      if (regenToken !== regenerateRequest.current) return;
      setPages(result.pages);
      notify(`Living wiki regenerated with ${result.page_count} page${result.page_count === 1 ? '' : 's'}.`, 'success');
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

  const markdown = detail ? pageMarkdown(detail) : '';
  const parts = useMemo(() => splitMermaidBlocks(markdown), [markdown]);
  const hasMermaid = parts.some((part) => part.kind === 'mermaid' && part.content.trim());
  const separateDiagram = detail?.diagram_mermaid?.trim() ?? '';
  const sources = detail?.sources ?? [];

  return (
    <section className="card p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 className="section-title flex items-center gap-2"><Library className="size-4 text-accent" /> Living Repo Wiki</h2>
          <div className="hint mt-0.5">Generated architecture pages with file citations and safe Mermaid diagrams.</div>
        </div>
        <span className="chip tabular-nums" data-tone="accent">{pages.length} page{pages.length === 1 ? '' : 's'}</span>
      </div>

      <div className="mt-3 grid gap-2.5 md:grid-cols-[minmax(0,1fr)_auto]">
        <label className="field-label">Repository path
          <input
            value={typedPath ?? selectedPath}
            onChange={(event) => setTypedPath(event.target.value)}
            placeholder="/absolute/path/to/repo"
            spellCheck={false}
            className="field font-mono"
          />
        </label>
        <div className="flex items-end gap-2">
          <button type="button" onClick={() => void loadPages(true)} disabled={!ready || !live || loadingPages} className="outline-button h-9">
            <RefreshCw className={cx('size-3.5', loadingPages && 'animate-spin')} /> Refresh
          </button>
          <button type="button" onClick={() => void scanRepoIndex()} disabled={!ready || !live || scanning} className="outline-button h-9">
            <ScanSearch className={cx('size-3.5', scanning && 'animate-pulse')} /> {scanning ? 'Scanning…' : 'Scan Repo Index'}
          </button>
          <button type="button" onClick={() => void regenerate()} disabled={!ready || !live || regenerating} className="cute-button h-9">
            <Sparkles className={cx('size-3.5', regenerating && 'animate-pulse')} /> {regenerating ? 'Regenerating…' : 'Regenerate Wiki'}
          </button>
        </div>
      </div>
      {!ready && <p className="hint mt-2">Choose a droplet workspace or type an absolute repository path. Relative paths are never guessed.</p>}
      {!live && <p className="hint mt-2">The living wiki loads after the daemon connection is live.</p>}
      {scanStatus && <p role="status" className="hint mt-2 rounded-lg bg-sunken px-2.5 py-1.5">{scanStatus}</p>}
      {error && (
        <div className="inset mt-3 flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-[13px] text-bad">
          <span>{error}</span>
          <button type="button" onClick={() => void loadPages(true)} className="ghost-button h-7 px-2">Retry</button>
        </div>
      )}

      <div className="mt-4 grid items-start gap-4 lg:grid-cols-[280px_minmax(0,1fr)]">
        <div className="min-w-0">
          <div className="eyebrow">Wiki pages</div>
          <div className="mt-2 divide-y divide-line overflow-hidden rounded-xl border border-line bg-surface">
            {pages.map((page) => {
              const active = selectedPageId === page.id;
              return (
                <button
                  key={page.id}
                  type="button"
                  aria-pressed={active}
                  onClick={() => void loadPage(page.id)}
                  className={cx('block w-full px-3 py-2.5 text-left transition-colors hover:bg-hover', active && 'bg-accent-soft')}
                >
                  <span className="flex items-center justify-between gap-2">
                    <span className="min-w-0 truncate text-[13px] font-semibold text-ink">{page.title}</span>
                    {page.stale && <span className="chip shrink-0" data-tone="warn">stale</span>}
                  </span>
                  <span className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px] text-ink-3">
                    <span>{page.page_key}</span>
                    {typeof page.source_count === 'number' && <span>{page.source_count} citation{page.source_count === 1 ? '' : 's'}</span>}
                    {page.generated_at && <span>{timeAgo(page.generated_at)}</span>}
                  </span>
                </button>
              );
            })}
          </div>
          {loadingPages && <p className="hint mt-2">Loading wiki pages…</p>}
          {!loadingPages && pages.length === 0 && ready && live && !error && (
            <div className="mt-2 rounded-xl border border-dashed border-line-strong p-3 text-center">
              <BookOpen className="mx-auto size-5 text-ink-3" />
              <p className="hint mt-1">No generated pages yet. Regenerate the wiki after indexing this repository.</p>
            </div>
          )}
        </div>

        <div className="min-w-0 rounded-xl border border-line bg-surface p-3.5">
          {loadingDetail && <p className="hint">Opening the cited page…</p>}
          {detailError && <p className="inset px-3 py-2 text-[13px] text-bad">{detailError}</p>}
          {!loadingDetail && !detail && !detailError && (
            <EmptyState title="Choose a wiki page" mascot="curious" className="border-none shadow-none">
              Architecture notes, citations, and diagrams appear here without ever injecting daemon HTML.
            </EmptyState>
          )}
          {detail && !loadingDetail && (
            <article className="min-w-0">
              <div className="flex flex-wrap items-start justify-between gap-2 border-b border-line pb-3">
                <div className="min-w-0">
                  <h3 className="section-title flex items-center gap-2"><FileText className="size-4 text-iris" /> {detail.title}</h3>
                  {detail.purpose && <p className="hint mt-0.5">{detail.purpose}</p>}
                </div>
                <span className="chip" data-tone={detail.stale ? 'warn' : 'good'}>{detail.stale ? 'stale' : 'current'}</span>
              </div>

              {sources.length > 0 && (
                <div className="mt-3">
                  <div className="eyebrow">File citations</div>
                  <div className="mt-1.5 flex flex-wrap gap-1.5">
                    {sources.map((source, sourceIndex) => {
                      const reference = wikiSourceReference(source);
                      return (
                        <span key={`${reference}-${source.symbol_id ?? ''}-${sourceIndex}`} className="inline-flex items-center gap-1">
                          <CitationBadge reference={reference} onCitation={(value) => void copyReference(value)} />
                          {copiedReference === reference && <Check className="size-3 text-good" aria-label="Copied" />}
                        </span>
                      );
                    })}
                  </div>
                </div>
              )}

              <div className="mt-3 space-y-3">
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
    </section>
  );
}
