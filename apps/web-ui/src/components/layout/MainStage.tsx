import { useState } from 'react';
import { Bell, BookOpen, CloudOff, KeyRound, Link2, PanelLeftOpen, Search, Server, ShieldCheck } from 'lucide-react';
import { useWorkspace } from '../../state/workspace';
import { DropletStudio } from '../../features/droplet-studio/DropletStudio';
import { NeedsYouInbox } from '../../features/needs-you-inbox/NeedsYouInbox';
import { QuotaDashboard } from '../../features/quota-dashboard/QuotaDashboard';
import { MissionsView, PlaybooksView } from '../../features/missions/MissionsView';
import { ConnectView } from '../../features/connect/ConnectView';
import { ChatHeader } from './ChatHeader';
import { ChatStream } from './ChatStream';
import { Composer } from './Composer';
import type { ContextPackResultDto, KnowledgeScanResultDto } from '../../types/protocol';

function KnowledgeContextCard() {
  const { state, scanKnowledge, createContextPack } = useWorkspace();
  const [repoPath, setRepoPath] = useState('/workspace/opensui');
  const [scanResult, setScanResult] = useState<KnowledgeScanResultDto | null>(null);
  const [contextPack, setContextPack] = useState<ContextPackResultDto | null>(null);
  const [busy, setBusy] = useState<'scan' | 'pack' | null>(null);

  const scan = async () => {
    setBusy('scan');
    try {
      setScanResult(await scanKnowledge(repoPath.trim() || '/workspace/opensui'));
    } finally {
      setBusy(null);
    }
  };

  const buildPack = async () => {
    setBusy('pack');
    try {
      setContextPack(
        await createContextPack({
          repo_path: repoPath.trim() || '/workspace/opensui',
          query: 'current control-plane architecture and verification recipe',
          token_budget: 8_000,
        }),
      );
    } finally {
      setBusy(null);
    }
  };

  return (
    <section className="glass-panel rounded-[1.8rem] p-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <div className="flex items-center gap-2 text-lg font-black text-slate-900"><BookOpen className="size-5 text-violet-500" /> Knowledge & Context Pack</div>
          <div className="text-xs font-semibold text-slate-500">Git-friendly directives stay canonical; SQLite only accelerates retrieval.</div>
        </div>
        <span className="rounded-full bg-violet-50 px-3 py-1 text-xs font-black text-violet-700">{state.knowledgeDirectives.length} directives</span>
      </div>
      <div className="mt-4 grid gap-4 lg:grid-cols-[1fr_1.2fr]">
        <div className="space-y-2">
          {state.knowledgeDirectives.slice(0, 5).map((directive) => (
            <div key={directive.id} className="rounded-2xl bg-white/55 p-3">
              <div className="flex items-center justify-between gap-2 text-xs font-black text-slate-800"><span>{directive.name}</span><span className="text-violet-600">{directive.token_estimate.toLocaleString()} tok</span></div>
              <div className="mt-1 truncate font-mono text-[10px] font-bold text-slate-400">{directive.scope} · {directive.path} · {directive.status}</div>
            </div>
          ))}
          {state.knowledgeDirectives.length === 0 && <div className="rounded-2xl bg-white/45 p-4 text-sm font-bold text-slate-500">No directives hydrated yet.</div>}
        </div>
        <div className="rounded-3xl border border-violet-100 bg-white/45 p-4">
          <label className="text-xs font-black text-slate-600">Repository path
            <input value={repoPath} onChange={(event) => setRepoPath(event.target.value)} className="mt-1 w-full rounded-2xl border border-white/60 bg-white/70 px-3 py-2 font-mono text-xs outline-none focus:border-violet-300" />
          </label>
          <div className="mt-3 flex flex-wrap gap-2">
            <button type="button" disabled={busy !== null} onClick={() => void scan()} className="cute-button rounded-full px-3 py-2 text-xs font-black">
              <Search className="mr-1 inline size-4" /> {busy === 'scan' ? 'Scanning…' : 'Scan directives'}
            </button>
            <button type="button" disabled={busy !== null} onClick={() => void buildPack()} className="icon-button h-9 rounded-full px-3 text-xs font-black">
              {busy === 'pack' ? 'Packing…' : 'Build context pack'}
            </button>
          </div>
          {scanResult && <div className="mt-3 rounded-2xl bg-violet-50 px-3 py-2 text-xs font-black text-violet-700">scanned {scanResult.scanned} files · {scanResult.directives} directives · {scanResult.conflicts} conflicts</div>}
          {contextPack && (
            <div className="mt-3 rounded-2xl bg-white/70 p-3">
              <div className="text-xs font-black text-slate-800">{contextPack.total_tokens.toLocaleString()} tokens · {contextPack.citations.length} citations</div>
              <p className="mt-1 whitespace-pre-wrap text-xs font-semibold text-slate-600">{contextPack.summary_markdown}</p>
              <div className="mt-2 space-y-1">
                {contextPack.citations.map((citation) => (
                  <div key={`${citation.path}:${citation.symbol ?? 'file'}`} className="rounded-xl bg-sky-50 px-2 py-1 font-mono text-[10px] font-bold text-sky-700">
                    {citation.path}{citation.symbol ? `#${citation.symbol}` : ''} · {Math.round(citation.score * 100)}%
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

function SettingsView() {
  const { state } = useWorkspace();
  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-4xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex items-center gap-2 text-2xl font-black text-slate-900"><Server className="size-6 text-sky-500" /> Settings & Setup</div>
          <p className="mt-1 text-sm font-semibold text-slate-500">Zero-config daemon connection, provider sign-in tunneling, sandbox posture, and privacy controls.</p>
        </header>
        <div className="grid gap-3 md:grid-cols-2">
          <div className="soft-card rounded-3xl p-4">
            <Link2 className="size-5 text-sky-500" />
            <div className="mt-2 text-sm font-black text-slate-800">Daemon connection</div>
            <div className="mt-1 text-xs font-semibold text-slate-500">REST <code>/api/*</code> and WebSocket <code>/ws</code> are proxied to <code>http://127.0.0.1:4310</code> during development.</div>
            <div className="mt-3 rounded-2xl bg-white/60 px-3 py-2 text-xs font-black text-sky-700">{state.connectionNote}</div>
          </div>
          <div className="soft-card rounded-3xl p-4">
            <KeyRound className="size-5 text-amber-500" />
            <div className="mt-2 text-sm font-black text-slate-800">Headless OAuth tunneling</div>
            <div className="mt-1 text-xs font-semibold text-slate-500">Provider sign-in cards are designed to relay callbacks through OpenSUI Connect without SSH port forwarding.</div>
            <button type="button" className="cute-button mt-3 rounded-full px-3 py-2 text-xs font-black">Sign in provider (mock)</button>
          </div>
          <div className="soft-card rounded-3xl p-4">
            <ShieldCheck className="size-5 text-emerald-500" />
            <div className="mt-2 text-sm font-black text-slate-800">Sandbox-first trust</div>
            <div className="mt-1 text-xs font-semibold text-slate-500">Progressive default: Tier 1/2 + ASK_FIRST. Children can never exceed parent permission ceilings.</div>
            <div className="mt-3 flex flex-wrap gap-2 text-[10px] font-black">
              {(state.sandboxCapabilities?.tiers ?? []).map((tier) => (
                <span key={tier.tier} className={tier.available ? 'rounded-full bg-emerald-50 px-2 py-1 text-emerald-700' : 'rounded-full bg-slate-100 px-2 py-1 text-slate-500'}>
                  {tier.label}{tier.available ? '' : ' unavailable'}
                </span>
              ))}
              {!state.sandboxCapabilities && <span className="rounded-full bg-sky-50 px-2 py-1 text-sky-700">capability probe pending</span>}
            </div>
          </div>
          <div className="soft-card rounded-3xl p-4">
            <Bell className="size-5 text-rose-400" />
            <div className="mt-2 text-sm font-black text-slate-800">Quiet by default</div>
            <div className="mt-1 text-xs font-semibold text-slate-500">Passive reads do not count as user activity; quiet routines only surface real evidence-backed changes.</div>
            <div className="mt-3 rounded-2xl bg-white/60 px-3 py-2 text-xs font-black text-slate-500">Notification fatigue guard: enabled</div>
          </div>
        </div>
        <KnowledgeContextCard />
        {state.connectionMode === 'demo' && (
          <div className="soft-card flex items-start gap-3 rounded-3xl p-4">
            <CloudOff className="mt-1 size-5 shrink-0 text-sky-500" />
            <div className="text-sm font-semibold text-slate-600"><b>Offline demo mode is active.</b> Start <code>opensui-server</code> on port 4310 and refresh to use live durable SQLite-backed agents, threads, delegations, and attention items.</div>
          </div>
        )}
      </div>
    </div>
  );
}

export function MainStage() {
  const { state, setSidebarOpen } = useWorkspace();
  return (
    <main className="relative z-10 flex h-full min-w-0 flex-1 flex-col">
      {state.activeView !== 'home' && (
        <button type="button" onClick={() => setSidebarOpen(true)} className="icon-button absolute top-3 right-3 z-30 size-9 md:hidden" aria-label="Open teammate sidebar">
          <PanelLeftOpen className="size-5" />
        </button>
      )}
      {state.activeView === 'home' && (
        <>
          <ChatHeader />
          <ChatStream />
          <Composer />
        </>
      )}
      {state.activeView === 'attention' && <NeedsYouInbox />}
      {state.activeView === 'missions' && <MissionsView />}
      {state.activeView === 'playbooks' && <PlaybooksView />}
      {state.activeView === 'quota' && <QuotaDashboard />}
      {state.activeView === 'connect' && <ConnectView />}
      {state.activeView === 'settings' && <SettingsView />}
      <DropletStudio />
    </main>
  );
}
