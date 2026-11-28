import { useState } from 'react';
import { BookOpen, Search } from 'lucide-react';
import { CitationBadge, Markdown } from '../../components/ui/Markdown';
import { PanelError } from '../../components/ui/PanelError';
import { cx } from '../../lib/utils';
import { isAbsoluteWorkspacePath } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { ContextPackCitationDto, ContextPackResultDto, KnowledgeScanResultDto } from '../../types/protocol';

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
    try {
      await navigator.clipboard.writeText(reference);
      notify(`Copied ${reference}`, 'success');
    } catch {
      notify(`Could not copy. The file is ${reference}`, 'info');
    }
  };

  return (
    <section className="glass-panel rounded-[1.8rem] p-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="flex items-center gap-2 text-lg font-black text-slate-900"><BookOpen className="size-5 text-violet-500" /> Knowledge & Context Pack</h2>
          <div className="text-xs font-semibold text-slate-500">Git-friendly directives stay canonical; the index only speeds up retrieval.</div>
        </div>
        <span className="rounded-full bg-violet-50 px-3 py-1 text-xs font-black text-violet-700">{state.knowledgeDirectives.length} directives</span>
      </div>
      <PanelError panel="knowledge" className="mt-3" />
      <div className="mt-4 grid gap-4 lg:grid-cols-[1fr_1.4fr]">
        <div className="space-y-2">
          {state.knowledgeDirectives.slice(0, 5).map((directive) => (
            <div key={directive.id} className="rounded-2xl bg-white/55 p-3">
              <div className="flex items-center justify-between gap-2 text-xs font-black text-slate-800"><span>{directive.name}</span><span className="text-violet-600">{directive.token_estimate.toLocaleString()} tok</span></div>
              <div className="mt-1 truncate font-mono text-[10px] font-bold text-slate-400">{directive.scope} · {directive.path} · {directive.status}</div>
            </div>
          ))}
          {state.knowledgeDirectives.length === 0 && !state.panelErrors.knowledge && (
            <div className="rounded-2xl bg-white/45 p-4 text-sm font-bold text-slate-500">No directives indexed yet. Scan a repository to find them.</div>
          )}
        </div>
        <div className="min-w-0 rounded-3xl border border-violet-100 bg-white/45 p-4">
          <label className="block text-xs font-black text-slate-600">Repository path
            <input value={typedPath ?? selectedPath} onChange={(event) => setTypedPath(event.target.value)} placeholder="/absolute/path/to/repo" spellCheck={false} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/70 px-3 py-2 font-mono text-xs focus:border-violet-300" />
          </label>
          <label className="mt-2 block text-xs font-black text-slate-600">What do you need context about?
            <input value={query} onChange={(event) => setQuery(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/70 px-3 py-2 text-xs font-semibold focus:border-violet-300" />
          </label>
          <div className="mt-3 flex flex-wrap items-center gap-2">
            <button type="button" disabled={busy !== null || !ready} onClick={() => void run('scan')} className="cute-button rounded-full px-3 py-2 text-xs font-black">
              <Search className="mr-1 inline size-4" /> {busy === 'scan' ? 'Scanning…' : 'Scan directives'}
            </button>
            <button type="button" disabled={busy !== null || !ready} onClick={() => void run('pack')} className="icon-button h-9 rounded-full px-3 text-xs font-black">
              {busy === 'pack' ? 'Packing…' : 'Build context pack'}
            </button>
            {!ready && <span className="text-[11px] font-bold text-slate-400">Enter an absolute repository path.</span>}
          </div>
          {scanResult && <div role="status" className="mt-3 rounded-2xl bg-violet-50 px-3 py-2 text-xs font-black text-violet-700">scanned {scanResult.scanned} files · {scanResult.directives} directives · {scanResult.conflicts} conflicts</div>}
          {contextPack && (
            <div className="mt-3 rounded-2xl bg-white/75 p-3">
              <div className="text-xs font-black text-slate-800">{contextPack.total_tokens.toLocaleString()} tokens · {contextPack.citations.length} citations</div>
              <div className="chat-scroll mt-2 max-h-96 overflow-y-auto">
                <Markdown source={contextPack.summary_markdown} onCitation={(reference) => void openCitation(reference)} />
              </div>
              <ul className="mt-3 space-y-1" aria-label="Cited files">
                {contextPack.citations.map((citation) => (
                  <li
                    key={citationKey(citation)}
                    id={`citation-${citationKey(citation)}`}
                    className={cx('flex items-center justify-between gap-2 rounded-xl px-2 py-1 transition', highlighted === citationKey(citation) ? 'bg-amber-100 ring-2 ring-amber-300' : 'bg-sky-50')}
                  >
                    <CitationBadge reference={citation.symbol ? `${citation.path}#${citation.symbol}` : citation.path} onCitation={(reference) => void openCitation(reference)} />
                    {/* Retrieval scores are not probabilities, so they are shown as plain numbers. */}
                    <span className="shrink-0 font-mono text-[10px] font-bold text-slate-400">score {Number.isFinite(citation.score) ? citation.score.toFixed(2) : '—'}</span>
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
