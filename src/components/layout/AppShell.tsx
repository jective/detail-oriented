/**
 * The application shell.
 *
 * Responsibilities:
 *  · bind the active `IpcClient` for the stores and hydrate persisted preferences;
 *  · reflect theme and motion preferences onto `<html>` (the CSS does the rest, so one
 *    rule disables every transition rather than each component opting in);
 *  · lay out the three panels, resizable and persisted, above a compact breakpoint, and
 *    as tabs below it — with the export action still in the header, never hidden;
 *  · install the keyboard handler and the IPC event subscriptions;
 *  · host the dialogs and the notice stack.
 */
import { useEffect, useRef, useState } from "react";
import { Group, Panel, Separator as PanelSeparator, type Layout } from "react-resizable-panels";
import { CapabilitiesDialog } from "../dialogs/CapabilitiesDialog";
import { ExportDialog } from "../dialogs/ExportDialog";
import { HelpDialog } from "../dialogs/HelpDialog";
import { HistogramsDialog } from "../dialogs/HistogramsDialog";
import { MetadataDialog } from "../dialogs/MetadataDialog";
import { MetricsDialog } from "../dialogs/MetricsDialog";
import { OptimizeDialog } from "../dialogs/OptimizeDialog";
import { PresetsDialog } from "../dialogs/PresetsDialog";
import { ProjectsDialog } from "../dialogs/ProjectsDialog";
import { QueuePanel } from "../queue/QueuePanel";
import { SettingsPanel } from "../settings/SettingsPanel";
import { ViewerPanel } from "../viewer/ViewerPanel";
import { NoticeStack, TabPanel, Tabs } from "../ui/overlays";
import { ErrorState, LoadingState, TooltipRoot } from "../ui/primitives";
import { useIpcEvents } from "../../hooks/useIpcEvents";
import { useIsNarrow, usePrefersReducedMotion } from "../../hooks/useLayout";
import { useShortcuts } from "../../hooks/useShortcuts";
import { useIpc } from "../../ipc/provider";
import { COMPACT_BREAKPOINT, useAppStore, type PanelLayout } from "../../store/app-store";
import { bindIpc } from "../../store/ipc-binding";
import { useQueueStore } from "../../store/queue-store";
import { HeaderBar } from "./HeaderBar";
import { StatusBar } from "./StatusBar";

type PanelId = "queue" | "viewer" | "settings";

/** Minimum widths, in CSS pixels, below which a panel stops being usable. */
const MIN_SIZES = { queue: 240, viewer: 320, settings: 300 } as const;

function layoutFromStore(sizes: PanelLayout): Layout {
  return { queue: sizes[0], viewer: sizes[1], settings: sizes[2] };
}

function DialogHost(): React.ReactNode {
  return (
    <>
      <HelpDialog />
      <CapabilitiesDialog />
      <PresetsDialog />
      <ProjectsDialog />
      <ExportDialog />
      <OptimizeDialog />
      <MetricsDialog />
      <MetadataDialog />
      <HistogramsDialog />
    </>
  );
}

