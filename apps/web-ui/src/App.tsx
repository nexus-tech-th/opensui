import { useCallback, useEffect, useRef, useState, type RefObject } from 'react';
import { CommandPalette } from './components/CommandPalette';
import { ErrorBoundary } from './components/ErrorBoundary';
import { LeftRail } from './components/layout/LeftRail';
import { MainStage } from './components/layout/MainStage';
import { MobileNav } from './components/layout/MobileNav';
import { Sidebar } from './components/layout/Sidebar';
import { WaterBackdrop } from './components/layout/WaterBackdrop';
import { DropletSuspendContext, SharedDropletCanvas } from './components/sui-droplet-3d';
import { ToastStack } from './components/ui/ToastStack';
import { OpenOnAnotherDeviceModalHost } from './features/access/OpenOnAnotherDevice';
import { DeskPetView } from './features/desk-pet/DeskPetView';
import { DropletStudio } from './features/droplet-studio/DropletStudio';
import { AddProjectDialog } from './features/projects/AddProjectDialog';
import { hashForRoute, parseHashRoute, routeFromWorkspace } from './lib/router';
import { applyDocumentTheme } from './lib/theme';
import { useWorkspace, WorkspaceProvider, type ConnectionMode, type ViewKey } from './state/workspace';

export function isDeskPetMode(search: string = window.location.search, hash = ''): boolean {
  return new URLSearchParams(search).get('mode') === 'desk-pet' || parseHashRoute(hash).deskPet === true;
}

export function HashRouteSync() {
  const { state, setActiveView, selectAgent, selectThread, selectMission, openStudio, requestCloseStudio, clearPendingStudioClose } = useWorkspace();
  const initialized = useRef(false);
  const applyingHash = useRef(false);
  const initialCanonicalWritePending = useRef(true);
  const initialRouteRef = useRef<ReturnType<typeof parseHashRoute> | null>(null);
  const pendingInitialRouteRef = useRef(true);
  if (initialRouteRef.current === null) initialRouteRef.current = parseHashRoute();
  const stateRef = useRef(state);
  stateRef.current = state;

  const applyRoute = useCallback((initialRoute?: ReturnType<typeof parseHashRoute>) => {
    const current = stateRef.current;
    const route = initialRoute ?? parseHashRoute();
    const routeHash = hashForRoute(route);
    const replacingStudio = current.studioOpen && (route.studioAgentId === undefined || current.studioAgentId !== route.studioAgentId);
    if (replacingStudio && current.studioDirty) {
      requestCloseStudio(routeHash);
      return;
    }

    let navigated = false;
    const consumePendingStudioClose = !current.studioOpen && current.pendingStudioCloseHash === routeHash;
    if (current.activeView !== route.view) {
      setActiveView(route.view);
      navigated = true;
    }
    if (route.studioAgentId !== undefined) {
      if (!current.studioOpen || current.studioAgentId !== route.studioAgentId) {
        openStudio(route.studioAgentId);
        navigated = true;
      }
    } else if (current.studioOpen) {
      requestCloseStudio();
      navigated = true;
    }
    if (route.agentId && route.agentId !== current.selectedAgentId && current.agents.some((agent) => agent.id === route.agentId)) {
      selectAgent(route.agentId);
      navigated = true;
    }
    if (route.threadId && route.threadId !== current.selectedThreadId && current.threads.some((thread) => thread.id === route.threadId)) {
      selectThread(route.threadId);
      navigated = true;
    }
    if (route.missionId && route.missionId !== current.selectedMissionId && current.missions.some((mission) => mission.id === route.missionId)) {
      selectMission(route.missionId);
      navigated = true;
    }
    if (!route.missionId && current.selectedMissionId) {
      selectMission(null);
      navigated = true;
    }
    if (consumePendingStudioClose) clearPendingStudioClose();
    // React flushes these effect-time updates before a zero timeout. Suppressing the writer only
    // when a dispatch really happened prevents echoing pre-route state back into the URL.
    if (navigated) {
      applyingHash.current = true;
      window.setTimeout(() => {
        applyingHash.current = false;
      }, 0);
    }
  }, [clearPendingStudioClose, openStudio, requestCloseStudio, selectAgent, selectMission, selectThread, setActiveView]);

  useEffect(() => {
    applyRoute();
    initialized.current = true;
    const onHashChange = () => {
      pendingInitialRouteRef.current = false;
      applyRoute();
    };
    window.addEventListener('hashchange', onHashChange);
    return () => window.removeEventListener('hashchange', onHashChange);
  }, [applyRoute]);

  // IDs in a cold-start deep link only become selectable after hydration has loaded those lists.
  // Apply that initial URL exactly once; later array updates are local workspace truth and must not
  // cause a stale hash to undo a newly created/forked/summoned selection.
  useEffect(() => {
    if (!initialized.current || !pendingInitialRouteRef.current || state.connectionMode === 'connecting' || state.connectionMode === 'locked') return;
    pendingInitialRouteRef.current = false;
    if (initialRouteRef.current) applyRoute(initialRouteRef.current);
  }, [state.connectionMode, state.agents, state.threads, state.missions, applyRoute]);

  useEffect(() => {
    if (!initialized.current || applyingHash.current || state.connectionMode === 'connecting' || state.connectionMode === 'locked') return;
    const workspaceRoute = routeFromWorkspace(state);
    if (workspaceRoute.view === 'settings' && workspaceRoute.studioAgentId === undefined) {
      const currentHashRoute = parseHashRoute();
      if (currentHashRoute.view === 'settings') {
        workspaceRoute.settingsCategory = currentHashRoute.settingsCategory;
        workspaceRoute.settingsAnchor = currentHashRoute.settingsAnchor;
      }
    }
    const desired = !state.studioOpen && state.pendingStudioCloseHash ? state.pendingStudioCloseHash : hashForRoute(workspaceRoute);
    if (window.location.hash !== desired) {
      if (initialCanonicalWritePending.current) {
        // Boot/hydration normalization must not create a phantom pre-hydration history entry;
        // otherwise Back lands on a transient `#/chat` and is immediately forwarded again.
        window.history.replaceState(null, '', desired);
      } else {
        window.location.hash = desired;
      }
    }
    initialCanonicalWritePending.current = false;
  }, [state]);

  return null;
}

