import { useEffect, useMemo, useState } from 'react';
import { CloudOff, RefreshCw } from 'lucide-react';
import { api } from '../../lib/api';
import { useOfflineStatus } from '../../lib/offline-outbox';
import { UnlockCard } from '../../features/auth/UnlockCard';
import { ApplicationsView } from '../../features/applications/ApplicationsView';
import { ConnectView } from '../../features/connect/ConnectView';
import { MissionsView, PlaybooksView } from '../../features/missions/MissionsView';
import { NeedsYouInbox } from '../../features/needs-you-inbox/NeedsYouInbox';
import { ProjectsView } from '../../features/projects/ProjectsView';
import { QuotaDashboard } from '../../features/quota-dashboard/QuotaDashboard';
import { SettingsView } from '../../features/settings/SettingsView';
import { useWorkspace } from '../../state/workspace';
import type { TurnCheckpoint } from '../../types/protocol';
import { EmptyState } from '../ui/EmptyState';
import { ErrorBoundary } from '../ErrorBoundary';
import { WorkspaceInspectorPane } from '../workspace-inspector';
import { ChatHeader } from './ChatHeader';
import { ChatStream } from './ChatStream';
import { Composer } from './Composer';

function OfflineBanner() {
  const { state, refreshWorkspace } = useWorkspace();
  const offline = useOfflineStatus();
  const outboxNotice = offline.pendingOutboxCount > 0
    ? `${offline.pendingOutboxCount} offline action${offline.pendingOutboxCount === 1 ? '' : 's'} waiting${offline.isSyncing ? ' · syncing' : ''}.`
    : null;
  if ((!offline.isOnline || outboxNotice) && state.connectionMode === 'live') {
    return (
      <div role="alert" className="panel-error z-20 m-2 flex flex-wrap items-center gap-2 px-3 py-2 text-[13px] font-medium text-ink">
        <CloudOff className="size-4 text-warn" />
        <span className="min-w-0 flex-1">{!offline.isOnline ? 'You are offline.' : outboxNotice} Safe actions will replay after reconnect.</span>
        <button type="button" disabled={offline.isSyncing} onClick={() => void offline.flushNow()} className="icon-button h-8 px-3">
          <RefreshCw className="size-3.5" /> Sync now
        </button>
      </div>
    );
  }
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

function ChatWorkspaceStage() {
  const { state, resolveAttention, setActiveView } = useWorkspace();
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [checkpoints, setCheckpoints] = useState<TurnCheckpoint[]>([]);

  const activeThread = useMemo(
    () => state.threads.find((thread) => thread.id === state.selectedThreadId) ?? null,
    [state.selectedThreadId, state.threads],
  );
  const activeThreadId = activeThread?.id ?? null;
  const delegatedTasks = useMemo(
    () => (activeThreadId ? state.delegationsByThread[activeThreadId] ?? [] : []),
    [activeThreadId, state.delegationsByThread],
  );
  const threadAttention = useMemo(
    () =>
      activeThreadId
        ? state.attention.filter((item) => item.thread_id === activeThreadId)
        : [],
    [activeThreadId, state.attention],
  );

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.repeat || event.isComposing || event.defaultPrevented) return;
      if (!(event.metaKey || event.ctrlKey) || event.shiftKey || event.altKey) return;
      if (event.key.toLowerCase() !== 'i') return;
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.tagName === 'SELECT' ||
          target.isContentEditable)
      ) {
        return;
      }
      event.preventDefault();
      setInspectorOpen((prev) => !prev);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  useEffect(() => {
    setCheckpoints([]);
    if (!inspectorOpen || !activeThreadId || state.connectionMode !== 'live') {
      return;
    }
    let cancelled = false;
    void api
      .listCheckpoints(activeThreadId)
      .then((rows) => {
        if (!cancelled) setCheckpoints(rows);
      })
      .catch(() => {
        if (!cancelled) setCheckpoints([]);
      });
    return () => {
      cancelled = true;
    };
  }, [activeThreadId, inspectorOpen, state.connectionMode]);

  return (
    <div className="flex min-h-0 flex-1 overflow-hidden">
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        <ChatHeader
          inspectorOpen={inspectorOpen}
          onToggleInspector={() => setInspectorOpen((prev) => !prev)}
        />
        <ChatStream />
        <Composer />
      </div>
      <WorkspaceInspectorPane
        key={activeThreadId ?? 'no-thread'}
        open={inspectorOpen}
        onClose={() => setInspectorOpen(false)}
        thread={activeThread}
        checkpoints={checkpoints}
        delegatedTasks={delegatedTasks}
        attentionItems={threadAttention}
        onOpenPrGuide={() => setActiveView('attention')}
        onApproveAttention={(item) => {
          if (item.kind === 'DIFF_APPROVAL' || item.kind === 'COMMAND_APPROVAL') {
            void resolveAttention(item, 'approve');
          } else {
            setActiveView('attention');
          }
        }}
      />
    </div>
  );
}

function ActiveView() {
  const { state } = useWorkspace();
  switch (state.activeView) {
    case 'attention':
      return <NeedsYouInbox />;
    case 'projects':
      return <ProjectsView />;
    case 'missions':
      return <MissionsView />;
    case 'playbooks':
      return <PlaybooksView />;
    case 'apps':
      return <ApplicationsView />;
    case 'quota':
      return <QuotaDashboard />;
    case 'connect':
      return <ConnectView />;
    case 'settings':
      return <SettingsView />;
    default:
      return <ChatWorkspaceStage />;
  }
}

export function MainStage() {
  const { state } = useWorkspace();
  const gated = state.connectionMode === 'locked' || state.connectionMode === 'connecting';
  return (
    <main className="relative z-10 flex h-full min-h-0 min-w-0 flex-1 flex-col">
      <OfflineBanner />
      {state.connectionMode === 'locked' ? (
        <ErrorBoundary label="Sign in"><UnlockCard /></ErrorBoundary>
      ) : gated ? (
        <div className="grid flex-1 place-items-center p-4">
          <EmptyState title="Looking for your daemon…" mascot="welcome" mood="ROUTINE_CHECKING" className="w-full max-w-md">
            Just a little ripple while we connect.
          </EmptyState>
        </div>
      ) : (
        <ErrorBoundary label={state.activeView === 'home' ? 'Chat' : state.activeView}><ActiveView /></ErrorBoundary>
      )}
    </main>
  );
}