export function AppShell(): React.ReactNode {
  const ipc = useIpc();
  const loading = useAppStore((s) => s.loading);
  const loadError = useAppStore((s) => s.loadError);
  const theme = useAppStore((s) => s.theme);
  const motion = useAppStore((s) => s.motion);
  const layout = useAppStore((s) => s.layout);
  const compactPanel = useAppStore((s) => s.compactPanel);
  const setCompactPanel = useAppStore((s) => s.setCompactPanel);
  const narrow = useIsNarrow(COMPACT_BREAKPOINT);
  const osReducedMotion = usePrefersReducedMotion();
  const [hydrated, setHydrated] = useState(false);
  // The persisted layout is only used to seed `defaultLayout`; re-seeding it on every
  // store write would fight the user's drag.
  const initialLayout = useRef<Layout>(layoutFromStore(layout));

  useIpcEvents();
  useShortcuts();

  // Bind the client for the stores (which live outside React) and load persisted state.
  useEffect(() => {
    bindIpc(ipc);
    void useAppStore
      .getState()
      .hydrate()
      .then(() => {
        initialLayout.current = layoutFromStore(useAppStore.getState().layout);
        setHydrated(true);
        return useQueueStore.getState().refresh();
      });
    return () => {
      bindIpc(null);
    };
  }, [ipc]);

  useEffect(() => {
    useAppStore.getState().setCompact(narrow);
  }, [narrow]);

  // Theme: "system" leaves the attribute off so `prefers-color-scheme` decides.
  useEffect(() => {
    const root = document.documentElement;
    if (theme === "system") root.removeAttribute("data-theme");
    else root.setAttribute("data-theme", theme);
  }, [theme]);

  // Motion: "system" defers to `prefers-reduced-motion`; the explicit choices override it
  // in both directions, so a user who wants animation can have it on a machine that asks
  // for less.
  useEffect(() => {
    const root = document.documentElement;
    const reduced = motion === "off" || (motion === "system" && osReducedMotion);
    root.setAttribute("data-motion", reduced ? "reduced" : "full");
  }, [motion, osReducedMotion]);

  if (loading && !hydrated) {
    return (
      <main className="flex h-screen w-screen items-center justify-center bg-bg text-fg">
        <LoadingState label="Starting DetailOriented Pro…" />
      </main>
    );
  }

  return (
    <TooltipRoot>
      <div className="flex h-screen w-screen flex-col overflow-hidden bg-bg text-fg">
        <HeaderBar />

        {loadError ? (
          <ErrorState
            error={loadError}
            onRetry={() => {
              void useAppStore.getState().hydrate();
            }}
          />
        ) : null}

        <div className="min-h-0 flex-1">
          {narrow ? (
            <Tabs
              value={compactPanel}
              onValueChange={(value) => {
                setCompactPanel(value as PanelId);
              }}
              label="Panels"
              className="h-full"
              tabs={[
                { value: "queue", label: "Queue" },
                { value: "viewer", label: "Viewer" },
                { value: "settings", label: "Settings" },
              ]}
            >
              <TabPanel value="queue">
                <QueuePanel />
              </TabPanel>
              <TabPanel value="viewer">
                <ViewerPanel />
              </TabPanel>
              <TabPanel value="settings">
                <SettingsPanel />
              </TabPanel>
            </Tabs>
          ) : (
            <Group
              id="do-main"
              orientation="horizontal"
              className="h-full"
              defaultLayout={initialLayout.current}
              onLayoutChanged={(next, meta) => {
                if (!meta.isUserInteraction) return;
                useAppStore
                  .getState()
                  .setLayout([next.queue ?? layout[0], next.viewer ?? layout[1], next.settings ?? layout[2]]);
              }}
            >
              <Panel id="queue" minSize={MIN_SIZES.queue} className="min-w-0">
                <QueuePanel />
              </Panel>
              <PanelSeparator
                aria-label="Resize the queue panel"
                className="w-px bg-border transition-colors data-[separator]:hover:bg-accent"
                style={{ transitionDuration: "var(--do-dur)" }}
              />
              <Panel id="viewer" minSize={MIN_SIZES.viewer} className="min-w-0">
                <ViewerPanel />
              </Panel>
              <PanelSeparator
                aria-label="Resize the settings panel"
                className="w-px bg-border transition-colors data-[separator]:hover:bg-accent"
                style={{ transitionDuration: "var(--do-dur)" }}
              />
              <Panel id="settings" minSize={MIN_SIZES.settings} className="min-w-0">
                <SettingsPanel />
              </Panel>
            </Group>
          )}
        </div>

        <StatusBar />
        <NoticeStack />
        <DialogHost />
      </div>
    </TooltipRoot>
  );
}
