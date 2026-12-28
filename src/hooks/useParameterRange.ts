/**
 * Resolves a parameter's numeric bounds and documentation.
 *
 * Brief §6 requires ranges to come from the real engine. The capability registry carries
 * probed `NumericRange`s per format; when one exists it wins and the control is labelled
 * "range probed from this build". When the registry has nothing for that key, the
 * documented fallback from `src/settings/docs.ts` / `schema.ts` is used and labelled
 * "documented range (registry silent)" so the user is never told a bound was measured
 * when it was not.
 */
import type { CapabilityRegistry, NumericRange, ParameterSpec } from "../bindings/capability";
import type { EncodeFormat } from "../settings/defaults";
import { parameterDoc, type ParameterDoc } from "../settings/docs";
import type { ControlSpec } from "../settings/schema";

export type ResolvedRange = {
  min: number;
  max: number;
  step: number;
  /** Where the bounds came from. */
  source: "registry" | "documented";
  /** Probed default, when the registry supplied one. */
  registryDefault: number | null;
};

/** Look up the probed spec for a parameter key. */
export function registrySpec(
  registry: CapabilityRegistry | null,
  format: EncodeFormat,
  key: string,
): ParameterSpec | null {
  const specs = registry?.parameters[format];
  if (!specs) return null;
  return specs.find((s) => s.key === key) ?? null;
}

function fallbackRange(control: ControlSpec): { min: number; max: number; step: number } | null {
  if (control.kind === "slider" || control.kind === "number" || control.kind === "optional-number") {
    return { min: control.min, max: control.max, step: control.step };
  }
  return null;
}

/** Resolve the bounds a numeric control should use. */
export function resolveRange(
  registry: CapabilityRegistry | null,
  format: EncodeFormat,
  key: string,
  control: ControlSpec,
): ResolvedRange | null {
  const spec = registrySpec(registry, format, key);
  const probed: NumericRange | null = spec?.range ?? null;
  if (probed) {
    return {
      min: probed.min,
      max: probed.max,
      step: probed.step > 0 ? probed.step : 1,
      source: "registry",
      registryDefault: probed.default,
    };
  }
  const fallback = fallbackRange(control);
  if (!fallback) return null;
  return { ...fallback, source: "documented", registryDefault: null };
}

/** Choices a select control should offer: probed list when present, schema list otherwise. */
export function resolveChoices(
  registry: CapabilityRegistry | null,
  format: EncodeFormat,
  key: string,
  options: ReadonlyArray<{ value: string; label: string }>,
): Array<{ value: string; label: string; disabled?: boolean; note?: string }> {
  const spec = registrySpec(registry, format, key);
  const probed = spec?.choices;
  if (!probed || probed.length === 0) return options.map((o) => ({ ...o }));
  const allowed = new Set(probed);
  return options.map((option) =>
    allowed.has(option.value)
      ? { ...option }
      : {
          ...option,
          disabled: true,
          note: "Not accepted by the engine in this installation — see About › Codec Capabilities.",
        },
  );
}

/** Documentation for a parameter, with the registry's own strings preferred where present. */
export function resolveDoc(
  registry: CapabilityRegistry | null,
  format: EncodeFormat,
  key: string,
): (ParameterDoc & { engineList: string[] }) | null {
  const doc = parameterDoc(format, key);
  if (!doc) return null;
  const spec = registrySpec(registry, format, key);
  return {
    ...doc,
    // The registry's `effect`/`maps_to`/`units` come from the engine probe; prefer them.
    effect: spec?.effect ?? doc.effect,
    mapsTo: spec?.maps_to ?? doc.mapsTo,
    units: spec?.units ?? doc.units,
    interactions: spec?.interactions ?? doc.interactions,
    engineList: spec?.engines ? [...spec.engines] : [],
  };
}
