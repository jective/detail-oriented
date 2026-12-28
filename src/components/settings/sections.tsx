/**
 * The non-codec settings sections: loss contract and locks, geometry, colour, metadata,
 * preprocessing and protection masks.
 *
 * All of them read and write through the same path-based accessors the codec accordion
 * uses, so per-item overrides and mixed-value indication behave identically everywhere,
 * and every change is one undo step.
 *
 * ## Copy budget (UI contract § 10)
 *
 * Every string in `src/settings/section-docs.ts` is still rendered; none of it is rendered
 * *at rest* any more. The mapping is mechanical:
 *
 *  · a control's explanation → its `info` (the ⓘ popover), and its one-sentence form → its
 *    `explain`, which appears only while the Explain toggle is on;
 *  · a section's `description` paragraph → the section header's ⓘ;
 *  · a sub-header's descriptive clause ("Density — metadata only, never changes pixels") →
 *    the bare heading plus a 2-word chip carrying the clause as its tooltip;
 *  · the metadata policy's kept/dropped field lists → a `Keeps N · drops M` disclosure;
 *  · a warning paragraph → a chip plus an ⓘ ("Expensive", "Resamples", "No ICC profile").
 */
import { useMemo } from "react";
import { Plus, RotateCcw, Trash2 } from "lucide-react";
import type { CapabilityRegistry } from "../../bindings/capability";
import type { ImageInfo } from "../../bindings/inspect";
import type {
  ExportSettings,
  Locks,
  LossContract,
  MaskRegion,
  ProtectionMasks,
} from "../../bindings/settings";
import type {
  IccAction,
  ProfileRef,
  RenderingIntent,
  SoftProof,
  UntaggedRgbPolicy,
} from "../../bindings/color";
import type { MetadataGroup, MetadataPolicy } from "../../bindings/metadata";
import type { DensityUnit, ResampleKernel, ResizeMode, RoundingPolicy } from "../../bindings/geometry";
import { CONTRACT_INFO, printSize, UNKNOWN } from "../../lib/format";
import {
  ANCHOR_LABELS,
  BPC_NOTE,
  COLOR_COPY,
  GEOMETRY_COPY,
  ICC_ACTION_INFO,
  INTENT_INFO,
  KERNEL_LABELS,
  KERNEL_NOTES,
  LOCK_INFO,
  METADATA_COPY,
  METADATA_GROUP_INFO,
  METADATA_POLICY_INFO,
  PREPROCESS_COPY,
  PREPROCESS_ORDER,
  ROUNDING_LABELS,
  UNTAGGED_RGB_INFO,
} from "../../settings/section-docs";
import {
  IconDensity,
  IconKernel,
  IconMaskPolygon,
  IconMaskRectangle,
  IconPrintSize,
  IconSoftProof,
} from "../../icons";
import {
  Badge,
  Button,
  DataRow,
  Disclosure,
  Explanation,
  IconButton,
  InfoAffordance,
  NoteList,
  Section,
} from "../ui/primitives";
import {
  CheckboxField,
  DiscardsMark,
  MultiToggle,
  NumberField,
  SelectField,
  SliderField,
  TextField,
  ToggleField,
  type FieldChrome,
} from "../ui/fields";
import { useIpc } from "../../ipc/provider";
import { useViewerStore, type MaskTool } from "../../store/viewer-store";

export type SectionProps = {
  settings: ExportSettings;
  info: ImageInfo | null;
  registry: CapabilityRegistry | null;
  advanced: boolean;
  read: (path: string) => { mixed: false; value: unknown } | { mixed: true; values: unknown[] };
  write: (path: string, value: unknown, label: string) => void;
  resetSection: (section: keyof ExportSettings) => void;
};

const chromeOf = (
  label: string,
  read: SectionProps["read"],
  path: string,
  extra?: Partial<FieldChrome>,
): FieldChrome => ({
  label,
  mixed: read(path).mixed,
  ...extra,
});

/* ------------------------------------------------- contract and locks --- */

const CONTRACT_ORDER: LossContract[] = [
  "original_preservation",
  "reversible_jpeg_storage",
  "decoded_sample_lossless",
  "appearance_optimization",
  "visually_similar_lossy",
];

/**
 * The loss contract as a closed selector showing the current contract; the five choices, in
 * their § 4 order, appear when it is opened. A primary control, so it sits above the codec
 * parameters rather than inside a section.
 */
export function ContractField({ settings, read, write }: SectionProps): React.ReactNode {
  return (
    <SelectField
      chrome={chromeOf("Loss contract", read, "contract", {
        // The five contract definitions are § 4 vocabulary, so they stay verbatim — they
        // move behind the ⓘ, they are not paraphrased.
        info: (
          <div className="space-y-1.5">
            <Explanation>
              The contract declares what must survive. It is validated against everything else and is never
              downgraded silently — a conflict is reported and the export is refused until you resolve it.
            </Explanation>
            {CONTRACT_ORDER.map((contract, index) => (
              <Explanation
                key={contract}
                title={`${String(index + 1)}. ${CONTRACT_INFO[contract].label}.`}
                {...(contract === settings.contract ? { tone: "info" as const } : {})}
              >
                {CONTRACT_INFO[contract].definition}
              </Explanation>
            ))}
          </div>
        ),
        explain: CONTRACT_INFO[settings.contract].definition,
      })}
      value={settings.contract}
      options={CONTRACT_ORDER.map((contract) => ({
        value: contract,
        label: CONTRACT_INFO[contract].label,
      }))}
      onChange={(value) => {
        write("contract", value, "Change loss contract");
      }}
    />
  );
}

/** Independent locks and the only-keep-smaller rule, collapsed behind a "N locked" readout. */
export function LocksSection({ settings, read, write, resetSection }: SectionProps): React.ReactNode {
  const locked = (Object.keys(LOCK_INFO) as Array<keyof Locks>).filter((lock) => settings.locks[lock]).length;
  return (
    <Section
      title="Locks"
      collapsible
      defaultOpen={false}
      summary={`${String(locked)} locked${settings.only_keep_smaller ? " · smaller only" : ""}`}
      action={
        <IconButton
          label="Reset the locks section"
          icon={<RotateCcw size={12} />}
          onClick={() => {
            resetSection("locks");
          }}
        />
      }
      info={
        <Explanation>
          Locks are validated separately from the contract, so you can pin one property without adopting a
          whole preservation mode. Conflicts are reported with the exact setting that caused them.
        </Explanation>
      }
    >
      {(Object.keys(LOCK_INFO) as Array<keyof Locks>).map((lock) => (
        <ToggleField
          key={lock}
          chrome={chromeOf(LOCK_INFO[lock].label, read, `locks.${lock}`, {
            info: <Explanation>{LOCK_INFO[lock].note}</Explanation>,
            explain: LOCK_INFO[lock].note,
          })}
          checked={settings.locks[lock]}
          onChange={(next) => {
            write(
              `locks.${lock}`,
              next,
              `${next ? "Lock" : "Unlock"} ${LOCK_INFO[lock].label.toLowerCase()}`,
            );
          }}
        />
      ))}

      <ToggleField
        chrome={chromeOf("Only keep smaller outputs", read, "only_keep_smaller", {
          explain: "Skips the item when the complete output is not smaller than the source.",
          info: (
            <Explanation>
              Compares the complete encoded output against the source and skips the item when the output is
              not smaller. The requested format conversion is respected: the original bytes are never written
              out under a new extension.
            </Explanation>
          ),
        })}
        checked={settings.only_keep_smaller}
        onChange={(next) => {
          write("only_keep_smaller", next, "Toggle only-keep-smaller");
        }}
      />
    </Section>
  );
}

