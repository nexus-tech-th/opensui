import { useEffect, useRef } from 'react';
import { X } from 'lucide-react';
import { WorkspaceProvider, useWorkspace } from './state/workspace';
import { LeftRail } from './components/layout/LeftRail';
import { Sidebar } from './components/layout/Sidebar';
import { MainStage } from './components/layout/MainStage';
import { WaterBackdrop } from './components/layout/WaterBackdrop';
import { SharedDropletCanvas } from './components/sui-droplet-3d';

function NoticeToast() {
  const { state, dismissNotice } = useWorkspace();
  useEffect(() => {
    if (!state.notice) return;
    const timer = window.setTimeout(dismissNotice, 5200);
    return () => window.clearTimeout(timer);
  }, [state.notice, dismissNotice]);
  if (!state.notice) return null;
  return (
    <div className="glass-panel fixed right-3 bottom-3 z-40 flex max-w-sm items-start gap-2 rounded-3xl p-3 text-sm font-bold text-slate-700 shadow-2xl md:right-5 md:bottom-5">
      <span className="min-w-0 flex-1">{state.notice}</span>
      <button type="button" onClick={dismissNotice} className="icon-button size-6 shrink-0" aria-label="Dismiss notification">
        <X className="size-3.5" />
      </button>
    </div>
  );
}

function Shell() {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const { state } = useWorkspace();

  return (
    <div ref={rootRef} className="app-shell" data-theme={state.theme}>
      <WaterBackdrop />
      <div className="relative z-10 flex h-full min-h-0">
        <LeftRail />
        <Sidebar />
        <MainStage />
      </div>
      <NoticeToast />
      <SharedDropletCanvas eventSource={rootRef as unknown as React.RefObject<HTMLElement>} />
    </div>
  );
}

export default function App() {
  return (
    <WorkspaceProvider>
      <Shell />
    </WorkspaceProvider>
  );
}
