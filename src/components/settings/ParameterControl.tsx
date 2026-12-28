/**
 * Renders one codec parameter from its schema entry.
 *
 * The control type, tier and interaction predicate come from `src/settings/schema.ts`;
 * the bounds come from the probed capability registry with the documented fallback; the
 * explanation, units, engine support and interaction notes come from
 * `src/settings/docs.ts`. Nothing here is hard-coded per format, so a parameter cannot
 * appear in the UI without documentation — `settings-docs.test.ts` asserts that.
 *
 * **Where that documentation is rendered changed in the § 10 pass, not what it says.** The
 * whole `ParameterDoc` — effect, interaction notes, documented default, engines, the engine
 * field it maps to — used to be a paragraph, a bullet list and a mono line under every
 * single control. It is now the body of the control's `ⓘ` popover. The one-sentence
 * `effect` is additionally shown inline while the persisted Explain toggle is on.
 */
import type { CapabilityRegistry } from "../../bindings/capability";
import type { EncodeParams, PaletteQuantization, PngFilter } from "../../bindings/params";
import type { Cicp } from "../../bindings/color";
import { DEFAULT_PALETTE, type EncodeFormat } from "../../settings/defaults";
import type { FieldSpec } from "../../settings/schema";
import { resolveChoices, resolveDoc, resolveRange } from "../../hooks/useParameterRange";
import {
  MultiToggle,
  NumberField,
  OptionalNumberField,
  SelectField,
  SliderField,
  ToggleField,
  type FieldChrome,
} from "../ui/fields";
import { Badge, Explanation, InfoAffordance, NoteList } from "../ui/primitives";

const PNG_FILTERS: PngFilter[] = [
  "none",
  "sub",
  "up",
  "average",
  "paeth",
  "min_sum",
  "entropy",
  "bigrams",
  "big_ent",
  "brute",
];
const PNG_FILTER_LABELS: Record<PngFilter, string> = {
  none: "None",
  sub: "Sub",
  up: "Up",
  average: "Average",
  paeth: "Paeth",
  min_sum: "Min sum",
  entropy: "Entropy",
  bigrams: "Bigrams",
  big_ent: "Big entropy",
  brute: "Brute force",
};

export type ParameterControlProps = {
  format: EncodeFormat;
  field: FieldSpec;
  registry: CapabilityRegistry | null;
  /** Current parameters, used by the interaction predicate. */
  params: EncodeParams;
  /** Value at this key, or the mixed marker. */
  read: { mixed: false; value: unknown } | { mixed: true; values: unknown[] };
  onChange: (value: unknown, label: string) => void;
  /** Rendered next to the label (per-item override marker). */
  action?: React.ReactNode;
};

