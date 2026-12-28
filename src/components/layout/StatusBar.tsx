/**
 * Status bar: what the application is doing right now, and what it is running on.
 *
 * Everything shown is a fact the app already knows — counts, the running job's own
 * numbers, the rendering path that was detected. Nothing is estimated to fill the space.
 *
 * The **preview cache key** lives here, as a short hash with the reuse rule on its tooltip.
 * UI contract § 3.2 puts it here explicitly: "cache-key and canvas-path details belong in
 * the status bar or a disclosure, not inline". It used to be a sentence under the viewer's
 * byte count.
 */
import { useMemo } from "react";
import { detectCanvasPath } from "../../hooks/useDisplaySource";
import { formatBytes } from "../../lib/format";
import { useAppStore } from "../../store/app-store";
import { useBatchStore } from "../../store/batch-store";
import { usePreviewStore } from "../../store/preview-store";
import { useQueueStore } from "../../store/queue-store";
import { ProgressBar } from "../ui/primitives";

export function StatusBar(): React.ReactNode {
  const appVersion = useAppStore((s) => s.appVersion);
  const demoMode = useAppStore((s) => s.demoMode);
  const items = useQueueStore((s) => s.items);
  const selection = useQueueStore((s) => s.selection);
  const scan = useQueueStore((s) => s.scan);
  const job = useBatchStore((s) => s.job);
  const pendingPreview = usePreviewStore((s) => s.pendingFidelity);
  const previewResult = usePreviewStore((s) => s.result);
  const canvasPath = useMemo(detectCanvasPath, []);

  const totalBytes = useMemo(() => items.reduce((sum, i) => sum + Number(i.size), 0), [items]);
  const status = job?.status ?? null;

  return (
    <footer
      aria-label="Status"
      className="flex min-h-7 shrink-0 flex-wrap items-center gap-x-4 gap-y-1 border-t border-border bg-panel px-3 py-1 text-2xs text-fg-muted"
    >
      <span className="tabular-nums">
        {items.length.toLocaleString()} queued · {formatBytes(totalBytes)}
        {selection.length > 0 ? ` · ${String(selection.length)} selected` : ""}
      </span>

      {!scan.finished ? (
        <span aria-live="polite" className="tabular-nums">
          scanning · {scan.scanned.toLocaleString()} examined
        </span>
      ) : null}

      {pendingPreview !== null ? (
        <span aria-live="polite">
          {pendingPreview === "exact"
            ? "encoding the exact export preview…"
            : "rendering an approximate preview…"}
        </span>
      ) : null}

      {status ? (
        <span className="flex min-w-40 flex-1 items-center gap-2" aria-live="polite">
          <ProgressBar
            className="max-w-40"
            value={
              status.total === 0 ? null : (status.complete + status.failed + status.skipped) / status.total
            }
            label={`Batch: ${String(status.complete)} of ${String(status.total)} complete`}
          />
          <span className="tabular-nums whitespace-nowrap">
            {status.complete}/{status.total}
            {status.failed > 0 ? ` · ${String(status.failed)} failed` : ""}
            {status.paused ? " · paused between files" : ""}
            {status.finished ? " · finished" : ""}
          </span>
        </span>
      ) : (
        <span className="flex-1" />
      )}

      {previewResult ? (
        <span
          className="font-mono text-fg-subtle"
          title={`Preview cache key ${previewResult.cache_key}. The exact artifact is reused by export only when source identity, parameters and metadata all still match.`}
        >
          cache {previewResult.cache_key.slice(0, 12)}…
        </span>
      ) : null}

      <span
        className="font-mono text-fg-subtle"
        title={
          canvasPath === "offscreen"
            ? "Display buffers are decoded to ImageBitmap off the main thread."
            : "This runtime has no OffscreenCanvas or createImageBitmap, so buffers are drawn through a main-thread canvas."
        }
      >
        canvas {canvasPath}
      </span>
      <span className="font-mono text-fg-subtle">
        {demoMode ? "demo IPC" : "native IPC"}
        {appVersion ? ` · v${appVersion}` : ""}
      </span>
    </footer>
  );
}