/* ------------------------------------------------------------ geometry --- */

const RESIZE_MODES: Array<{ value: ResizeMode["mode"]; label: string }> = [
  { value: "none", label: "No resampling" },
  { value: "absolute", label: "Absolute dimensions" },
  { value: "percent", label: "Percentage" },
  { value: "long_edge", label: "Long edge" },
  { value: "short_edge", label: "Short edge" },
  { value: "fit_within", label: "Fit within a box" },
  { value: "fill_and_crop", label: "Fill and crop" },
  { value: "physical", label: "Physical size at a density" },
];

const DENSITY_UNITS: Array<{ value: DensityUnit; label: string }> = [
  { value: "per_inch", label: "per inch (DPI/PPI)" },
  { value: "per_cm", label: "per centimetre" },
  { value: "per_meter", label: "per metre" },
  { value: "no_unit", label: "no unit (aspect ratio only)" },
];

/** Kernels the registry says an engine in this build actually implements. */
function availableKernels(registry: CapabilityRegistry | null): ResampleKernel[] {
  const all: ResampleKernel[] = [
    "nearest",
    "box",
    "bilinear",
    "catmull_rom",
    "mitchell_netravali",
    "lanczos2",
    "lanczos3",
    "magic_kernel_sharp2013",
    "magic_kernel_sharp2021",
  ];
  const spec = registry?.parameters["ico"]?.find((s) => s.key === "kernel");
  const probed = spec?.choices;
  if (!probed || probed.length === 0) return all;
  return all.filter((k) => probed.includes(k));
}

