/**
 * The Histograms dialog and the `histograms` command behind it.
 *
 * Two things are asserted here, and both are honesty properties rather than layout:
 *
 * 1. When the backend can answer for the preview on screen, its **source-referred** counts
 *    are what the dialog shows, and each panel says so; the page's own display-referred
 *    computation is only the fallback.
 * 2. When the backend refuses — a stale cache key, or an approximate preview that has no
 *    decoded artifact — the dialog names the refusal and labels what it fell back to,
 *    instead of presenting display-referred numbers as if they were the samples.
 *
 * Everything runs against `FakeIpc`, whose histograms are arithmetic over its own
 * synthetic blocks. Nothing here says anything about libvips or a real decoder.
 */
import { render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { HistogramsDialog } from "./HistogramsDialog";
import { FakeIpc } from "../../ipc/fake/fake-ipc";
import { EVENTS } from "../../ipc/commands";
import { IpcProvider } from "../../ipc/provider";
import { TooltipRoot } from "../ui/primitives";
import { defaultExportSettings } from "../../settings/defaults";
import type { PreviewFidelity, PreviewResult } from "../../bindings/preview";
import { resetAppStore, useAppStore } from "../../store/app-store";
import { resetPreviewStore, usePreviewStore } from "../../store/preview-store";
import { resetQueueStore, useQueueStore } from "../../store/queue-store";

let fake: FakeIpc;

/** Drive a preview through the double and hand the result to the preview store. */
async function preview(itemId: string, fidelity: PreviewFidelity): Promise<PreviewResult> {
  const seen: PreviewResult[] = [];
  const unlisten = await fake.listen(EVENTS.preview, (r) => {
    seen.push(r);
  });
  await fake.previewRequest({
    request_id: 1n,
    item_id: itemId,
    settings: defaultExportSettings("webp"),
    fidelity,
    frame_index: 0,
  });
  await waitFor(() => {
    expect(seen.length).toBe(1);
  });
  unlisten();
  const result = seen[0];
  if (!result) throw new Error("the double emitted no preview");
  usePreviewStore.getState().applyResult(result);
  return result;
}

async function openDialogForFirstItem(fidelity: PreviewFidelity = "exact"): Promise<PreviewResult> {
  const items = await fake.queueList();
  const first = items[0];
  if (!first) throw new Error("the double started with an empty queue");
  useQueueStore.setState({ items, selection: [first.id] });
  const result = await preview(first.id, fidelity);
  useAppStore.getState().openDialog("histograms");
  render(
    <IpcProvider client={fake}>
      <TooltipRoot>
        <HistogramsDialog />
      </TooltipRoot>
    </IpcProvider>,
  );
  return result;
}

beforeEach(() => {
  resetAppStore();
  resetQueueStore();
  resetPreviewStore();
  fake = new FakeIpc({ latencyMs: 0 });
});

afterEach(() => {
  fake.dispose();
});

describe("FakeIpc.histograms", () => {
  it("answers from the last preview with bigint counts and 256 bins per channel", async () => {
    const items = await fake.queueList();
    const id = items[0]?.id ?? "";
    const result = await preview(id, "exact");

    const set = await fake.histograms(id, result.cache_key);
    for (const histogram of [set.source, set.processed, set.decoded_output]) {
      expect(histogram).toBeTruthy();
      if (!histogram) continue;
      expect(histogram.bins).toBe(256);
      expect(histogram.channels.length).toBeGreaterThanOrEqual(3);
      const channel = histogram.channels[0];
      expect(channel?.counts.length).toBe(256);
      expect(typeof channel?.counts[0]).toBe("bigint");
      expect(typeof histogram.pixels).toBe("bigint");
      // Every sample is counted exactly once, so the bins sum to the pixel count.
      const total = (channel?.counts ?? []).reduce((a, b) => a + b, 0n);
      expect(total).toBe(histogram.pixels);
      // The double counts its own 8-bit samples as stored: not a display rendering.
      expect(histogram.display_referred).toBe(false);
      expect(histogram.interpretation).toContain("Demo data");
    }
    expect(set.source.stage).toBe("source");
    expect(set.processed.stage).toBe("processed");
    expect(set.decoded_output?.stage).toBe("decoded_output");
  });

  it("has no decoded output for an approximate preview, because there is no artifact", async () => {
    const items = await fake.queueList();
    const id = items[0]?.id ?? "";
    const result = await preview(id, "approximate");
    const set = await fake.histograms(id, result.cache_key);
    expect(set.decoded_output).toBeNull();
  });

  it("refuses a stale cache key rather than answering for different settings", async () => {
    const items = await fake.queueList();
    const id = items[0]?.id ?? "";
    await preview(id, "exact");
    await expect(fake.histograms(id, "demo:not-the-current-key")).rejects.toMatchObject({
      code: "incompatible_parameters",
    });
  });

  it("refuses an item that has no preview at all", async () => {
    await expect(fake.histograms("demo-never-previewed", "anything")).rejects.toMatchObject({
      code: "preflight_rejected",
    });
  });
});

describe("Histograms dialog", () => {
  it("prefers the backend's source-referred set and labels every panel with it", async () => {
    await openDialogForFirstItem("exact");
    const dialog = await screen.findByRole("dialog", { name: "Histograms" });

    // Scoped to the badge element: the explanation above the panels names both kinds in
    // prose, and prose is not a label.
    await waitFor(() => {
      expect(within(dialog).getAllByText("source-referred", { selector: "span" }).length).toBe(3);
    });
    expect(within(dialog).queryByText("display-referred", { selector: "span" })).toBeNull();
    // The backend's own interpretation string, not a sentence written in the component.
    expect(within(dialog).getAllByText(/Demo data: FakeIpc's own 8-bit synthetic samples/).length).toBe(3);
    expect(within(dialog).getAllByText("computed by the backend, from the samples as stored").length).toBe(3);
    // Charts announce their bin count and which kind of histogram they are.
    expect(
      within(dialog).getAllByRole("img", { name: /256 bins each, source-referred/ }).length,
    ).toBeGreaterThanOrEqual(3);
  });

  it("falls back to the page's display-referred histogram for the stage the backend cannot answer", async () => {
    await openDialogForFirstItem("approximate");
    const dialog = await screen.findByRole("dialog", { name: "Histograms" });

    await waitFor(() => {
      expect(within(dialog).getAllByText("source-referred", { selector: "span" }).length).toBe(2);
    });
    // The decoded-output panel has no backend histogram, so it is computed here and says so.
    await waitFor(() => {
      expect(within(dialog).getByText("display-referred", { selector: "span" })).toBeTruthy();
    });
    expect(within(dialog).getByText("computed by this page, on the main thread")).toBeTruthy();
  });

  it("names the backend's refusal instead of presenting the fallback as the samples", async () => {
    const result = await openDialogForFirstItem("exact");
    // Make the key the dialog asks with stale, exactly as a settings change would.
    usePreviewStore.getState().applyResult({ ...result, request_id: 2n, cache_key: "demo:stale" });

    const dialog = await screen.findByRole("dialog", { name: "Histograms" });
    await waitFor(() => {
      expect(
        within(dialog).getByText(/The backend declined to produce source-referred histograms/),
      ).toBeTruthy();
    });
    expect(within(dialog).getByText(/settings changed since that preview was made/)).toBeTruthy();
    await waitFor(() => {
      expect(within(dialog).getAllByText("display-referred", { selector: "span" }).length).toBe(3);
    });
  });

  it("says there is nothing to measure when no preview belongs to the selected item", async () => {
    const items = await fake.queueList();
    const first = items[0];
    if (!first) throw new Error("empty demo queue");
    useQueueStore.setState({ items, selection: [first.id] });
    useAppStore.getState().openDialog("histograms");
    render(
      <IpcProvider client={fake}>
        <TooltipRoot>
          <HistogramsDialog />
        </TooltipRoot>
      </IpcProvider>,
    );
    const dialog = await screen.findByRole("dialog", { name: "Histograms" });
    expect(within(dialog).getByText(/No preview is on screen for the selected item/)).toBeTruthy();
  });
});
