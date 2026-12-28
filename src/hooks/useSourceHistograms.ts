/**
 * The backend's histograms for one preview.
 *
 * `histograms(item_id, cache_key)` returns `do_pipeline`'s distributions of the samples
 * **as stored** — at their own precision, in their own colour space — which is the only
 * honest reading for a 16-bit, CMYK, wide-gamut or HDR source. The page can also compute
 * display-referred histograms for itself from the three preview buffers (`useHistogram`),
 * and does when this call has nothing to answer with; the two are never mixed silently,
 * because each `Histogram` carries its own `display_referred` flag and `interpretation`.
 *
 * The `cacheKey` is passed through unchanged: the backend refuses a key that is not the one
 * its current preview reported (`incompatible_parameters`) rather than answering for
 * different settings, so a stale request surfaces as an error the dialog can name instead
 * of as numbers that look current.
 */
import { useEffect, useState } from "react";
import type { DoError } from "../bindings/error";
import type { HistogramSet } from "../bindings/metrics";
import { useIpc } from "../ipc/provider";
import { toDoError } from "../store/app-store";

export type SourceHistogramState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "ready"; set: HistogramSet }
  | { status: "error"; error: DoError };

export function useSourceHistograms(
  itemId: string | null,
  cacheKey: string | null,
  enabled: boolean,
): SourceHistogramState {
  const ipc = useIpc();
  const [state, setState] = useState<SourceHistogramState>({ status: "idle" });

  useEffect(() => {
    if (!enabled || itemId === null || cacheKey === null || cacheKey === "") {
      setState({ status: "idle" });
      return;
    }
    let cancelled = false;
    setState({ status: "loading" });
    void (async (): Promise<void> => {
      try {
        const set = await ipc.histograms(itemId, cacheKey);
        if (!cancelled) setState({ status: "ready", set });
      } catch (cause) {
        if (!cancelled) {
          setState({
            status: "error",
            error: toDoError(cause, "The backend could not produce histograms for this preview."),
          });
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [ipc, itemId, cacheKey, enabled]);

  return state;
}