export function GeometrySection({
  settings,
  info,
  registry,
  advanced,
  read,
  write,
  resetSection,
}: SectionProps): React.ReactNode {
  const geometry = settings.geometry;
  const kernels = useMemo(() => availableKernels(registry), [registry]);

  const outputSize = useMemo(() => {
    if (!info) return null;
    const r = geometry.resize;
    const round = (v: number): number =>
      geometry.rounding === "floor"
        ? Math.floor(v)
        : geometry.rounding === "ceil"
          ? Math.ceil(v)
          : Math.round(v);
    switch (r.mode) {
      case "none":
        return { width: info.width, height: info.height };
      case "percent":
        return {
          width: round((info.width * r.percent) / 100),
          height: round((info.height * r.percent) / 100),
        };
      case "long_edge": {
        const s = r.pixels / Math.max(info.width, info.height);
        return { width: round(info.width * s), height: round(info.height * s) };
      }
      case "short_edge": {
        const s = r.pixels / Math.min(info.width, info.height);
        return { width: round(info.width * s), height: round(info.height * s) };
      }
      case "fit_within": {
        const s = Math.min(r.width / info.width, r.height / info.height);
        return { width: round(info.width * s), height: round(info.height * s) };
      }
      case "fill_and_crop":
        return { width: r.width, height: r.height };
      case "absolute":
        return { width: r.width ?? info.width, height: r.height ?? info.height };
      case "physical": {
        const inches =
          r.unit === "inch"
            ? [r.width, r.height]
            : r.unit === "cm"
              ? [r.width / 2.54, r.height / 2.54]
              : [r.width / 25.4, r.height / 25.4];
        return { width: round((inches[0] ?? 0) * r.ppi), height: round((inches[1] ?? 0) * r.ppi) };
      }
    }
  }, [geometry, info]);

  const outputDensity =
    geometry.density.mode === "set"
      ? { x: geometry.density.x, y: geometry.density.y, unit: geometry.density.unit }
      : geometry.density.mode === "remove"
        ? null
        : (info?.density ?? null);

  const perInch =
    outputDensity === null
      ? null
      : outputDensity.unit === "per_inch"
        ? outputDensity.x
        : outputDensity.unit === "per_cm"
          ? outputDensity.x * 2.54
          : outputDensity.unit === "per_meter"
            ? outputDensity.x * 0.0254
            : null;

  const resizeLabel =
    RESIZE_MODES.find((m) => m.value === geometry.resize.mode)?.label ?? geometry.resize.mode;

  return (
    <Section
      title="Geometry"
      collapsible
      defaultOpen={false}
      summary={
        outputSize && geometry.resize.mode !== "none"
          ? `${String(outputSize.width)} × ${String(outputSize.height)}`
          : resizeLabel
      }
      action={
        <IconButton
          label="Reset the geometry section"
          icon={<RotateCcw size={12} />}
          onClick={() => {
            resetSection("geometry");
          }}
        />
      }
      info={<Explanation>{GEOMETRY_COPY.densityVsResampling}</Explanation>}
    >
      {/* --- resampling --- */}
      <div className="space-y-2">
        {/*
          § 10 rule 3: no descriptive sentence on a header. "Resampling — changes pixel
          dimensions and samples" becomes the heading plus the "discards" glyph, whose
          tooltip carries the sentence; the full distinction is on the section's own ⓘ.
        */}
        <div className="flex min-h-6 items-center gap-1.5">
          <IconKernel size={13} className="text-fg-subtle" />
          <p className="do-subtitle">Resampling</p>
          {geometry.resize.mode === "none" ? null : (
            <DiscardsMark title="Resampling changes the pixel dimensions and therefore the samples." />
          )}
        </div>
        <SelectField
          chrome={chromeOf("Resize mode", read, "geometry.resize.mode")}
          value={geometry.resize.mode}
          options={RESIZE_MODES}
          onChange={(mode) => {
            write("geometry.resize", freshResize(mode, info), "Change resize mode");
          }}
        />

        {geometry.resize.mode === "percent" ? (
          <SliderField
            chrome={chromeOf("Scale", read, "geometry.resize.percent", { units: "percent of the source" })}
            value={geometry.resize.percent}
            min={1}
            max={400}
            step={1}
            onChange={(next) => {
              write("geometry.resize.percent", next, "Change resize percentage");
            }}
          />
        ) : null}

        {geometry.resize.mode === "long_edge" || geometry.resize.mode === "short_edge" ? (
          <NumberField
            chrome={chromeOf(
              geometry.resize.mode === "long_edge" ? "Long edge" : "Short edge",
              read,
              "geometry.resize.pixels",
              {
                units: "px",
              },
            )}
            value={geometry.resize.pixels}
            min={1}
            max={65535}
            step={1}
            onChange={(next) => {
              write("geometry.resize.pixels", next, "Change target edge length");
            }}
          />
        ) : null}

        {geometry.resize.mode === "absolute" ? (
          <div className="space-y-2">
            <div className="grid grid-cols-2 gap-2">
              <NumberField
                chrome={chromeOf("Width", read, "geometry.resize.width", { units: "px" })}
                value={geometry.resize.width ?? null}
                min={1}
                max={65535}
                step={1}
                onChange={(next) => {
                  write("geometry.resize.width", next, "Change target width");
                }}
              />
              <NumberField
                chrome={chromeOf("Height", read, "geometry.resize.height", { units: "px" })}
                value={geometry.resize.height ?? null}
                min={1}
                max={65535}
                step={1}
                onChange={(next) => {
                  write("geometry.resize.height", next, "Change target height");
                }}
              />
            </div>
            <ToggleField
              chrome={chromeOf("Lock aspect ratio", read, "geometry.resize.aspect_lock")}
              checked={geometry.resize.aspect_lock}
              onChange={(next) => {
                write("geometry.resize.aspect_lock", next, "Toggle aspect lock");
              }}
            />
          </div>
        ) : null}

        {geometry.resize.mode === "fit_within" || geometry.resize.mode === "fill_and_crop" ? (
          <div className="grid grid-cols-2 gap-2">
            <NumberField
              chrome={chromeOf("Box width", read, "geometry.resize.width", { units: "px" })}
              value={geometry.resize.width}
              min={1}
              max={65535}
              step={1}
              onChange={(next) => {
                write("geometry.resize.width", next, "Change box width");
              }}
            />
            <NumberField
              chrome={chromeOf("Box height", read, "geometry.resize.height", { units: "px" })}
              value={geometry.resize.height}
              min={1}
              max={65535}
              step={1}
              onChange={(next) => {
                write("geometry.resize.height", next, "Change box height");
              }}
            />
          </div>
        ) : null}

        {geometry.resize.mode === "fill_and_crop" ? (
          <SelectField
            chrome={chromeOf("Crop anchor", read, "geometry.resize.anchor", {
              discards: true,
              explain: "Crops the overflow from this anchor after scaling to cover the box.",
              info: (
                <Explanation>
                  Fill-and-crop scales to cover the box and then crops the overflow from this anchor. Cropped
                  content is discarded.
                </Explanation>
              ),
            })}
            value={geometry.resize.anchor}
            options={(Object.keys(ANCHOR_LABELS) as Array<keyof typeof ANCHOR_LABELS>).map((a) => ({
              value: a,
              label: ANCHOR_LABELS[a],
            }))}
            onChange={(next) => {
              write("geometry.resize.anchor", next, "Change crop anchor");
            }}
          />
        ) : null}

        {geometry.resize.mode === "physical" ? (
          <div className="space-y-2">
            <div className="grid grid-cols-3 gap-2">
              <NumberField
                chrome={chromeOf("Width", read, "geometry.resize.width", { units: geometry.resize.unit })}
                value={geometry.resize.width}
                min={0.1}
                max={10000}
                step={0.1}
                onChange={(next) => {
                  write("geometry.resize.width", next, "Change physical width");
                }}
              />
              <NumberField
                chrome={chromeOf("Height", read, "geometry.resize.height", { units: geometry.resize.unit })}
                value={geometry.resize.height}
                min={0.1}
                max={10000}
                step={0.1}
                onChange={(next) => {
                  write("geometry.resize.height", next, "Change physical height");
                }}
              />
              <NumberField
                chrome={chromeOf("Density", read, "geometry.resize.ppi", { units: "pixels per inch" })}
                value={geometry.resize.ppi}
                min={1}
                max={2400}
                step={1}
                onChange={(next) => {
                  write("geometry.resize.ppi", next, "Change target density");
                }}
              />
            </div>
            <SelectField
              chrome={chromeOf("Unit", read, "geometry.resize.unit")}
              value={geometry.resize.unit}
              options={[
                { value: "inch", label: "inches" },
                { value: "mm", label: "millimetres" },
                { value: "cm", label: "centimetres" },
              ]}
              onChange={(next) => {
                write("geometry.resize.unit", next, "Change physical unit");
              }}
            />
            <div className="flex items-center gap-1.5">
              <Badge tone="warn">Resamples</Badge>
              <InfoAffordance label="Physical size at a density">
                <Explanation tone="warn">
                  This mode computes pixel dimensions from a physical size and a density, so it does resample.
                  Use the density controls below if you only want to change the declared print size.
                </Explanation>
              </InfoAffordance>
            </div>
          </div>
        ) : null}

        <SelectField
          chrome={chromeOf("Resampling kernel", read, "geometry.kernel", {
            explain: KERNEL_NOTES[geometry.kernel],
            info: (
              <>
                <Explanation>{KERNEL_NOTES[geometry.kernel]}</Explanation>
                <Explanation>{GEOMETRY_COPY.kernelNote}</Explanation>
              </>
            ),
          })}
          value={geometry.kernel}
          options={kernels.map((k) => ({ value: k, label: KERNEL_LABELS[k] }))}
          onChange={(next) => {
            write("geometry.kernel", next, "Change resampling kernel");
          }}
        />

        {advanced ? (
          <>
            <SelectField
              chrome={chromeOf("Rounding policy", read, "geometry.rounding", {
                explain: "How fractional target dimensions are resolved.",
                info: <Explanation>How fractional target dimensions are resolved.</Explanation>,
              })}
              value={geometry.rounding}
              options={(Object.keys(ROUNDING_LABELS) as RoundingPolicy[]).map((r) => ({
                value: r,
                label: ROUNDING_LABELS[r],
              }))}
              onChange={(next) => {
                write("geometry.rounding", next, "Change rounding policy");
              }}
            />
            <ToggleField
              chrome={chromeOf("Allow upscaling", read, "geometry.allow_upscale", {
                explain: GEOMETRY_COPY.upscaleNote,
                info: <Explanation tone="warn">{GEOMETRY_COPY.upscaleNote}</Explanation>,
              })}
              checked={geometry.allow_upscale}
              onChange={(next) => {
                write("geometry.allow_upscale", next, "Toggle upscaling");
              }}
            />
            <ToggleField
              chrome={chromeOf(
                "Premultiply alpha while filtering",
                read,
                "geometry.premultiply_for_filtering",
                {
                  explain: GEOMETRY_COPY.premultiplyNote,
                  info: <Explanation>{GEOMETRY_COPY.premultiplyNote}</Explanation>,
                },
              )}
              checked={geometry.premultiply_for_filtering}
              onChange={(next) => {
                write("geometry.premultiply_for_filtering", next, "Toggle premultiplied filtering");
              }}
            />
            <ToggleField
              chrome={chromeOf("Resample in linear light", read, "color.linear_light_resampling", {
                explain: GEOMETRY_COPY.linearLightNote,
                info: <Explanation>{GEOMETRY_COPY.linearLightNote}</Explanation>,
              })}
              checked={settings.color.linear_light_resampling}
              onChange={(next) => {
                write("color.linear_light_resampling", next, "Toggle linear-light resampling");
              }}
            />
          </>
        ) : null}
      </div>

      {/* --- density --- */}
      <div className="space-y-2 border-t border-border pt-2.5">
        <div className="flex min-h-6 items-center gap-1.5">
          <IconDensity size={13} className="text-fg-subtle" />
          <p className="do-subtitle">Density</p>
          <Badge tone="neutral" title="Density is metadata; changing it never changes the pixels.">
            Metadata only
          </Badge>
        </div>
        <SelectField
          chrome={chromeOf("Density change", read, "geometry.density.mode")}
          value={geometry.density.mode}
          options={[
            { value: "preserve", label: "Preserve the source density" },
            { value: "set", label: "Set an explicit density" },
            { value: "remove", label: "Remove the density metadata" },
          ]}
          onChange={(mode) => {
            write(
              "geometry.density",
              mode === "set"
                ? {
                    mode: "set",
                    x: info?.density?.x ?? 300,
                    y: info?.density?.y ?? 300,
                    unit: info?.density?.unit ?? "per_inch",
                  }
                : { mode },
              "Change density policy",
            );
          }}
        />
        {geometry.density.mode === "set" ? (
          <div className="grid grid-cols-3 gap-2">
            <NumberField
              chrome={chromeOf("Horizontal", read, "geometry.density.x", { units: "per unit" })}
              value={geometry.density.x}
              min={1}
              max={20000}
              step={1}
              onChange={(next) => {
                write("geometry.density.x", next, "Change horizontal density");
              }}
            />
            <NumberField
              chrome={chromeOf("Vertical", read, "geometry.density.y", { units: "per unit" })}
              value={geometry.density.y}
              min={1}
              max={20000}
              step={1}
              onChange={(next) => {
                write("geometry.density.y", next, "Change vertical density");
              }}
            />
            <SelectField
              chrome={chromeOf("Unit", read, "geometry.density.unit")}
              value={geometry.density.unit}
              options={DENSITY_UNITS}
              onChange={(next) => {
                write("geometry.density.unit", next, "Change density unit");
              }}
            />
          </div>
        ) : null}

        <div className="rounded bg-elev px-2 py-1.5">
          <div className="flex min-h-6 items-center gap-1.5">
            <IconPrintSize size={13} className="text-fg-subtle" />
            <p className="do-subtitle">Print size</p>
            <InfoAffordance label="Print size">
              <Explanation>{GEOMETRY_COPY.printSizeNote}</Explanation>
            </InfoAffordance>
          </div>
          <dl className="mt-1">
            <DataRow label="Source pixels" mono>
              {info ? `${String(info.width)} × ${String(info.height)}` : UNKNOWN}
            </DataRow>
            <DataRow label="Output pixels" mono>
              {outputSize ? `${String(outputSize.width)} × ${String(outputSize.height)}` : UNKNOWN}
            </DataRow>
            <DataRow label="Output density" mono>
              {outputDensity === null
                ? geometry.density.mode === "remove"
                  ? "removed"
                  : UNKNOWN
                : `${String(outputDensity.x)} × ${String(outputDensity.y)} ${outputDensity.unit.replace("per_", "per ")}`}
            </DataRow>
            <DataRow label="Print size" mono>
              {outputSize && perInch
                ? `${printSize(outputSize.width, perInch, "mm").label} × ${printSize(outputSize.height, perInch, "mm").label}  (${printSize(outputSize.width, perInch, "inch").label} × ${printSize(outputSize.height, perInch, "inch").label})`
                : UNKNOWN}
            </DataRow>
          </dl>
        </div>
      </div>

      <SelectField
        chrome={chromeOf("EXIF orientation", read, "geometry.orientation", {
          explain: "Applying rewrites the pixels and resets the tag; preserving leaves both as stored.",
          info: (
            <Explanation>
              Applying the orientation rewrites the pixels and resets the tag to 1. Preserving the tag keeps
              the stored pixels and leaves interpretation to the consumer.
            </Explanation>
          ),
        })}
        value={geometry.orientation}
        options={[
          { value: "apply", label: "Apply to the pixels and reset the tag" },
          { value: "preserve_tag", label: "Preserve the tag, leave pixels as stored" },
        ]}
        onChange={(next) => {
          write("geometry.orientation", next, "Change orientation handling");
        }}
      />
    </Section>
  );
}

