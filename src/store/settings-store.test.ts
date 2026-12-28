/**
 * Settings store: batch default vs per-item overrides, mixed-value reads, section and
 * group resets, format migration, validation, and the single-undo-step guarantee.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { FakeIpc } from "../ipc/fake/fake-ipc";
import { defaultExportSettings } from "../settings/defaults";
import { getAtPath } from "../settings/schema";
import { bindIpc } from "./ipc-binding";
import { resetAppStore, useAppStore } from "./app-store";
import { editedFormat, editTargets, resetSettingsStore, useSettingsStore } from "./settings-store";

let fake: FakeIpc;

beforeEach(() => {
  resetSettingsStore();
  resetAppStore();
  fake = new FakeIpc({ latencyMs: 0 });
  bindIpc(fake);
});

afterEach(() => {
  fake.dispose();
  bindIpc(null);
});

describe("edit targets", () => {
  it("edits the batch default until override mode is switched on", () => {
    const store = useSettingsStore.getState();
    expect(editTargets(store, ["a", "b"])).toEqual([]);
    store.setOverrideMode(true);
    expect(editTargets(useSettingsStore.getState(), ["a", "b"])).toEqual(["a", "b"]);
  });

  it("writes the batch default and leaves overrides alone", () => {
    useSettingsStore.getState().setParam([], "encode.quality", 55, "Quality");
    expect(getAtPath(useSettingsStore.getState().base.encode, "quality")).toBe(55);
    expect(useSettingsStore.getState().overrides).toEqual({});
  });

  it("writes an override for every selected item without touching the default", () => {
    const store = useSettingsStore.getState();
    store.setOverrideMode(true);
    store.setParam(["a", "b"], "encode.quality", 40, "Quality");
    const state = useSettingsStore.getState();
    expect(getAtPath(state.overrides.a?.encode ?? {}, "quality")).toBe(40);
    expect(getAtPath(state.overrides.b?.encode ?? {}, "quality")).toBe(40);
    expect(getAtPath(state.base.encode, "quality")).not.toBe(40);
  });

  it("falls back to the batch default for items with no override", () => {
    const store = useSettingsStore.getState();
    store.setOverrideMode(true);
    store.setParam(["a"], "encode.quality", 33, "Quality");
    const state = useSettingsStore.getState();
    expect(getAtPath(state.effective("a").encode, "quality")).toBe(33);
    expect(state.effective("zzz")).toEqual(state.base);
  });

  it("drops overrides for the named items only", () => {
    const store = useSettingsStore.getState();
    store.setOverrideMode(true);
    store.setParam(["a", "b"], "encode.quality", 40, "Quality");
    useSettingsStore.getState().clearOverrides(["a"]);
    expect(useSettingsStore.getState().overrides.a).toBeUndefined();
    expect(useSettingsStore.getState().overrides.b).toBeDefined();
  });
});

describe("readAcross", () => {
  it("reports a single value when the selection agrees", () => {
    const read = useSettingsStore.getState().readAcross(["a", "b"], "encode.quality");
    expect(read.mixed).toBe(false);
  });

  it("reports mixed when overridden items disagree", () => {
    const store = useSettingsStore.getState();
    store.setOverrideMode(true);
    store.setParam(["a"], "encode.quality", 10, "Quality");
    store.setParam(["b"], "encode.quality", 90, "Quality");
    const read = useSettingsStore.getState().readAcross(["a", "b"], "encode.quality");
    expect(read.mixed).toBe(true);
    if (read.mixed) expect(read.values).toEqual([10, 90]);
  });

  it("is never mixed while editing the batch default, whatever is selected", () => {
    // The batch default is one value by definition; a "mixed" marker there would be a lie.
    const store = useSettingsStore.getState();
    store.setOverrideMode(true);
    store.setParam(["a"], "encode.quality", 10, "Quality");
    store.setOverrideMode(false);
    expect(useSettingsStore.getState().readAcross(["a", "b"], "encode.quality").mixed).toBe(false);
  });
});

describe("resets", () => {
  it("resets one codec group back to the documented defaults in a single undo step", () => {
    const store = useSettingsStore.getState();
    store.setParam([], "encode.quality", 12, "Quality");
    const before = useSettingsStore.getState().history.past.length;

    useSettingsStore.getState().resetGroup([], "Mode & quality");
    const after = useSettingsStore.getState();
    expect(getAtPath(after.base.encode, "quality")).toBe(
      getAtPath(defaultExportSettings("webp").encode, "quality"),
    );
    expect(after.history.past.length).toBe(before + 1);

    after.undo();
    expect(getAtPath(useSettingsStore.getState().base.encode, "quality")).toBe(12);
  });

  it("resets a whole non-codec section", () => {
    useSettingsStore.getState().setParam([], "metadata.write_sidecar", true, "Sidecar");
    expect(useSettingsStore.getState().base.metadata.write_sidecar).toBe(true);
    useSettingsStore.getState().resetSection([], "metadata");
    expect(useSettingsStore.getState().base.metadata.write_sidecar).toBe(
      defaultExportSettings("webp").metadata.write_sidecar,
    );
  });
});

describe("format switching", () => {
  it("migrates through the backend and records what changed", async () => {
    await useSettingsStore.getState().switchFormat([], "avif");
    const state = useSettingsStore.getState();
    expect(state.base.encode.format).toBe("avif");
    expect(state.migrationNotes.length).toBeGreaterThan(0);
  });

  it("is one undo step, so the previous format comes back whole", async () => {
    await useSettingsStore.getState().switchFormat([], "avif");
    useSettingsStore.getState().undo();
    expect(useSettingsStore.getState().base.encode.format).toBe("webp");
  });

  it("does nothing when the destination is already the current format", async () => {
    const before = useSettingsStore.getState().history.past.length;
    await useSettingsStore.getState().switchFormat([], "webp");
    expect(useSettingsStore.getState().history.past.length).toBe(before);
  });

  it("reports a rejected migration as a notice instead of leaving the settings half-changed", async () => {
    const failing = new FakeIpc({ latencyMs: 0 });
    failing.migrateSettings = () =>
      Promise.reject({
        code: "unsupported_format",
        message: "AVIF cannot be an export destination in this build.",
        detail: null,
        suggestion: "See About › Codec Capabilities.",
      });
    bindIpc(failing);
    await useSettingsStore.getState().switchFormat([], "avif");
    expect(useSettingsStore.getState().base.encode.format).toBe("webp");
    const notices = useAppStore.getState().notices;
    expect(notices.at(-1)?.title).toContain("AVIF");
    failing.dispose();
  });

  it("chooses the format the panel should render for the current edit target", () => {
    const store = useSettingsStore.getState();
    expect(editedFormat(store, [])).toBe("webp");
  });
});

describe("validation", () => {
  it("stores a result per item", async () => {
    const items = await fake.queueList();
    const id = items[0]?.id;
    expect(id).toBeDefined();
    await useSettingsStore.getState().validate([id as string]);
    const validation = useSettingsStore.getState().validation[id as string];
    expect(validation).toBeDefined();
    expect(validation?.changes.effective_contract).toBeDefined();
    expect(useSettingsStore.getState().validating).toBe(false);
  });

  it("turns a rejected validation into a blocking error rather than a silent pass", async () => {
    const failing = new FakeIpc({ latencyMs: 0 });
    failing.validateSettings = () =>
      Promise.reject({ code: "internal", message: "validator crashed", detail: null, suggestion: null });
    bindIpc(failing);
    await useSettingsStore.getState().validate(["whatever"]);
    const validation = useSettingsStore.getState().validation.whatever;
    expect(validation?.errors[0]?.message).toBe("validator crashed");
    failing.dispose();
  });

  it("does nothing with an empty selection", async () => {
    await useSettingsStore.getState().validate([]);
    expect(useSettingsStore.getState().validation).toEqual({});
  });
});

describe("presets and projects", () => {
  it("applying a preset replaces the default, clears overrides and is one undo step", () => {
    const store = useSettingsStore.getState();
    store.setOverrideMode(true);
    store.setParam(["a"], "encode.quality", 11, "Quality");
    const preset = {
      schema_version: 1,
      id: "p1",
      name: "Web hero",
      description: "",
      builtin: false,
      settings: defaultExportSettings("avif"),
      modified_at: new Date(0).toISOString(),
    };
    useSettingsStore.getState().applyPreset(preset);
    const after = useSettingsStore.getState();
    expect(after.base.encode.format).toBe("avif");
    expect(after.overrides).toEqual({});
    expect(after.appliedPreset?.name).toBe("Web hero");

    after.undo();
    expect(useSettingsStore.getState().overrides.a).toBeDefined();
  });

  it("hydrating a project is invisible to undo history", () => {
    useSettingsStore.getState().setParam([], "encode.quality", 22, "Quality");
    useSettingsStore.getState().hydrateFromProject({
      base: defaultExportSettings("jpeg"),
      overrides: {},
      masks: {},
    });
    const after = useSettingsStore.getState();
    expect(after.base.encode.format).toBe("jpeg");
    expect(after.canUndo()).toBe(false);
  });
});

describe("protection masks", () => {
  it("adds, replaces and removes regions, each as an undo step", () => {
    const region = {
      id: "m1",
      name: "Face",
      points: [
        [0, 0],
        [10, 0],
        [10, 10],
        [0, 10],
      ] as Array<[number, number]>,
      feather_px: 4,
      strength: 1,
      enabled: true,
    };
    useSettingsStore.getState().upsertMaskRegion("a", region);
    expect(useSettingsStore.getState().masksFor("a").regions).toHaveLength(1);

    useSettingsStore.getState().upsertMaskRegion("a", { ...region, name: "Renamed" });
    expect(useSettingsStore.getState().masksFor("a").regions).toHaveLength(1);
    expect(useSettingsStore.getState().masksFor("a").regions[0]?.name).toBe("Renamed");

    useSettingsStore.getState().removeMaskRegion("a", "m1");
    expect(useSettingsStore.getState().masksFor("a").regions).toHaveLength(0);
  });

  it("returns an empty mask set for an item with none, and for no item at all", () => {
    expect(useSettingsStore.getState().masksFor(null).regions).toEqual([]);
    expect(useSettingsStore.getState().masksFor("nothing").regions).toEqual([]);
  });
});
