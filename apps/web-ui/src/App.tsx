import { useRef, useState, type RefObject } from 'react';
import { LeftRail } from './components/layout/LeftRail';
import { MainStage } from './components/layout/MainStage';
import { Sidebar } from './components/layout/Sidebar';
import { WaterBackdrop } from './components/layout/WaterBackdrop';
import { DropletSuspendContext, SharedDropletCanvas } from './components/sui-droplet-3d';
import { ToastStack } from './components/ui/ToastStack';
import { DeskPetView } from './features/desk-pet/DeskPetView';
import { DropletStudio } from './features/droplet-studio/DropletStudio';
import { useWorkspace, WorkspaceProvider } from './state/workspace';

export function isDeskPetMode(search: string = window.location.search): boolean {
  return new URLSearchParams(search).get('mode') === 'desk-pet';
}

function Shell() {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const { state } = useWorkspace();

  return (
    <DropletSuspendContext.Provider value={state.studioOpen}>
      <div ref={rootRef} className="app-shell" data-theme={state.theme}>
        <WaterBackdrop />
        <div className="relative z-10 flex h-full min-h-0">
          <LeftRail />
          <Sidebar />
          <MainStage />
        </div>
        {/* At the shell level so the backdrop covers the rail and sidebar too. */}
        <DropletStudio />
        <ToastStack />
        <SharedDropletCanvas eventSource={rootRef as unknown as RefObject<HTMLElement>} />
      </div>
    </DropletSuspendContext.Provider>
  );
}

export default function App() {
  // The desktop shell opens a second, tiny window at `?mode=desk-pet`.
  const [deskPet] = useState(() => isDeskPetMode());
  if (deskPet) return <DeskPetView />;
  return (
    <WorkspaceProvider>
      <Shell />
    </WorkspaceProvider>
  );
}
