import { useState } from 'react';
import { BookOpen, Search } from 'lucide-react';
import { CitationBadge, Markdown } from '../../components/ui/Markdown';
import { PanelError } from '../../components/ui/PanelError';
import { cx } from '../../lib/utils';
import { isAbsoluteWorkspacePath } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { ContextPackCitationDto, ContextPackResultDto, KnowledgeScanResultDto } from '../../types/protocol';
import { copyText } from '../../lib/clipboard';

export function citationKey(citation: ContextPackCitationDto): string {
  return `${citation.path}#${citation.symbol ?? ''}`;
}

/** `path`, `path:12`, and `path#symbol` all point at the same cited file. */
export function findCitation(citations: ContextPackCitationDto[], reference: string): ContextPackCitationDto | null {
  const [path, symbol] = reference.replace(/:\d+(?:-\d+)?/, '').split('#');
  const matches = citations.filter((citation) => citation.path === path || citation.path.endsWith(`/${path}`));
  return matches.find((citation) => symbol && citation.symbol === symbol) ?? matches[0] ?? null;
}

export function KnowledgeContextCard() {
  const { state, scanKnowledge, createContextPack, notify } = useWorkspace();
  const selectedPath = state.agents.find((agent) => agent.id === state.selectedAgentId)?.workspace_path ?? '';
  const [typedPath, setTypedPath] = useState<string | null>(null);
  const [query, setQuery] = useState('architecture and how to verify changes');
  const [scanResult, setScanResult] = useState<KnowledgeScanResultDto | null>(null);
  const [contextPack, setContextPack] = useState<ContextPackResultDto | null>(null);
  const [highlighted, setHighlighted] = useState<string | null>(null);
  const [busy, setBusy] = useState<'scan' | 'pack' | null>(null);
  const repoPath = (typedPath ?? selectedPath).trim();
  const ready = isAbsoluteWorkspacePath(repoPath);

  const run = async (kind: 'scan' | 'pack') => {
    setBusy(kind);
    try {
      if (kind === 'scan') setScanResult(await scanKnowledge(repoPath));
      else {
        setHighlighted(null);
        setContextPack(await createContextPack({ repo_path: repoPath, query: query.trim() || 'project overview', token_budget: 8_000 }));
      }
    } finally {
      setBusy(null);
    }
  };

  /** Highlights the cited entry and copies the reference so it can be opened in an editor. */
  const openCitation = async (reference: string) => {
    const match = findCitation(contextPack?.citations ?? [], reference);
    if (match) {
      setHighlighted(citationKey(match));
      document.getElementById(`citation-${citationKey(match)}`)?.scrollIntoView?.({ block: 'nearest' });
    }
    if (await copyText(reference)) {
      notify(`Copied ${reference}`, 'success');
    } else {
      notify(`Could not copy. The file is ${reference}`, 'info');
    }
  };

  return (
    <section className="card min-w-0 p-4" aria-labelledby="knowledge-context-title">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 id="knowledge-context-title" className="section-title flex items-center gap-2"><BookOpen className="size-4 text-iris" /> Knowledge & context pack</h2>
          <div className="hint mt-0.5">Git-friendly directives stay canonical; the index only speeds up retrieval.</div>
        </div>
        <span className="chip tabular-nums" data-tone="iris">{state.knowledgeDirectives.length} directives</span>
      </div>
      <PanelError panel="knowledge" className="mt-3" />
      <div className="mt-3 grid min-w-0 gap-4 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)]">
        <div className="min-w-0">
          <div className="eyebrow">Canonical directives</div>
          <ul className="mt-1.5 divide-y divide-line" aria-label="Indexed knowledge directives">
            {state.knowledgeDirectives.slice(0, 5).map((directive) => (
              <li key={directive.id} className="min-w-0 py-2">
                <div className="flex items-start justify-between gap-2 text-[13px] font-medium text-ink">
                  <span className="min-w-0 break-words" title={directive.name}>{directive.name}</span>
                  <span className="shrink-0 font-mono text-[11px] text-ink-3 tabular-nums">{directive.token_estimate.toLocaleString()} tok</span>
                </div>
                <div className="mt-0.5 break-all font-mono text-[10.5px] leading-relaxed text-ink-3" title={`${directive.scope} · ${directive.path} · ${directive.status}`}>
                  {directive.scope} · {directive.path} · {directive.status}
                </div>
              </li>
            ))}
          </ul>
          {state.knowledgeDirectives.length === 0 && !state.panelErrors.knowledge && (
            <div className="hint mt-2 rounded-[10px] border border-dashed border-line-strong p-4">No directives indexed yet. Scan a repository to find them.</div>
          )}
        </div>
        <div className="inset min-w-0 p-3.5">
          <label className="field-label">Repository path
            <input value={typedPath ?? selectedPath} onChange={(event) => setTypedPath(event.target.value)} placeholder="/absolute/path/to/repo" spellCheck={false} className="field min-h-11 font-mono placeholder:font-sans md:min-h-9 md:text-[12.5px]!" />
          </label>
          <label className="field-label mt-2.5">What do you need context about?
            <input value={query} onChange={(event) => setQuery(event.target.value)} className="field min-h-11 md:min-h-9" />
          </label>
          <div className="mt-3 flex flex-wrap items-center gap-2">
            <button type="button" disabled={busy !== null || !ready} onClick={() => void run('scan')} className="cute-button min-h-11 max-md:flex-1 md:min-h-10">
              <Search className="size-4" /> {busy === 'scan' ? 'Scanning…' : 'Scan directives'}
            </button>
            <button type="button" disabled={busy !== null || !ready} onClick={() => void run('pack')} className="outline-button min-h-11 max-md:flex-1 md:min-h-10">
              {busy === 'pack' ? 'Packing…' : 'Build context pack'}
            </button>
            {!ready && <span className="hint">Enter an absolute repository path.</span>}
          </div>
          {scanResult && <div role="status" className="mt-3 rounded-lg bg-iris-soft px-3 py-2 text-xs font-medium text-iris">Scanned {scanResult.scanned} files · {scanResult.directives} directives · {scanResult.conflicts} conflicts</div>}
          {contextPack && (
            <div className="card mt-3 min-w-0 p-3">
              <div className="text-xs font-semibold text-ink tabular-nums">{contextPack.total_tokens.toLocaleString()} tokens · {contextPack.citations.length} citations</div>
              <div className="chat-scroll mt-2 max-h-96 overflow-y-auto pr-1">
                <Markdown source={contextPack.summary_markdown} onCitation={(reference) => void openCitation(reference)} className="text-[13px] text-ink-2" />
              </div>
              <ul className="chat-scroll mt-3 max-h-44 space-y-1 overflow-y-auto pr-1" aria-label="Cited files">
                {contextPack.citations.map((citation) => (
                  <li
                    key={citationKey(citation)}
                    id={`citation-${citationKey(citation)}`}
                    className={cx('flex min-w-0 items-center justify-between gap-2 rounded-lg px-2 py-1 transition', highlighted === citationKey(citation) ? 'bg-warn-soft ring-1 ring-[var(--warn-dot)]' : 'bg-sunken')}
                  >
                    <span className="min-w-0">
                      <CitationBadge reference={citation.symbol ? `${citation.path}#${citation.symbol}` : citation.path} onCitation={(reference) => void openCitation(reference)} />
                    </span>
                    {/* Retrieval scores are not probabilities, so they are shown as plain numbers. */}
                    <span className="shrink-0 font-mono text-[10.5px] text-ink-3 tabular-nums">score {Number.isFinite(citation.score) ? citation.score.toFixed(2) : '—'}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}