const VIEW_TITLES: Record<ViewKey, string> = {
  home: 'Chat',
  attention: 'Needs You',
  projects: 'Projects',
  missions: 'Missions',
  playbooks: 'Playbooks',
  rsi: 'RSI Evolution',
  apps: 'Applications',
  quota: 'Quota & cost',
  connect: 'Connect & security',
  settings: 'Settings',
};

/** Names the browser tab (and history entry) after where the viewer is, with the waiting count first. */
export function documentTitle(view: ViewKey, agentName: string | undefined, waiting: number, connection: ConnectionMode = 'live'): string {
  if (connection === 'locked') return 'Locked · OpenSUI 水';
  if (connection === 'connecting') return 'OpenSUI 水';
  const place = view === 'home' ? agentName ?? VIEW_TITLES.home : VIEW_TITLES[view];
  return `${waiting > 0 ? `(${waiting}) ` : ''}${place} · OpenSUI 水`;
}

function Shell() {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const { state, closeStudio } = useWorkspace();

  // The page itself follows the theme too: body colour, native controls, and the browser chrome.
  useEffect(() => applyDocumentTheme(state.theme), [state.theme]);

  const agentName = state.agents.find((agent) => agent.id === state.selectedAgentId)?.name;
  const waiting = state.attention.filter((item) => !item.resolved_at).length;
  useEffect(() => {
    document.title = documentTitle(state.activeView, agentName, waiting, state.connectionMode);
  }, [state.activeView, agentName, waiting, state.connectionMode]);

  return (
    <DropletSuspendContext.Provider value={state.studioOpen}>
      <div ref={rootRef} className="app-shell" data-theme={state.theme}>
        <WaterBackdrop />
        <HashRouteSync />
        <div className="app-frame relative z-10 flex h-full min-h-0 flex-col">
          <div className="flex min-h-0 flex-1">
            <LeftRail />
            <Sidebar />
            <ErrorBoundary label="Workspace stage"><MainStage /></ErrorBoundary>
          </div>
          <MobileNav />
        </div>
        {/* At the shell level so the backdrop covers the rail and sidebar too. */}
        <ErrorBoundary label="Droplet Studio" overlay onDismiss={closeStudio}><DropletStudio /></ErrorBoundary>
        <ErrorBoundary label="Add project" overlay><AddProjectDialog /></ErrorBoundary>
        <ToastStack />
        <CommandPalette />
        <OpenOnAnotherDeviceModalHost />
        <SharedDropletCanvas eventSource={rootRef as unknown as RefObject<HTMLElement>} />
      </div>
    </DropletSuspendContext.Provider>
  );
}

export default function App() {
  // The desktop shell opens a second, tiny window at `?mode=desk-pet`.
  const [deskPet] = useState(() => isDeskPetMode(window.location.search, window.location.hash));
  if (deskPet) return <DeskPetView />;
  return (
    <ErrorBoundary label="OpenSUI">
      <WorkspaceProvider>
        <Shell />
      </WorkspaceProvider>
    </ErrorBoundary>
  );
}