function asNumber(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

export function ParameterControl({
  format,
  field,
  registry,
  params,
  read,
  onChange,
  action,
}: ParameterControlProps): React.ReactNode {
  const doc = resolveDoc(registry, format, field.key);
  const active = field.activeWhen ? field.activeWhen(params) : true;
  const label = doc?.label ?? field.key;
  const value = read.mixed ? undefined : read.value;

  const chrome: FieldChrome = {
    label,
    ...(doc?.units ? { units: doc.units } : {}),
    disabled: !active,
    ...(field.inertReason ? { inertReason: field.inertReason } : {}),
    mixed: read.mixed,
    ...(action ? { action } : {}),
    ...(doc ? { explain: doc.effect } : {}),
    info: doc ? (
      <>
        <Explanation>{doc.effect}</Explanation>
        {doc.interactions.length > 0 ? (
          <>
            <p className="do-label">Interactions</p>
            <NoteList notes={doc.interactions} />
          </>
        ) : null}
        <p className="do-hint font-mono">
          Default {doc.defaultText} · {doc.engines} · maps to {doc.mapsTo}
        </p>
      </>
    ) : (
      <Explanation tone="warn">
        This parameter has no documentation entry, which is a bug: brief §6 requires units, defaults, range,
        effect and interactions for every setting.
      </Explanation>
    ),
  };

  const control = field.control;

  switch (control.kind) {
    case "slider": {
      const range = resolveRange(registry, format, field.key, control);
      if (!range) return null;
      return (
        <SliderField
          chrome={chrome}
          value={asNumber(value, range.registryDefault ?? range.min)}
          min={range.min}
          max={range.max}
          step={range.step}
          rangeSource={range.source}
          onChange={(next) => {
            onChange(next, label);
          }}
        />
      );
    }

    case "number": {
      const range = resolveRange(registry, format, field.key, control);
      return (
        <NumberField
          chrome={chrome}
          value={typeof value === "number" ? value : null}
          {...(range ? { min: range.min, max: range.max, step: range.step } : {})}
          onChange={(next) => {
            onChange(next, label);
          }}
        />
      );
    }

    case "optional-number": {
      const range = resolveRange(registry, format, field.key, control);
      if (!range) return null;
      return (
        <OptionalNumberField
          chrome={chrome}
          value={typeof value === "number" ? value : null}
          min={range.min}
          max={range.max}
          step={range.step}
          unsetLabel={control.unsetLabel}
          onChange={(next) => {
            onChange(next, label);
          }}
        />
      );
    }

    case "toggle":
      return (
        <ToggleField
          chrome={chrome}
          checked={value === true}
          onChange={(next) => {
            onChange(next, label);
          }}
        />
      );

    case "select": {
      const options = resolveChoices(registry, format, field.key, control.options);
      return (
        <SelectField
          chrome={chrome}
          value={typeof value === "string" ? value : typeof value === "number" ? String(value) : null}
          options={options}
          onChange={(next) => {
            onChange(coerceSelect(field.key, next, params), label);
          }}
        />
      );
    }

    case "select-optional": {
      const options = [
        { value: "__unset__", label: control.unsetLabel },
        ...resolveChoices(registry, format, field.key, control.options),
      ];
      return (
        <SelectField
          chrome={chrome}
          value={typeof value === "string" ? value : "__unset__"}
          options={options}
          onChange={(next) => {
            onChange(next === "__unset__" ? null : next, label);
          }}
        />
      );
    }

    case "optional-bit-depth": {
      const options = [
        { value: "__unset__", label: control.unsetLabel },
        ...control.options.map((bits) => ({ value: String(bits), label: `${String(bits)}-bit` })),
      ];
      return (
        <SelectField
          chrome={chrome}
          value={typeof value === "number" ? String(value) : "__unset__"}
          options={options}
          onChange={(next) => {
            onChange(next === "__unset__" ? null : Number.parseInt(next, 10), label);
          }}
        />
      );
    }

    case "optional-group": {
      const enabled = value !== null && value !== undefined;
      return (
        <ToggleField
          chrome={chrome}
          checked={enabled}
          onChange={(next) => {
            onChange(next ? defaultForGroup(field.key) : null, label);
          }}
        />
      );
    }

    // The three cases below build their own header because a multi-toggle has no single
    // value slot. Each keeps the same anatomy as `FieldShell`: label · ⓘ · chips, with
    // the "empty selection means X" fact moved into the popover rather than under the row.
    case "png-filters": {
      const current = Array.isArray(value) ? (value as PngFilter[]) : [];
      return (
        <div className="space-y-1">
          <GroupHeader
            label={label}
            info={
              <>
                {chrome.info}
                <Explanation>An empty selection lets the optimisation level choose the filters.</Explanation>
              </>
            }
            chip={current.length === 0 ? "Level chooses" : `${String(current.length)} selected`}
          />
          <MultiToggle
            label={label}
            values={current}
            options={PNG_FILTERS.map((f) => ({ value: f, label: PNG_FILTER_LABELS[f] }))}
            onChange={(next) => {
              onChange(next, label);
            }}
          />
        </div>
      );
    }

    case "ico-sizes": {
      const sizes = Array.isArray(value) ? (value as number[]) : [];
      return (
        <div className="space-y-1">
          <GroupHeader
            label={label}
            info={
              <>
                {chrome.info}
                <Explanation>With nothing selected, only the source size is written.</Explanation>
              </>
            }
            chip={sizes.length === 0 ? "Source size only" : `${String(sizes.length)} sizes`}
          />
          <MultiToggle
            label={label}
            values={sizes.map(String)}
            options={[16, 24, 32, 48, 64, 128, 256].map((s) => ({
              value: String(s),
              label: `${String(s)} px`,
            }))}
            onChange={(next) => {
              onChange(
                next.map((s) => Number.parseInt(s, 10)).sort((a, b) => a - b),
                label,
              );
            }}
          />
        </div>
      );
    }

    case "cicp": {
      const cicp = (value ?? null) as Cicp | null;
      return (
        <div className="space-y-2">
          <ToggleField
            chrome={chrome}
            checked={cicp !== null}
            onChange={(next) => {
              onChange(next ? { primaries: 1, transfer: 13, matrix: 1, full_range: true } : null, label);
            }}
          />
          {cicp ? (
            <div className="grid grid-cols-3 gap-2">
              {(["primaries", "transfer", "matrix"] as const).map((part) => (
                <NumberField
                  key={part}
                  chrome={{ label: part.charAt(0).toUpperCase() + part.slice(1), units: "H.273 code point" }}
                  value={cicp[part]}
                  min={0}
                  max={255}
                  step={1}
                  onChange={(next) => {
                    onChange({ ...cicp, [part]: next }, label);
                  }}
                />
              ))}
            </div>
          ) : null}
          {cicp ? (
            <ToggleField
              chrome={{ label: "Full range flag" }}
              checked={cicp.full_range}
              onChange={(next) => {
                onChange({ ...cicp, full_range: next }, label);
              }}
            />
          ) : null}
        </div>
      );
    }
  }
}

/** Label · ⓘ · state chip, for the multi-value controls that have no single value slot. */
function GroupHeader({
  label,
  info,
  chip,
}: {
  label: string;
  info: React.ReactNode;
  chip?: string;
}): React.ReactNode {
  return (
    <div className="flex items-center justify-between gap-2">
      <div className="flex min-w-0 items-center gap-1">
        <p className="do-label">{label}</p>
        <InfoAffordance label={label}>{info}</InfoAffordance>
      </div>
      {chip ? <Badge tone="neutral">{chip}</Badge> : null}
    </div>
  );
}

/** Discriminated-union switches need the whole object rebuilt, not just the tag. */
function coerceSelect(key: string, next: string, params: EncodeParams): unknown {
  if (key === "quality.kind") {
    // Quality value and Butteraugli distance are different scales: switching resets to
    // the destination default rather than reinterpreting the old number.
    return next;
  }
  if (key.endsWith("deflate.kind")) {
    return next;
  }
  if (key === "bit_depth" || key.endsWith(".bit_depth")) {
    return Number.parseInt(next, 10);
  }
  if (key === "lossless_transform.rotate") {
    return Number.parseInt(next, 10);
  }
  void params;
  return next;
}

/** Default object when an optional group is switched on. */
function defaultForGroup(key: string): unknown {
  if (key.endsWith("palette")) return { ...DEFAULT_PALETTE } satisfies PaletteQuantization;
  if (key === "lossless_transform") {
    return {
      optimize_coding: true,
      progressive: false,
      rotate: 0,
      flip_h: false,
      flip_v: false,
      trim: false,
      crop: null,
      strip_markers: false,
    };
  }
  return {};
}

/**
 * Switching the quality *kind* also needs the value replaced, because 82 on the quality
 * scale and 82 on the distance scale are not the same request. The panel calls this so
 * the change lands as one undo step.
 */
export function qualityKindPatch(kind: string): { kind: string; value: number } {
  return kind === "distance" ? { kind: "distance", value: 1 } : { kind: "quality", value: 82 };
}

/** Switching the Deflate backend replaces the whole variant with its own field. */
export function deflatePatch(kind: string): { kind: string; compression?: number; iterations?: number } {
  return kind === "zopfli" ? { kind: "zopfli", iterations: 15 } : { kind: "libdeflate", compression: 11 };
}