function freshResize(mode: ResizeMode["mode"], info: ImageInfo | null): ResizeMode {
  const w = info?.width ?? 1920;
  const h = info?.height ?? 1080;
  switch (mode) {
    case "none":
      return { mode: "none" };
    case "absolute":
      return { mode: "absolute", width: w, height: h, aspect_lock: true };
    case "percent":
      return { mode: "percent", percent: 100 };
    case "long_edge":
      return { mode: "long_edge", pixels: Math.max(w, h) };
    case "short_edge":
      return { mode: "short_edge", pixels: Math.min(w, h) };
    case "fit_within":
      return { mode: "fit_within", width: w, height: h };
    case "fill_and_crop":
      return { mode: "fill_and_crop", width: w, height: h, anchor: "center" };
    case "physical":
      return { mode: "physical", width: 8, height: 6, unit: "inch", ppi: 300 };
  }
}

/* --------------------------------------------------------------- colour --- */

export function ColorSection({
  settings,
  info,
  advanced,
  read,
  write,
  resetSection,
}: SectionProps): React.ReactNode {
  const ipc = useIpc();
  const color = settings.color;
  const softProof = useViewerStore((s) => s.softProofEnabled);
  const setSoftProof = useViewerStore((s) => s.setSoftProofEnabled);

  return (
    <Section
      title="Colour"
      collapsible
      defaultOpen={false}
      summary={ICC_ACTION_INFO[color.icc.action].label}
      action={
        <IconButton
          label="Reset the colour section"
          icon={<RotateCcw size={12} />}
          onClick={() => {
            resetSection("color");
          }}
        />
      }
      info={
        <>
          <Explanation>{COLOR_COPY.assignVsConvert}</Explanation>
          <Explanation title="Display path.">{COLOR_COPY.displayPathNote}</Explanation>
        </>
      }
    >
      <SelectField
        chrome={chromeOf("ICC action", read, "color.icc.action", {
          explain: ICC_ACTION_INFO[color.icc.action].note,
          info: (
            <>
              <Explanation>{ICC_ACTION_INFO[color.icc.action].note}</Explanation>
              <Explanation>{COLOR_COPY.assignVsConvert}</Explanation>
            </>
          ),
        })}
        value={color.icc.action}
        options={(Object.keys(ICC_ACTION_INFO) as Array<IccAction["action"]>).map((action) => ({
          value: action,
          label: ICC_ACTION_INFO[action].label,
        }))}
        onChange={(action) => {
          write("color.icc", freshIccAction(action), "Change ICC action");
        }}
      />

      {color.icc.action === "convert" || color.icc.action === "assign" || color.icc.action === "embed" ? (
        <div className="space-y-2">
          <SelectField
            chrome={chromeOf("Profile", read, "color.icc.profile", {
              info: (
                <Explanation>
                  Only profiles with verified redistribution rights are bundled. Supply your own for anything
                  else — Adobe profiles in particular are not redistributable and are not shipped.
                </Explanation>
              ),
            })}
            value={profileKey(
              color.icc.action === "convert" || color.icc.action === "assign" || color.icc.action === "embed"
                ? color.icc.profile
                : null,
            )}
            options={[
              { value: "builtin:srgb", label: "sRGB (built-in)" },
              { value: "builtin:srgb_linear", label: "sRGB with a linear transfer (built-in)" },
              { value: "builtin:display_p3", label: "Display P3 (built-in)" },
              { value: "builtin:clay_rgb1998", label: "ClayRGB1998 (built-in, CC0 — not Adobe's profile)" },
              { value: "builtin:large_rgb", label: "LargeRGB (built-in, CC0)" },
              { value: "builtin:rec2020", label: "Rec. 2020 (built-in)" },
              { value: "builtin:gray22", label: "Gray γ 2.2 (built-in)" },
              { value: "builtin:gray_srgb", label: "Gray with the sRGB transfer (built-in)" },
              { value: "builtin:lab_d50", label: "Lab D50 (built-in)" },
              { value: "embedded", label: "The embedded profile" },
            ]}
            onChange={(value) => {
              write("color.icc.profile", parseProfileKey(value), "Change ICC profile");
            }}
          />
          <Button
            icon={<Plus size={12} />}
            onClick={() => {
              void ipc.registerIccProfile().then((registered) => {
                if (registered) {
                  write(
                    "color.icc.profile",
                    {
                      kind: "user_file",
                      handle: registered.handle,
                      description: registered.description,
                    } satisfies ProfileRef,
                    "Use a supplied ICC profile",
                  );
                }
              });
            }}
          >
            Use a profile from disk…
          </Button>
        </div>
      ) : null}

      {color.icc.action === "convert" ? (
        <>
          <SelectField
            chrome={chromeOf("Rendering intent", read, "color.icc.intent", {
              explain: INTENT_INFO[color.icc.intent].note,
              info: (
                <div className="space-y-1.5">
                  {(Object.keys(INTENT_INFO) as RenderingIntent[]).map((intent) => (
                    <Explanation key={intent} title={`${INTENT_INFO[intent].label}.`}>
                      {INTENT_INFO[intent].note}
                    </Explanation>
                  ))}
                </div>
              ),
            })}
            value={color.icc.intent}
            options={(Object.keys(INTENT_INFO) as RenderingIntent[]).map((intent) => ({
              value: intent,
              label: INTENT_INFO[intent].label,
            }))}
            onChange={(next) => {
              write("color.icc.intent", next, "Change rendering intent");
            }}
          />
          <ToggleField
            chrome={chromeOf("Black point compensation", read, "color.icc.black_point_compensation", {
              explain: BPC_NOTE,
              info: <Explanation>{BPC_NOTE}</Explanation>,
            })}
            checked={color.icc.black_point_compensation}
            onChange={(next) => {
              write("color.icc.black_point_compensation", next, "Toggle black point compensation");
            }}
          />
          <ToggleField
            chrome={chromeOf("Embed the destination profile", read, "color.icc.embed")}
            checked={color.icc.embed}
            onChange={(next) => {
              write("color.icc.embed", next, "Toggle profile embedding");
            }}
          />
        </>
      ) : null}

      <SelectField
        chrome={chromeOf("Untagged RGB policy", read, "color.untagged_rgb", {
          explain: UNTAGGED_RGB_INFO[color.untagged_rgb],
          info: (
            <div className="space-y-1.5">
              {(Object.keys(UNTAGGED_RGB_INFO) as UntaggedRgbPolicy[]).map((policy) => (
                <Explanation key={policy}>{UNTAGGED_RGB_INFO[policy]}</Explanation>
              ))}
            </div>
          ),
        })}
        value={color.untagged_rgb}
        options={(Object.keys(UNTAGGED_RGB_INFO) as UntaggedRgbPolicy[]).map((p) => ({
          value: p,
          label:
            p === "assume_srgb"
              ? "Assume sRGB"
              : p === "assume_selected"
                ? "Assume the selected profile"
                : "Refuse to convert",
        }))}
        onChange={(next) => {
          write("color.untagged_rgb", next, "Change untagged RGB policy");
        }}
      />

      {advanced ? (
        <>
          <SelectField
            chrome={chromeOf("Untagged CMYK policy", read, "color.untagged_cmyk", {
              explain: COLOR_COPY.cmykNote,
              info: <Explanation>{COLOR_COPY.cmykNote}</Explanation>,
            })}
            value={color.untagged_cmyk}
            options={[
              { value: "require_user_profile", label: "Require a supplied CMYK profile" },
              { value: "use_selected", label: "Use the selected CMYK profile" },
            ]}
            onChange={(next) => {
              write("color.untagged_cmyk", next, "Change untagged CMYK policy");
            }}
          />
          <SelectField
            chrome={chromeOf("When ICC and CICP disagree", read, "color.signaling_conflict", {
              explain: "Decides which signalling is believed when the two contradict each other.",
              info: (
                <Explanation>
                  A file can carry an ICC profile and non-ICC signalling that contradict each other. This
                  decides which one is believed, or whether the file is refused instead of guessed at.
                </Explanation>
              ),
            })}
            value={color.signaling_conflict}
            options={[
              { value: "prefer_icc", label: "Prefer the ICC profile" },
              { value: "prefer_cicp", label: "Prefer the CICP signalling" },
              { value: "fail", label: "Refuse the file and report the conflict" },
            ]}
            onChange={(next) => {
              write("color.signaling_conflict", next, "Change signalling conflict policy");
            }}
          />
          <SelectField
            chrome={chromeOf("Malformed profile policy", read, "color.malformed_profile")}
            value={color.malformed_profile}
            options={[
              { value: "treat_as_untagged", label: "Treat the data as untagged" },
              { value: "fail", label: "Refuse the file" },
            ]}
            onChange={(next) => {
              write("color.malformed_profile", next, "Change malformed profile policy");
            }}
          />
          <SelectField
            chrome={chromeOf("HDR policy", read, "color.hdr.mode", {
              explain: COLOR_COPY.hdrNote,
              info: <Explanation>{COLOR_COPY.hdrNote}</Explanation>,
            })}
            value={color.hdr.mode}
            options={[
              { value: "preserve_or_fail", label: "Preserve HDR signalling, or fail" },
              { value: "tone_map", label: "Tone map to SDR (explicit)" },
            ]}
            onChange={(mode) => {
              write(
                "color.hdr",
                mode === "tone_map"
                  ? { mode: "tone_map", operator: "reinhard_luminance", target_nits: 100 }
                  : { mode: "preserve_or_fail" },
                "Change HDR policy",
              );
            }}
          />
          {color.hdr.mode === "tone_map" ? (
            <div className="grid grid-cols-2 gap-2">
              <SelectField
                chrome={chromeOf("Operator", read, "color.hdr.operator")}
                value={color.hdr.operator}
                options={[
                  { value: "reinhard_luminance", label: "Reinhard (luminance)" },
                  { value: "clip", label: "Clip" },
                ]}
                onChange={(next) => {
                  write("color.hdr.operator", next, "Change tone-map operator");
                }}
              />
              <NumberField
                chrome={chromeOf("Target peak", read, "color.hdr.target_nits", { units: "nits" })}
                value={color.hdr.target_nits}
                min={48}
                max={10000}
                step={1}
                onChange={(next) => {
                  write("color.hdr.target_nits", next, "Change tone-map target");
                }}
              />
            </div>
          ) : null}
        </>
      ) : null}

      <div className="space-y-1.5 border-t border-border pt-2.5">
        <div className="flex min-h-6 items-center gap-1.5">
          <IconSoftProof size={13} className="text-fg-subtle" />
          <p className="do-subtitle">Soft proofing</p>
          <Badge tone="neutral" title={COLOR_COPY.softProofPreviewOnly}>
            Preview only
          </Badge>
        </div>
        <ToggleField
          chrome={{
            label: "Simulate an output profile on screen",
            explain: COLOR_COPY.softProofPreviewOnly,
            info: (
              <>
                <Explanation tone="warn">{COLOR_COPY.softProofPreviewOnly}</Explanation>
                <Explanation>
                  Choose the proof profile, intent, paper-white and black-ink simulation, and the
                  gamut-warning overlay in the viewer&rsquo;s colour popover. None of it is written to the
                  exported file.
                </Explanation>
              </>
            ),
          }}
          checked={softProof}
          onChange={setSoftProof}
        />
      </div>

      {/*
        The display-path caveat is a standing fact about every preview, not about one
        control, so it lives on the section's ⓘ. The source's own profile state is a fact
        about this item and stays on screen as a chip.
      */}
      {info && !info.icc ? (
        <div className="flex flex-wrap items-center gap-1.5">
          <Badge tone="warn">No ICC profile</Badge>
          <InfoAffordance label="No ICC profile">
            <Explanation tone="warn">
              This source carries no ICC profile. Its colour interpretation is unknown, not sRGB by
              assumption.
            </Explanation>
          </InfoAffordance>
        </div>
      ) : null}
      {info?.icc ? (
        <dl className="rounded bg-elev px-2 py-1.5">
          <DataRow label="Embedded profile">{info.icc.description ?? "no description tag"}</DataRow>
          <DataRow label="Colour space" mono>
            {info.icc.color_space ?? UNKNOWN}
          </DataRow>
          <DataRow label="Class / version" mono>
            {[info.icc.class, info.icc.version].filter(Boolean).join(" / ") || UNKNOWN}
          </DataRow>
          <DataRow label="Parseable">
            {info.icc.parseable ? "yes" : "no — LittleCMS could not open it"}
          </DataRow>
          <DataRow label="Digest" mono>
            {info.icc.digest.slice(0, 16)}…
          </DataRow>
        </dl>
      ) : null}
    </Section>
  );
}

