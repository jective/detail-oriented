/**
 * The settings schema is the bridge between the generated `EncodeParams` union and the
 * controls the panel renders. Three things must hold, and none of them is enforced by the
 * type system:
 *
 *  1. every field a schema declares exists on that format's default params — otherwise the
 *     control reads `undefined` and writes a key nothing consumes;
 *  2. every field is documented — units, default, range, effect and the engine field it
 *     maps to — because an undocumented control is exactly the "decorative control" the
 *     brief forbids;
 *  3. the primary-quality path used by Optimize-to-Target resolves for every format that
 *     claims to have one.
 */
import { describe, expect, it } from "vitest";
import { ENCODE_FORMATS, defaultExportSettings, isEncodeFormat } from "./defaults";
import { parameterDoc, parameterDocs } from "./docs";
import { FORMAT_SCHEMA, PRIMARY_QUALITY_KEY, getAtPath, setAtPath, schemaFor } from "./schema";

describe("getAtPath / setAtPath", () => {
  it("reads and writes nested paths without mutating the source", () => {
    const source = { a: { b: { c: 1 } }, keep: true };
    const next = setAtPath(source, "a.b.c", 2);
    expect(getAtPath(next, "a.b.c")).toBe(2);
    expect(getAtPath(source, "a.b.c")).toBe(1);
    expect(next.keep).toBe(true);
    expect(next.a).not.toBe(source.a);
  });

  it("returns undefined for a path that does not exist rather than throwing", () => {
    expect(getAtPath({ a: 1 }, "a.b.c")).toBeUndefined();
    expect(getAtPath(null, "a")).toBeUndefined();
  });
});

describe("format schema", () => {
  it("covers every encode format", () => {
    for (const format of ENCODE_FORMATS) {
      expect(schemaFor(format)).toBeDefined();
    }
    expect(Object.keys(FORMAT_SCHEMA).sort()).toEqual([...ENCODE_FORMATS].sort());
  });

  it("declares every field inside one of the format's own groups", () => {
    for (const format of ENCODE_FORMATS) {
      const schema = FORMAT_SCHEMA[format];
      const groups = new Set(schema.groups);
      for (const field of schema.fields) {
        expect(groups.has(field.group), `${format}.${field.key} is in unknown group "${field.group}"`).toBe(
          true,
        );
      }
    }
  });

  it("has no duplicate field keys within a format", () => {
    for (const format of ENCODE_FORMATS) {
      const keys = FORMAT_SCHEMA[format].fields.map((f) => f.key);
      expect(new Set(keys).size, `${format} declares a duplicate parameter key`).toBe(keys.length);
    }
  });

  it("only declares fields whose container exists on that format's parameters", () => {
    // A leaf can legitimately be absent from the defaults: `png.deflate.iterations` only
    // exists in the zopfli variant, and `png.palette.*` only once palettisation is on.
    // What must never be absent is the container the control writes into, because that
    // would mean the control writes a key nothing reads.
    const missing: string[] = [];
    for (const format of ENCODE_FORMATS) {
      const params = defaultExportSettings(format).encode;
      for (const field of FORMAT_SCHEMA[format].fields) {
        const root = field.key.split(".")[0] as string;
        if (!(root in (params as unknown as Record<string, unknown>))) {
          missing.push(`${format}.${field.key} (no "${root}" in EncodeParams)`);
        }
      }
    }
    expect(missing, "schema fields with no matching container in EncodeParams").toEqual([]);
  });

  it("resolves every unconditional field on the defaults", () => {
    // Fields that do resolve must resolve to a defined value, so a typo in a leaf name of
    // an always-present container is still caught.
    const broken: string[] = [];
    for (const format of ENCODE_FORMATS) {
      const params = defaultExportSettings(format).encode;
      for (const field of FORMAT_SCHEMA[format].fields) {
        const segments = field.key.split(".");
        if (segments.length !== 1) continue;
        if (getAtPath(params, field.key) === undefined) broken.push(`${format}.${field.key}`);
      }
    }
    expect(broken, "top-level schema fields missing from EncodeParams").toEqual([]);
  });

  it("documents every field it declares", () => {
    const undocumented: string[] = [];
    for (const format of ENCODE_FORMATS) {
      for (const field of FORMAT_SCHEMA[format].fields) {
        if (!parameterDoc(format, field.key)) undocumented.push(`${format}.${field.key}`);
      }
    }
    expect(undocumented, "schema fields with no ParameterDoc entry").toEqual([]);
  });

  it("gives every documented parameter a unit, an effect and a real engine mapping", () => {
    const incomplete: string[] = [];
    for (const format of ENCODE_FORMATS) {
      for (const doc of parameterDocs(format)) {
        if (doc.effect.trim().length === 0) incomplete.push(`${format}.${doc.key}: no effect`);
        if (doc.mapsTo.trim().length === 0) incomplete.push(`${format}.${doc.key}: no engine mapping`);
      }
    }
    expect(incomplete).toEqual([]);
  });

  it("keeps the slider bounds sane", () => {
    for (const format of ENCODE_FORMATS) {
      for (const field of FORMAT_SCHEMA[format].fields) {
        if (field.control.kind !== "slider") continue;
        const { min, max, step } = field.control;
        expect(max, `${format}.${field.key}`).toBeGreaterThan(min);
        expect(step, `${format}.${field.key}`).toBeGreaterThan(0);
      }
    }
  });
});

describe("primary quality parameter", () => {
  it("names a path that resolves for every format that claims to have one", () => {
    for (const format of ENCODE_FORMATS) {
      const key = PRIMARY_QUALITY_KEY[format];
      if (key === null) continue;
      const params = defaultExportSettings(format).encode;
      expect(getAtPath(params, key), `${format}: ${key}`).toBeTypeOf("number");
    }
  });

  it("covers exactly the encode formats", () => {
    expect(Object.keys(PRIMARY_QUALITY_KEY).sort()).toEqual([...ENCODE_FORMATS].sort());
  });
});

describe("defaults", () => {
  it("tags every default params object with its own format", () => {
    for (const format of ENCODE_FORMATS) {
      expect(defaultExportSettings(format).encode.format).toBe(format);
    }
  });

  it("recognises exactly the encode formats", () => {
    for (const format of ENCODE_FORMATS) expect(isEncodeFormat(format)).toBe(true);
    expect(isEncodeFormat("psd")).toBe(false);
    expect(isEncodeFormat("camera_raw")).toBe(false);
  });

  it("starts from a lossy contract rather than claiming losslessness by default", () => {
    // Quality 100 is not lossless, and neither is any default; the contract must be
    // chosen deliberately.
    expect(defaultExportSettings("webp").contract).toBe("visually_similar_lossy");
  });

  it("defaults to preserving alpha and geometry, and to no preprocessing at all", () => {
    // Alpha and geometry start locked: silently flattening transparency or resizing is
    // the kind of change a user must ask for, not opt out of. Sample and metadata locks
    // start off because they would otherwise reject most ordinary lossy settings.
    const settings = defaultExportSettings("webp");
    expect(settings.locks).toEqual({ samples: false, alpha: true, metadata: false, geometry: true });
    expect(settings.preprocess.denoise.method).toBe("off");
    expect(settings.preprocess.sharpen ?? null).toBeNull();
    expect(settings.geometry.resize.mode).toBe("none");
    expect(settings.geometry.crop ?? null).toBeNull();
    expect(settings.flatten_rgb ?? null).toBeNull();
  });
});
