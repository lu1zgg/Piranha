import { useEffect } from 'react';
import { AlertFilterStrip } from '../components/AlertFilterStrip';
import { AuctionLadderRegView } from '../components/AuctionLadderRegView';
import { InspectorDock } from '../components/InspectorDock';
import { ResonanceMatrix } from '../components/ResonanceMatrix';
import { ServerAdminConsole } from '../components/ServerAdminConsole';
import { TimeMachineBar } from '../components/TimeMachineBar';
import { TopCommandBar } from '../components/TopCommandBar';
import { useWorkstationStore } from '../stores/useWorkstationStore';

export function MainWorkstation() {
  const activeTab = useWorkstationStore((s) => s.activeTab);
  const bootstrap = useWorkstationStore((s) => s.bootstrap);

  useEffect(() => {
    let cleanup: (() => void) | undefined;
    let active = true;
    void bootstrap().then((unlisten) => {
      if (active) {
        cleanup = unlisten;
      } else {
        unlisten();
      }
    });
    return () => {
      active = false;
      cleanup?.();
    };
  }, [bootstrap]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'F1') {
        e.preventDefault();
        useWorkstationStore.getState().setActiveTab('radar');
      } else if (e.key === 'F2') {
        e.preventDefault();
        useWorkstationStore.getState().setActiveTab('ladder_reg');
      } else if (e.key === 'F4') {
        e.preventDefault();
        useWorkstationStore.getState().setActiveTab('admin');
      } else if (e.key === 'Escape') {
        const store = useWorkstationStore.getState();
        if (store.activeTagFilter) {
          e.preventDefault();
          store.setActiveTagFilter(null);
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  return (
    <div
      className="h-screen w-screen flex flex-col bg-[var(--bg-canvas)] text-[var(--text-1)] overflow-hidden"
      data-testid="main-workstation"
    >
      <TopCommandBar />
      <AlertFilterStrip />

      <main className="flex-1 min-h-0 flex overflow-hidden">
        {activeTab === 'radar' && (
          <>
            <ResonanceMatrix />
            <InspectorDock />
          </>
        )}

        {activeTab === 'ladder_reg' && (
          <>
            <AuctionLadderRegView />
            <InspectorDock />
          </>
        )}

        {activeTab === 'admin' && <ServerAdminConsole />}
      </main>

      <TimeMachineBar />
    </div>
  );
}
