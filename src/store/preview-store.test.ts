/**
 * Preview store: stale-result suppression and the approximation badge.
 *
 * The badge is the thing the brief is strictest about — the user must always be able to
 * tell whether they are looking at a real export or a cheap approximation — so every state
 * it can take is asserted here.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { PreviewResult } from "../bindings/preview";
import { FakeIpc } from "../ipc/fake/fake-ipc";
import { defaultExportSettings } from "../settings/defaults";
import { bindIpc } from "./ipc-binding";
import { approximationBadge, PREVIEW_DEBOUNCE_MS, resetPreviewStore, usePreviewStore } from "./preview-store";

function buffer(handle: string) {
  return {
    handle,
    width: 4,
    height: 4,
    channels: 4,
    format: "u8" as const,
    stride: 16,
    premultiplied: false,
    interpretation: "srgb8-display",
  };
}

function result(requestId: bigint, fidelity: "exact" | "approximate"): PreviewResult {
  return {
    request_id: requestId,
    item_id: "item-1",
    fidelity,
    cache_key: `key-${String(requestId)}`,
    byte_count:
      fidelity === "exact"
        ? { kind: "exact", bytes: 1234n }
        : { kind: "estimate", bytes: 900n, basis_note_index: 0 },
    notes: ["reduced to 1600 px"],
    output_display: buffer("out"),
    reference_display: buffer("ref"),
    original_display: buffer("orig"),
    changes: { entries: [], effective_contract: "visually_similar_lossy", contract_notes: [] },
    elapsed_ms: 10n,
    sdr_rendering_of_hdr: false,
  };
}

let fake: FakeIpc;

beforeEach(() => {
  resetPreviewStore();
  fake = new FakeIpc({ latencyMs: 0 });
  bindIpc(fake);
});

afterEach(() => {
  fake.dispose();
  bindIpc(null);
});

describe("stale suppression", () => {
  it("keeps the newest result and drops an older one that arrives late", async () => {
    await usePreviewStore.getState().request("item-1", defaultExportSettings("webp"), 0, "approximate");
    const pending = usePreviewStore.getState().pendingRequestId;
    expect(pending).not.toBeNull();

    usePreviewStore.getState().applyResult(result((pending as bigint) - 1n, "approximate"));
    expect(usePreviewStore.getState().result).toBeNull();

    usePreviewStore.getState().applyResult(result(pending as bigint, "approximate"));
    expect(usePreviewStore.getState().result?.request_id).toBe(pending);
    expect(usePreviewStore.getState().pendingRequestId).toBeNull();
  });

  it("drops a stale error too", () => {
    usePreviewStore.setState({ pendingRequestId: 10n });
    usePreviewStore
      .getState()
      .applyError("item-1", 9n, { code: "internal", message: "old", detail: null, suggestion: null });
    expect(usePreviewStore.getState().error).toBeNull();
  });

  it("debounces scheduling without promising the encode finishes in that time", () => {
    // The constant is a scheduling delay only; the test asserts it stays a small number
    // rather than creeping into "we guarantee a preview in N ms" territory.
    expect(PREVIEW_DEBOUNCE_MS).toBeGreaterThanOrEqual(150);
    expect(PREVIEW_DEBOUNCE_MS).toBeLessThanOrEqual(250);
  });
});

describe("approximationBadge", () => {
  it("says no preview when nothing has been requested", () => {
    expect(approximationBadge(usePreviewStore.getState()).kind).toBe("none");
  });

  it("says pending while a request is in flight, and which kind", () => {
    usePreviewStore.setState({ pendingFidelity: "exact" });
    const badge = approximationBadge(usePreviewStore.getState());
    expect(badge.kind).toBe("pending");
    expect(badge.note).toContain("full output");

    usePreviewStore.setState({ pendingFidelity: "approximate" });
    expect(approximationBadge(usePreviewStore.getState()).note).toContain("reduced-resolution");
  });

  it("distinguishes an exact export preview from an approximation", () => {
    usePreviewStore.setState({ pendingFidelity: null, result: result(1n, "exact") });
    const exact = approximationBadge(usePreviewStore.getState());
    expect(exact.kind).toBe("exact");
    expect(exact.note).toContain("real file size");

    usePreviewStore.setState({ result: result(2n, "approximate") });
    const approximate = approximationBadge(usePreviewStore.getState());
    expect(approximate.kind).toBe("approximate");
    expect(approximate.note).toContain("qualified estimate");
  });
});
