/**
 * Histogram computation for one display buffer.
 *
 * Uses a module Web Worker when the runtime has one. When it does not (jsdom under
 * vitest, or a webview with workers disabled) the same function runs on the main thread
 * and `computedOn` says so — the panel prints that label rather than implying otherwise.
 */
import { useEffect, useRef, useState } from "react";
import type { PixelBufferDesc } from "../bindings/preview";
import { useIpc } from "../ipc/provider";
import { computeHistogram, type HistogramData, type HistogramRequest } from "../workers/histogram.worker";

export type HistogramState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "ready"; data: HistogramData; computedOn: "worker" | "main-thread" }
  | { status: "error"; message: string };

let requestSeq = 0;

export function useHistogram(desc: PixelBufferDesc | null | undefined, enabled: boolean): HistogramState {
  const ipc = useIpc();
  const [state, setState] = useState<HistogramState>({ status: "idle" });
  const workerRef = useRef<Worker | null>(null);

  useEffect(
    () => () => {
      workerRef.current?.terminate();
      workerRef.current = null;
    },
    [],
  );

  useEffect(() => {
    if (!desc || !enabled) {
      setState({ status: "idle" });
      return;
    }
    let cancelled = false;
    requestSeq += 1;
    const requestId = requestSeq;
    setState({ status: "loading" });

    void (async (): Promise<void> => {
      try {
        const raw = await ipc.artifacts.bytes(desc.handle);
        if (cancelled) return;
        // The worker takes ownership of the buffer, so hand it a copy: the same artifact
        // bytes are cached and reused by the viewer and the pixel inspector.
        const copy = raw.slice(0);
        const request: HistogramRequest = {
          requestId,
          pixels: copy,
          width: desc.width,
          height: desc.height,
          channels: desc.channels,
          stride: desc.stride,
        };

        if (typeof Worker === "function") {
          const worker =
            workerRef.current ??
            new Worker(new URL("../workers/histogram.worker.ts", import.meta.url), {
              type: "module",
              name: "detail-oriented-histogram",
            });
          workerRef.current = worker;
          worker.onmessage = (event: MessageEvent<HistogramData>): void => {
            if (cancelled || event.data.requestId !== requestId) return;
            setState({ status: "ready", data: event.data, computedOn: "worker" });
          };
          worker.onerror = (): void => {
            if (cancelled) return;
            // Fall back rather than showing nothing, and report which path produced it.
            setState({ status: "ready", data: computeHistogram(request), computedOn: "main-thread" });
          };
          worker.postMessage(request, [request.pixels]);
          return;
        }

        setState({ status: "ready", data: computeHistogram(request), computedOn: "main-thread" });
      } catch (cause) {
        if (cancelled) return;
        setState({
          status: "error",
          message: cause instanceof Error ? cause.message : "The histogram could not be computed.",
        });
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [desc, enabled, ipc]);

  return state;
}
