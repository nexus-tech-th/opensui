import { CloudOff, RefreshCw } from 'lucide-react';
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
    <div role="alert" className="panel-error z-20 m-2 flex flex-wrap items-center gap-2 px-3 py-2 text-[13px] font-medium text-ink">
      <CloudOff className="size-4 text-warn" />
      <span className="min-w-0 flex-1">{state.connectionNote}. Actions may fail until it returns.</span>
      <button type="button" disabled={state.refreshing} onClick={() => void refreshWorkspace()} className="icon-button h-8 px-3">
        <RefreshCw className="size-3.5" /> Retry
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
  const { state } = useWorkspace();
  const gated = state.connectionMode === 'locked' || state.connectionMode === 'connecting';
  return (
    <main className="relative z-10 flex h-full min-w-0 flex-1 flex-col">
      <OfflineBanner />
      {state.connectionMode === 'locked' ? (
        <UnlockCard />
      ) : gated ? (
        <div className="grid flex-1 place-items-center p-4">
          <EmptyState title="Looking for your daemon…" mascot="welcome" mood="ROUTINE_CHECKING">
            Just a little ripple while we connect.
          </EmptyState>
        </div>
      ) : (
        <ActiveView />
      )}
    </main>
  );
}
