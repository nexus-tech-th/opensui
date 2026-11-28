import { Bell, CloudOff, KeyRound, Link2, PanelLeftOpen, Server, ShieldCheck } from 'lucide-react';
import { useWorkspace } from '../../state/workspace';
import { DropletStudio } from '../../features/droplet-studio/DropletStudio';
import { NeedsYouInbox } from '../../features/needs-you-inbox/NeedsYouInbox';
import { QuotaDashboard } from '../../features/quota-dashboard/QuotaDashboard';
import { MissionsView, PlaybooksView } from '../../features/missions/MissionsView';
import { ChatHeader } from './ChatHeader';
import { ChatStream } from './ChatStream';
import { Composer } from './Composer';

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
            <div className="mt-3 flex gap-2 text-[10px] font-black"><span className="rounded-full bg-emerald-50 px-2 py-1 text-emerald-700">Tier 0 honest local</span><span className="rounded-full bg-sky-50 px-2 py-1 text-sky-700">Tier 3 MicroVM</span></div>
          </div>
          <div className="soft-card rounded-3xl p-4">
            <Bell className="size-5 text-rose-400" />
            <div className="mt-2 text-sm font-black text-slate-800">Quiet by default</div>
            <div className="mt-1 text-xs font-semibold text-slate-500">Passive reads do not count as user activity; quiet routines only surface real evidence-backed changes.</div>
            <div className="mt-3 rounded-2xl bg-white/60 px-3 py-2 text-xs font-black text-slate-500">Notification fatigue guard: enabled</div>
          </div>
        </div>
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
      {state.activeView === 'settings' && <SettingsView />}
      <DropletStudio />
    </main>
  );
}