function freshIccAction(action: IccAction["action"]): IccAction {
  switch (action) {
    case "preserve":
      return { action: "preserve" };
    case "strip":
      return { action: "strip" };
    case "assign":
      return { action: "assign", profile: { kind: "builtin", profile: "srgb" } };
    case "embed":
      return { action: "embed", profile: { kind: "builtin", profile: "srgb" } };
    case "convert":
      return {
        action: "convert",
        profile: { kind: "builtin", profile: "srgb" },
        intent: "relative_colorimetric",
        black_point_compensation: true,
        embed: true,
      };
  }
}

function profileKey(profile: ProfileRef | null): string {
  if (!profile) return "builtin:srgb";
  if (profile.kind === "builtin") return `builtin:${profile.profile}`;
  if (profile.kind === "embedded") return "embedded";
  return `user:${profile.handle}`;
}

function parseProfileKey(key: string): ProfileRef {
  if (key === "embedded") return { kind: "embedded" };
  if (key.startsWith("builtin:")) {
    return {
      kind: "builtin",
      profile: key.slice("builtin:".length) as ProfileRef & { profile: never } extends never ? never : "srgb",
    };
  }
  return { kind: "user_file", handle: key.slice("user:".length), description: "Supplied profile" };
}

/* ------------------------------------------------------------- metadata --- */

