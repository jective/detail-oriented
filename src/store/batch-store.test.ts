/**
 * Batch store: naming-template validation, the overwrite confirmation gate, and the
 * ordering rules that stop a replayed or out-of-order progress event from moving the bar
 * backwards.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { ProgressEvent } from "../bindings/job";
import { FakeIpc } from "../ipc/fake/fake-ipc";
import { bindIpc } from "./ipc-binding";
import { resetAppStore } from "./app-store";
import { resetBatchStore, useBatchStore, validateNamingTemplate } from "./batch-store";
import { defaultExportSettings } from "../settings/defaults";

let fake: FakeIpc;

beforeEach(() => {
  resetBatchStore();
  resetAppStore();
  fake = new FakeIpc({ latencyMs: 0 });
  bindIpc(fake);
});

afterEach(() => {
  fake.dispose();
  bindIpc(null);
});

describe("validateNamingTemplate", () => {
  it("accepts the default template", () => {
    expect(validateNamingTemplate("{name}-optimized.{ext}")).toEqual({ errors: [], warnings: [] });
  });

  it("rejects an empty template", () => {
    expect(validateNamingTemplate("   ").errors).toContain("The naming template cannot be empty.");
  });

  it("rejects an unknown token", () => {
    expect(validateNamingTemplate("{name}.{nope}").errors[0]).toContain("{nope}");
  });

  it("accepts the parameterised date and counter tokens", () => {
    expect(validateNamingTemplate("{date:YYYY-MM-DD}-{counter:4}.{ext}").errors).toEqual([]);
  });

  it("warns rather than errors when {ext} is missing, because a literal extension is legal", () => {
    const result = validateNamingTemplate("{name}.jpg");
    expect(result.errors).toEqual([]);
    expect(result.warnings.join(" ")).toContain("{ext}");
  });

  it("rejects characters Windows cannot put in a file name", () => {
    expect(validateNamingTemplate("{name}?.{ext}").errors.join(" ")).toContain("< > :");
  });

  it("rejects a template that expands to a reserved device name", () => {
    expect(validateNamingTemplate("con.{ext}").errors.join(" ")).toContain("reserved Windows device name");
  });
});

describe("output settings", () => {
  it("invalidates the preflight whenever the plan changes", async () => {
    await useBatchStore.getState().runPreflight(["a"], defaultExportSettings("webp"), {});
    expect(useBatchStore.getState().preflight).not.toBeNull();
    useBatchStore.getState().setNamingTemplate("{name}.{ext}");
    // A preflight describes one plan; keeping it after the plan changed would show paths
    // that will not be written.
    expect(useBatchStore.getState().preflight).toBeNull();
    expect(useBatchStore.getState().overwritesConfirmed).toBe(false);
  });

  it("registers a picked output folder as the destination root", async () => {
    await useBatchStore.getState().pickOutputFolder();
    const state = useBatchStore.getState();
    expect(state.outputFolder).not.toBeNull();
    expect(state.output.location.kind).toBe("folder");
  });
});

describe("overwrite gate", () => {
  it("refuses to start an overwrite batch until the exact file list is confirmed", async () => {
    useBatchStore.getState().setCollision("overwrite");
    useBatchStore.setState({
      preflight: { issues: [], overwrites: ["D:\\out\\a.webp"], planned_outputs: [] },
    });

    const rejected = await useBatchStore.getState().start(["a"], defaultExportSettings("webp"), {}, {});
    expect(rejected).toBeNull();
    expect(useBatchStore.getState().error?.code).toBe("preflight_rejected");

    useBatchStore.getState().confirmOverwrites(true);
    const jobId = await useBatchStore.getState().start(["a"], defaultExportSettings("webp"), {}, {});
    expect(jobId).not.toBeNull();
  });

  it("does not gate when nothing would be overwritten", async () => {
    useBatchStore.getState().setCollision("overwrite");
    useBatchStore.setState({ preflight: { issues: [], overwrites: [], planned_outputs: [] } });
    const jobId = await useBatchStore.getState().start(["a"], defaultExportSettings("webp"), {}, {});
    expect(jobId).not.toBeNull();
  });
});

describe("progress ordering", () => {
  function event(seq: bigint, fraction: number): ProgressEvent {
    return {
      job_id: "job-1",
      item_id: "item-1",
      seq,
      stage: "encoding",
      progress: { kind: "fraction", value: fraction },
      timestamp_ms: 0n,
    };
  }

  beforeEach(() => {
    useBatchStore.setState({ job: { jobId: "job-1", status: null, perItem: {}, lastSeq: 0n } });
  });

  it("applies events in sequence order", () => {
    useBatchStore.getState().applyProgress(event(1n, 0.25));
    useBatchStore.getState().applyProgress(event(2n, 0.5));
    expect(useBatchStore.getState().job?.perItem["item-1"]?.fraction).toBe(0.5);
    expect(useBatchStore.getState().job?.lastSeq).toBe(2n);
  });

  it("drops a replayed or out-of-order event rather than moving the bar backwards", () => {
    useBatchStore.getState().applyProgress(event(5n, 0.9));
    useBatchStore.getState().applyProgress(event(3n, 0.1));
    expect(useBatchStore.getState().job?.perItem["item-1"]?.fraction).toBe(0.9);
    expect(useBatchStore.getState().job?.lastSeq).toBe(5n);
  });

  it("ignores events for a different job", () => {
    useBatchStore.getState().applyProgress({ ...event(1n, 0.5), job_id: "other" });
    expect(useBatchStore.getState().job?.lastSeq).toBe(0n);
  });

  it("records an indeterminate stage as having no percentage rather than guessing one", () => {
    useBatchStore.getState().applyProgress({
      ...event(1n, 0),
      progress: { kind: "indeterminate" },
    });
    expect(useBatchStore.getState().job?.perItem["item-1"]?.fraction).toBeNull();
  });
});
