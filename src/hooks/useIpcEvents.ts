/**
 * Subscribes to every backend event channel once and routes payloads into the stores.
 *
 * Ordering and reconciliation: batch progress events carry a monotonic `seq` per job and
 * are dropped if they are not newer than what the store has, and the batch store calls
 * `batch_status` to reconcile after a reconnect. Preview/metrics/target results are
 * suppressed when their `request_id` is older than the outstanding request.
 */
import { useEffect } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { EVENTS } from "../ipc/commands";
import { useIpc } from "../ipc/provider";
import { useAppStore } from "../store/app-store";
import { useBatchStore } from "../store/batch-store";
import { useMetricsStore, useTargetStore } from "../store/metrics-store";
import { usePreviewStore } from "../store/preview-store";
import { useQueueStore } from "../store/queue-store";

export function useIpcEvents(): void {
  const ipc = useIpc();

  useEffect(() => {
    let disposed = false;
    const unlisteners: UnlistenFn[] = [];
    const track = (promise: Promise<UnlistenFn>): void => {
      void promise.then((un) => {
        if (disposed) un();
        else unlisteners.push(un);
      });
    };

    track(
      ipc.listen(EVENTS.scan, (event) => {
        useQueueStore.getState().applyScanEvent(event);
      }),
    );
    track(
      ipc.listen(EVENTS.batchProgress, (event) => {
        useBatchStore.getState().applyProgress(event);
        if (event.item_id) {
          useQueueStore.getState().setRuntime(event.item_id, {
            stage: event.stage,
            progress: event.progress,
            ...(event.message ? { message: event.message } : {}),
            ...(event.error ? { error: event.error } : {}),
          });
        }
      }),
    );
    track(
      ipc.listen(EVENTS.batchItemResult, (result) => {
        useBatchStore.getState().applyItemResult(result);
        useQueueStore.getState().applyItemResult(result);
        void useBatchStore.getState().reconcile();
      }),
    );
    track(
      ipc.listen(EVENTS.preview, (result) => {
        usePreviewStore.getState().applyResult(result);
      }),
    );
    track(
      ipc.listen(EVENTS.previewError, (payload) => {
        usePreviewStore.getState().applyError(payload.item_id ?? "", payload.request_id, payload.error);
      }),
    );
    track(
      ipc.listen(EVENTS.metrics, (result) => {
        useMetricsStore.getState().applyResult(result);
      }),
    );
    track(
      ipc.listen(EVENTS.metricsError, (payload) => {
        useMetricsStore.getState().applyError(payload.error);
      }),
    );
    track(
      ipc.listen(EVENTS.targetSearch, (result) => {
        useTargetStore.getState().applyResult(result);
      }),
    );
    track(
      ipc.listen(EVENTS.targetSearchError, (payload) => {
        useTargetStore.getState().applyError(payload.error);
      }),
    );
    track(
      ipc.listen(EVENTS.capabilitiesChanged, () => {
        void useAppStore.getState().reloadCapabilities();
      }),
    );

    return () => {
      disposed = true;
      for (const un of unlisteners) un();
    };
  }, [ipc]);
}

/**
 * Native window drag-and-drop. The webview never resolves the paths itself: they go
 * straight to `add_dropped_paths`, which authorises and registers them in the backend.
 */
export function useWindowDragDrop(onState: (state: "idle" | "over") => void): void {
  const ipc = useIpc();
  useEffect(() => {
    let disposed = false;
    let unlisten: UnlistenFn | null = null;
    void ipc
      .onDragDrop((payload) => {
        switch (payload.type) {
          case "enter":
          case "over":
            onState("over");
            return;
          case "leave":
            onState("idle");
            return;
          case "drop":
            onState("idle");
            void useQueueStore.getState().addDroppedPaths(payload.paths);
            return;
        }
      })
      .then((un) => {
        if (disposed) un();
        else unlisten = un;
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [ipc, onState]);
}