export function MetadataSection({
  settings,
  info,
  read,
  write,
  resetSection,
}: SectionProps): React.ReactNode {
  const policy = settings.metadata.policy;
  const detail = METADATA_POLICY_INFO[policy.policy];

  return (
    <Section
      title="Metadata"
      collapsible
      defaultOpen={false}
      summary={detail.label}
      action={
        <IconButton
          label="Reset the metadata section"
          icon={<RotateCcw size={12} />}
          onClick={() => {
            resetSection("metadata");
          }}
        />
      }
      info={
        <>
          <Explanation>
            ICC profiles and required colour interpretation are governed by the colour section, never by these
            policies.
          </Explanation>
          <Explanation title="Stale fields.">{METADATA_COPY.staleFieldsNote}</Explanation>
          <Explanation>{METADATA_COPY.droppedReportNote}</Explanation>
        </>
      }
    >
      <SelectField
        chrome={chromeOf("Policy", read, "metadata.policy.policy", {
          explain: detail.note,
          info: <Explanation>{detail.note}</Explanation>,
        })}
        value={policy.policy}
        options={(Object.keys(METADATA_POLICY_INFO) as Array<MetadataPolicy["policy"]>).map((p) => ({
          value: p,
          label: METADATA_POLICY_INFO[p].label,
        }))}
        onChange={(next) => {
          write("metadata.policy", freshPolicy(next), "Change metadata policy");
        }}
      />

      {/*
        The exact field lists are the whole point of a metadata policy, so they are not
        dropped — they become a counted disclosure (§ 10) instead of two bullet lists that
        were between eight and eleven items long at rest.
      */}
      <Disclosure summary={`Keeps ${String(detail.keeps.length)} · drops ${String(detail.drops.length)}`}>
        <div className="grid gap-2 sm:grid-cols-2">
          <div>
            <p className="do-label text-ok">Kept</p>
            <NoteList notes={detail.keeps} />
          </div>
          <div>
            <p className="do-label text-warn">Dropped or rewritten</p>
            <NoteList notes={detail.drops} />
          </div>
        </div>
      </Disclosure>

      {policy.policy === "privacy_safe" ? (
        <ToggleField
          chrome={chromeOf("Also drop capture timestamps", read, "metadata.policy.drop_timestamps", {
            discards: policy.drop_timestamps,
            explain: "DateTimeOriginal, CreateDate and their sub-second variants are removed as well.",
            info: (
              <Explanation>
                DateTimeOriginal, CreateDate and their sub-second variants are removed as well.
              </Explanation>
            ),
          })}
          checked={policy.drop_timestamps}
          onChange={(next) => {
            write("metadata.policy.drop_timestamps", next, "Toggle timestamp removal");
          }}
        />
      ) : null}

      {policy.policy === "custom" ? (
        <div className="space-y-1">
          <div className="flex items-center gap-1">
            <p className="do-label">Field groups to keep</p>
            <InfoAffordance label="Field groups to keep">
              <NoteList
                notes={(Object.keys(METADATA_GROUP_INFO) as MetadataGroup[]).map(
                  (g) => `${METADATA_GROUP_INFO[g].label}: ${METADATA_GROUP_INFO[g].note}`,
                )}
              />
            </InfoAffordance>
          </div>
          <MultiToggle
            label="Metadata field groups to keep"
            values={policy.keep}
            options={(Object.keys(METADATA_GROUP_INFO) as MetadataGroup[]).map((g) => ({
              value: g,
              label: METADATA_GROUP_INFO[g].label,
              title: METADATA_GROUP_INFO[g].note,
            }))}
            onChange={(keep) => {
              write("metadata.policy.keep", keep, "Change kept metadata groups");
            }}
          />
        </div>
      ) : null}

      <ToggleField
        chrome={chromeOf("Write a metadata sidecar", read, "metadata.write_sidecar", {
          explain: "A JSON record of every metadata block found in the source, written beside the output.",
          info: <Explanation>{METADATA_COPY.sidecarNote}</Explanation>,
        })}
        checked={settings.metadata.write_sidecar}
        onChange={(next) => {
          write("metadata.write_sidecar", next, "Toggle metadata sidecar");
        }}
      />
      <ToggleField
        chrome={chromeOf("Preserve the modification time", read, "metadata.preserve_mtime", {
          explain: "Set from the source where the platform allows; creation time cannot be.",
          info: (
            <Explanation>
              The output&rsquo;s modification time is set from the source where the platform allows. Creation
              and access times cannot be preserved reliably on Windows and are not claimed.
            </Explanation>
          ),
        })}
        checked={settings.metadata.preserve_mtime}
        onChange={(next) => {
          write("metadata.preserve_mtime", next, "Toggle mtime preservation");
        }}
      />

      {info && info.metadata.length > 0 ? (
        <div className="rounded bg-elev px-2 py-1.5">
          <p className="do-subtitle">Blocks in this source</p>
          <dl className="mt-1">
            {info.metadata.map((block) => (
              <DataRow key={block.kind} label={block.kind.toUpperCase()} mono>
                {block.bytes} bytes
                {block.preview && block.preview.length > 0
                  ? ` · ${String(block.preview.length)} fields previewed`
                  : ""}
              </DataRow>
            ))}
          </dl>
        </div>
      ) : null}
    </Section>
  );
}

