import { CloudOff, PanelLeftOpen, RefreshCw } from 'lucide-react';
import { UnlockCard } from '../../features/auth/UnlockCard';
import { ConnectView } from '../../features/connect/ConnectView';
import { MissionsView, PlaybooksView } from '../../features/missions/MissionsView';
import { NeedsYouInbox } from '../../features/needs-you-inbox/NeedsYouInbox';
import { QuotaDashboard } from '../../features/quota-dashboard/QuotaDashboard';
import { SettingsView } from '../../features/settings/SettingsView';
import { useWorkspace } from '../../state/workspace';
import { EmptyState } from '../ui/EmptyState';
import { ChatHeader } from './ChatHeader';
import { ChatStream } from './ChatStream';
import { Composer } from './Composer';

function OfflineBanner() {
  const { state, refreshWorkspace } = useWorkspace();
  if (state.connectionMode !== 'live' || state.daemonReachable) return null;
  return (
    <div role="alert" className="panel-error z-20 m-2 flex flex-wrap items-center gap-2 rounded-2xl px-3 py-2 text-xs font-black text-slate-800">
      <CloudOff className="size-4 text-amber-600" />
      <span className="min-w-0 flex-1">{state.connectionNote}. Actions may fail until it returns.</span>
      <button type="button" disabled={state.refreshing} onClick={() => void refreshWorkspace()} className="icon-button h-8 rounded-full px-3">
        <RefreshCw className="mr-1 size-3.5" /> Retry
      </button>
    </div>
  );
}

function ActiveView() {
  const { state } = useWorkspace();
  switch (state.activeView) {
    case 'attention':
      return <NeedsYouInbox />;
    case 'missions':
      return <MissionsView />;
    case 'playbooks':
      return <PlaybooksView />;
    case 'quota':
      return <QuotaDashboard />;
    case 'connect':
      return <ConnectView />;
    case 'settings':
      return <SettingsView />;
    default:
      return (
        <>
          <ChatHeader />
          <ChatStream />
          <Composer />
        </>
      );
  }
}

export function MainStage() {
  const { state, setSidebarOpen } = useWorkspace();
  const gated = state.connectionMode === 'locked' || state.connectionMode === 'connecting';
  return (
    <main className="relative z-10 flex h-full min-w-0 flex-1 flex-col">
      {(state.activeView !== 'home' || gated) && (
        <button type="button" onClick={() => setSidebarOpen(true)} className="icon-button absolute top-3 right-3 z-30 size-9 md:hidden" aria-label="Open teammate sidebar">
          <PanelLeftOpen className="size-5" />
        </button>
      )}
      <OfflineBanner />
      {state.connectionMode === 'locked' ? (
        <UnlockCard />
      ) : state.connectionMode === 'connecting' ? (
        <div className="grid flex-1 place-items-center p-4">
          <EmptyState title="Looking for your daemon…" mascot="welcome" mood="ROUTINE_CHECKING">
            Just a little ripple while we connect. 💧
          </EmptyState>
        </div>
      ) : (
        <ActiveView />
      )}
    </main>
  );
}