function freshPolicy(policy: MetadataPolicy["policy"]): MetadataPolicy {
  switch (policy) {
    case "preserve_compatible":
      return { policy: "preserve_compatible" };
    case "privacy_safe":
      return { policy: "privacy_safe", drop_timestamps: false };
    case "attribution_only":
      return { policy: "attribution_only" };
    case "custom":
      return { policy: "custom", keep: ["attribution", "descriptive"] };
    case "strip_optional":
      return { policy: "strip_optional" };
  }
}

/* -------------------------------------------------------- preprocessing --- */

export function PreprocessSection({ settings, read, write, resetSection }: SectionProps): React.ReactNode {
  const pre = settings.preprocess;
  const denoise = pre.denoise;

  const active = [denoise.method !== "off" ? "Denoise" : null, pre.sharpen ? "Sharpen" : null].filter(
    (s): s is string => s !== null,
  );

  return (
    <Section
      title="Preprocessing"
      collapsible
      defaultOpen={false}
      summary={active.length === 0 ? "Off" : active.join(" · ")}
      action={
        <IconButton
          label="Reset the preprocessing section"
          icon={<RotateCcw size={12} />}
          onClick={() => {
            resetSection("preprocess");
          }}
        />
      }
      info={
        <>
          <Explanation>{PREPROCESS_COPY.defaultOff}</Explanation>
          <Explanation title="Order.">
            <span className="font-mono">{PREPROCESS_ORDER.join(" → ")}</span>. {PREPROCESS_COPY.orderNote}
          </Explanation>
        </>
      }
    >
      <SelectField
        chrome={chromeOf("Denoise", read, "preprocess.denoise.method", {
          discards: denoise.method !== "off",
          explain: "Denoising changes samples before the encoder sees them.",
        })}
        value={denoise.method}
        options={[
          { value: "off", label: "Off" },
          { value: "bilateral", label: "Bilateral" },
          { value: "nl_means", label: "Non-local means" },
        ]}
        onChange={(method) => {
          write("preprocess.denoise", freshDenoise(method), "Change denoise method");
        }}
      />

      {denoise.method === "bilateral" ? (
        <>
          <SliderField
            chrome={chromeOf("Spatial sigma", read, "preprocess.denoise.sigma_spatial", {
              units: "px",
              explain: "How far the filter reaches. Larger values smooth more area and cost more time.",
              info: (
                <Explanation>
                  How far the filter reaches. Larger values smooth more area and cost more time.
                </Explanation>
              ),
            })}
            value={denoise.sigma_spatial}
            min={0.5}
            max={10}
            step={0.1}
            onChange={(next) => {
              write("preprocess.denoise.sigma_spatial", next, "Change spatial sigma");
            }}
          />
          <SliderField
            chrome={chromeOf("Range sigma", read, "preprocess.denoise.sigma_range", {
              units: "normalised sample units 0–1",
              explain: "How different two samples may be and still be averaged. Larger values blur edges.",
              info: (
                <Explanation>
                  How different two samples may be and still be averaged. Larger values blur edges.
                </Explanation>
              ),
            })}
            value={denoise.sigma_range}
            min={0.01}
            max={0.5}
            step={0.01}
            onChange={(next) => {
              write("preprocess.denoise.sigma_range", next, "Change range sigma");
            }}
          />
          <div className="grid grid-cols-2 gap-2">
            <ToggleField
              chrome={chromeOf("Apply to luma", read, "preprocess.denoise.luma")}
              checked={denoise.luma}
              onChange={(next) => {
                write("preprocess.denoise.luma", next, "Toggle luma denoise");
              }}
            />
            <ToggleField
              chrome={chromeOf("Apply to chroma", read, "preprocess.denoise.chroma")}
              checked={denoise.chroma}
              onChange={(next) => {
                write("preprocess.denoise.chroma", next, "Toggle chroma denoise");
              }}
            />
          </div>
        </>
      ) : null}

      {denoise.method === "nl_means" ? (
        <>
          <SliderField
            chrome={chromeOf("Filter strength h", read, "preprocess.denoise.strength", {
              units: "normalised 0.01–0.5",
            })}
            value={denoise.strength}
            min={0.01}
            max={0.5}
            step={0.01}
            onChange={(next) => {
              write("preprocess.denoise.strength", next, "Change NL-means strength");
            }}
          />
          <div className="grid grid-cols-2 gap-2">
            <NumberField
              chrome={chromeOf("Patch size", read, "preprocess.denoise.patch_size", {
                units: "px (odd, 3–9)",
              })}
              value={denoise.patch_size}
              min={3}
              max={9}
              step={2}
              onChange={(next) => {
                write("preprocess.denoise.patch_size", next, "Change NL-means patch size");
              }}
            />
            <NumberField
              chrome={chromeOf("Search window", read, "preprocess.denoise.search_window", {
                units: "px (odd, 7–35)",
              })}
              value={denoise.search_window}
              min={7}
              max={35}
              step={2}
              onChange={(next) => {
                write("preprocess.denoise.search_window", next, "Change NL-means search window");
              }}
            />
          </div>
          <div className="flex items-center gap-1.5">
            <Badge tone="warn" title={PREPROCESS_COPY.costNote}>
              Expensive
            </Badge>
            <InfoAffordance label="Non-local means cost">
              <Explanation tone="warn">{PREPROCESS_COPY.costNote}</Explanation>
            </InfoAffordance>
          </div>
        </>
      ) : null}

      <ToggleField
        chrome={chromeOf("Unsharp mask", read, "preprocess.sharpen", {
          discards: pre.sharpen !== null,
          explain: "Sharpening changes samples before the encoder sees them.",
        })}
        checked={pre.sharpen !== null}
        onChange={(next) => {
          write(
            "preprocess.sharpen",
            next ? { amount: 0.6, radius: 1, threshold: 0.02, luma_only: true } : null,
            "Toggle unsharp mask",
          );
        }}
      />
      {pre.sharpen ? (
        <>
          <SliderField
            chrome={chromeOf("Amount", read, "preprocess.sharpen.amount", { units: "0–5 (1.0 = 100%)" })}
            value={pre.sharpen.amount}
            min={0}
            max={5}
            step={0.05}
            onChange={(next) => {
              write("preprocess.sharpen.amount", next, "Change sharpen amount");
            }}
          />
          <SliderField
            chrome={chromeOf("Radius", read, "preprocess.sharpen.radius", { units: "px (Gaussian sigma)" })}
            value={pre.sharpen.radius}
            min={0.1}
            max={50}
            step={0.1}
            onChange={(next) => {
              write("preprocess.sharpen.radius", next, "Change sharpen radius");
            }}
          />
          <SliderField
            chrome={chromeOf("Threshold", read, "preprocess.sharpen.threshold", {
              units: "normalised 0–1",
              explain: "The minimum local difference before sharpening applies.",
              info: (
                <Explanation>
                  The minimum local difference before sharpening applies, so flat areas keep their noise
                  unamplified.
                </Explanation>
              ),
            })}
            value={pre.sharpen.threshold}
            min={0}
            max={1}
            step={0.005}
            onChange={(next) => {
              write("preprocess.sharpen.threshold", next, "Change sharpen threshold");
            }}
          />
          <ToggleField
            chrome={chromeOf("Luma only", read, "preprocess.sharpen.luma_only")}
            checked={pre.sharpen.luma_only}
            onChange={(next) => {
              write("preprocess.sharpen.luma_only", next, "Toggle luma-only sharpening");
            }}
          />
        </>
      ) : null}
    </Section>
  );
}

function freshDenoise(method: string): ExportSettings["preprocess"]["denoise"] {
  if (method === "bilateral")
    return { method: "bilateral", sigma_spatial: 2, sigma_range: 0.08, luma: true, chroma: true };
  if (method === "nl_means")
    return {
      method: "nl_means",
      strength: 0.08,
      patch_size: 5,
      search_window: 15,
      luma: true,
      chroma: false,
    };
  return { method: "off" };
}

/* ---------------------------------------------------------------- masks --- */

const MASK_TOOLS: Array<{ value: MaskTool; label: string; icon: React.ReactNode }> = [
  { value: "none", label: "Off", icon: null },
  { value: "rectangle", label: "Rectangle", icon: <IconMaskRectangle size={13} /> },
  { value: "polygon", label: "Polygon", icon: <IconMaskPolygon size={13} /> },
];

export function MasksSection({
  itemId,
  masks,
  onChange,
  onRemove,
}: {
  itemId: string | null;
  masks: ProtectionMasks;
  onChange: (masks: ProtectionMasks) => void;
  onRemove: (regionId: string) => void;
}): React.ReactNode {
  const tool = useViewerStore((s) => s.maskTool);
  const setTool = useViewerStore((s) => s.setMaskTool);
  const draft = useViewerStore((s) => s.maskDraft);
  const clearDraft = useViewerStore((s) => s.clearMaskDraft);

  if (itemId === null) {
    return (
      <Section
        title="Protection masks"
        collapsible
        defaultOpen={false}
        summary="No item"
        info={
          <Explanation>
            Masks are stored per item and saved in projects. {PREPROCESS_COPY.maskNote}
          </Explanation>
        }
        note="Select a queued item to draw masks on it."
      />
    );
  }

  return (
    <Section
      title="Protection masks"
      collapsible
      defaultOpen={false}
      summary={`${String(masks.regions.length)} region${masks.regions.length === 1 ? "" : "s"}`}
      info={<Explanation>{PREPROCESS_COPY.maskNote}</Explanation>}
    >
      <div className="flex items-center gap-1.5">
        {MASK_TOOLS.map((option) => (
          <Button
            key={option.value}
            pressed={tool === option.value}
            icon={option.icon}
            onClick={() => {
              setTool(option.value);
            }}
          >
            {option.label}
          </Button>
        ))}
      </div>
      {/*
        A tool that has just been armed needs one line of instruction, which is the "one
        short line" § 10 allows for a transient state — not the two-sentence paragraph that
        was here. Escape-to-discard is on the ⓘ with the rest of the mask notes.
      */}
      {tool === "rectangle" ? (
        <p className="do-hint">Click two opposite corners.</p>
      ) : tool === "polygon" ? (
        <div className="space-y-1">
          <p className="do-hint">Click to add vertices ({draft.length} placed).</p>
          <div className="flex gap-1.5">
            <Button
              disabled={draft.length < 3}
              onClick={() => {
                onChange({
                  ...masks,
                  regions: [
                    ...masks.regions,
                    {
                      id: `mask-${String(Date.now())}`,
                      name: `Polygon ${String(masks.regions.length + 1)}`,
                      points: draft,
                      feather_px: 8,
                      strength: 1,
                      enabled: true,
                    },
                  ],
                });
                clearDraft();
              }}
            >
              Finish polygon
            </Button>
            <Button onClick={clearDraft} disabled={draft.length === 0}>
              Discard
            </Button>
          </div>
        </div>
      ) : null}

      <ToggleField
        chrome={{
          label: "Invert: protect everything except these regions",
          explain: "With invert on, preprocessing applies only inside the regions.",
          info: <Explanation>With invert on, preprocessing applies only inside the regions.</Explanation>,
        }}
        checked={masks.invert}
        onChange={(next) => {
          onChange({ ...masks, invert: next });
        }}
      />

      {masks.regions.length === 0 ? (
        <p className="do-hint">No regions — preprocessing is uniform.</p>
      ) : (
        <ul className="space-y-2">
          {masks.regions.map((region) => (
            <li key={region.id} className="space-y-1.5 border-t border-border pt-2">
              <div className="flex items-center gap-2">
                <TextField
                  chrome={{ label: "Name" }}
                  value={region.name}
                  onChange={(name) => {
                    onChange({ ...masks, regions: replaceRegion(masks.regions, { ...region, name }) });
                  }}
                />
                <IconButton
                  label={`Remove ${region.name}`}
                  icon={<Trash2 size={12} />}
                  onClick={() => {
                    onRemove(region.id);
                  }}
                />
              </div>
              <div className="flex items-center gap-2">
                <Badge tone="neutral">{region.points.length} vertices</Badge>
                <CheckboxField
                  label="Enabled"
                  checked={region.enabled}
                  onChange={(enabled) => {
                    onChange({ ...masks, regions: replaceRegion(masks.regions, { ...region, enabled }) });
                  }}
                />
              </div>
              <SliderField
                chrome={{ label: "Feather", units: "px" }}
                value={region.feather_px}
                min={0}
                max={200}
                step={1}
                onChange={(feather_px) => {
                  onChange({ ...masks, regions: replaceRegion(masks.regions, { ...region, feather_px }) });
                }}
              />
              <SliderField
                chrome={{
                  label: "Strength",
                  units: "0–1 (1 = fully excluded from preprocessing)",
                }}
                value={region.strength}
                min={0}
                max={1}
                step={0.05}
                onChange={(strength) => {
                  onChange({ ...masks, regions: replaceRegion(masks.regions, { ...region, strength }) });
                }}
              />
            </li>
          ))}
        </ul>
      )}
    </Section>
  );
}

function replaceRegion(regions: MaskRegion[], region: MaskRegion): MaskRegion[] {
  return regions.map((r) => (r.id === region.id ? region : r));
}

/** Soft-proof configuration used by the viewer popover; exported for reuse. */
export const DEFAULT_SOFT_PROOF: SoftProof = {
  proof_profile: { kind: "builtin", profile: "srgb" },
  intent: "relative_colorimetric",
  simulate_paper: false,
  simulate_ink: false,
  gamut_warning: true,
  gamut_warning_rgb: [255, 0, 255],
};
