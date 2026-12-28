/**
 * Coordinate-aware pixel inspector.
 *
 * Brief §9: "Source/output sample readings and display RGB must be separately labeled."
 * The three readings mean different things and are never merged:
 *
 *  1. **Source sample** — the decoded source, in the source's own precision and
 *     interpretation. Only shown when the backend delivered a source-referred buffer for
 *     the reference; otherwise it says so instead of substituting a display value.
 *  2. **Output sample** — decoded back out of the encoded artifact, in the output's own
 *     precision and interpretation.
 *  3. **Display RGB** — the tagged-sRGB 8-bit value this canvas is drawing. It has been
 *     through the display pipeline and is not a sample reading.
 *
 * Rendered as a small card floated over the stage (the viewer owns the placement), so the
 * readings sit next to the pixels they describe instead of in a bar under the image.
 *
 * ## Copy budget (UI contract § 10)
 *
 * § 3.2 asks for "three separately labelled rows … missing rows say why", and § 10 forbids
 * the four paragraphs that used to do the saying. So each row is **label · value, or
 * label · "—" whose tooltip is the reason** — an unavailable row still explains itself, it
 * just explains itself where it is rather than in a block underneath. What each of the three
 * readings *is* (and the caveat that a reduced buffer does not map one-to-one onto source
 * pixels) is on the inspector's own ⓘ.
 */
import { readRawSamples, sampleFormatLabel, sampleMax } from "../../ipc/artifacts";
import type { PixelBufferDesc } from "../../bindings/preview";
import { UNKNOWN } from "../../lib/format";
import { cn } from "../../lib/cn";
import { Explanation, InfoAffordance, Tooltip } from "../ui/primitives";

export type PixelInspectorProps = {
  /** Position in display-buffer pixels, or null when the pointer is off the image. */
  at: { x: number; y: number } | null;
  /** Ratio between display-buffer pixels and source pixels (1 = same grid). */
  displayToSource: number;
  display: { data: ImageData | null; desc: PixelBufferDesc | null };
  output: { desc: PixelBufferDesc | null; bytes: ArrayBuffer | null; error: string | null };
  source: { desc: PixelBufferDesc | null; bytes: ArrayBuffer | null; error: string | null };
  /** True when the shown buffer is a reduced-resolution approximation of the source. */
  reduced: boolean;
  className?: string;
};

/** A row's content: either a reading, or the em dash with the reason it is absent. */
type Reading = { value: string } | { missing: string };

function formatSamples(desc: PixelBufferDesc, values: number[]): string {
  const max = sampleMax(desc.format);
  const names =
    desc.channels === 1
      ? ["Y"]
      : desc.channels === 2
        ? ["Y", "A"]
        : desc.channels === 3
          ? ["R", "G", "B"]
          : ["R", "G", "B", "A"];
  return values
    .map((value, index) => {
      const label = names[index] ?? `C${String(index)}`;
      const text = desc.format === "f32" ? value.toFixed(5) : String(value);
      return max === null ? `${label} ${text}` : `${label} ${text}/${String(max)}`;
    })
    .join("  ");
}

/**
 * The value cell. An absent reading is the em dash `lib/format` uses everywhere else —
 * never a zero — and carries its reason on hover and focus rather than in a paragraph.
 */
function ReadingCell({ reading }: { reading: Reading }): React.ReactNode {
  if ("value" in reading) return <>{reading.value}</>;
  return (
    <Tooltip content={reading.missing}>
      <span tabIndex={0} className="cursor-help border-b border-dotted border-border-strong">
        {UNKNOWN}
      </span>
    </Tooltip>
  );
}

export function PixelInspector({
  at,
  displayToSource,
  display,
  output,
  source,
  reduced,
  className,
}: PixelInspectorProps): React.ReactNode {
  const sourceX = at ? Math.floor(at.x / displayToSource) : null;
  const sourceY = at ? Math.floor(at.y / displayToSource) : null;

  const displayReading = ((): Reading => {
    if (!at) return { missing: "The pointer is not over the image." };
    if (!display.data) return { missing: "No display buffer has been decoded for this preview yet." };
    const { data } = display;
    if (at.x < 0 || at.y < 0 || at.x >= data.width || at.y >= data.height) {
      return { missing: "That position is outside the display buffer." };
    }
    const i = (at.y * data.width + at.x) * 4;
    const r = data.data[i] ?? 0;
    const g = data.data[i + 1] ?? 0;
    const b = data.data[i + 2] ?? 0;
    const a = data.data[i + 3] ?? 255;
    const hex = `#${[r, g, b].map((c) => c.toString(16).padStart(2, "0")).join("")}`;
    return { value: `R ${String(r)}  G ${String(g)}  B ${String(b)}  A ${String(a)}   ${hex}` };
  })();

  const readBuffer = (
    slot: { desc: PixelBufferDesc | null; bytes: ArrayBuffer | null; error: string | null },
    which: "Source" | "Output",
    x: number | null,
    y: number | null,
  ): Reading => {
    if (slot.error) return { missing: `Unavailable — ${slot.error}` };
    if (!slot.desc) {
      return {
        missing:
          which === "Source"
            ? "This preview did not include a source-referred buffer for the reference, so there is nothing to read. A display-referred value is not a substitute and is not shown here."
            : "This preview carries no decoded output samples.",
      };
    }
    if (!slot.bytes) return { missing: "Still loading the sample buffer." };
    if (x === null || y === null) return { missing: "The pointer is not over the image." };
    const values = readRawSamples(slot.desc, slot.bytes, x, y);
    if (!values) return { missing: "That position is outside the buffer." };
    return { value: formatSamples(slot.desc, values) };
  };

  const rows: Array<{ label: string; precision: string | null; reading: Reading }> = [
    {
      label: "Source sample",
      precision: source.desc ? sampleFormatLabel(source.desc.format) : null,
      reading: readBuffer(source, "Source", sourceX, sourceY),
    },
    {
      label: "Output sample",
      precision: output.desc ? sampleFormatLabel(output.desc.format) : null,
      reading: readBuffer(output, "Output", at ? at.x : null, at ? at.y : null),
    },
    { label: "Display RGB", precision: "sRGB", reading: displayReading },
  ];

  return (
    <div
      className={cn(
        "space-y-1.5 rounded border border-border bg-panel/95 px-3 py-2 shadow-[var(--do-shadow)] backdrop-blur-sm",
        className,
      )}
      data-testid="pixel-inspector"
    >
      <div className="flex items-center gap-1.5">
        <h3 className="do-subtitle">Pixel inspector</h3>
        <InfoAffordance label="Pixel inspector" side="top">
          <Explanation title="Source sample:">
            as decoded from the source in its own precision and interpretation
            {source.desc ? ` (${sampleFormatLabel(source.desc.format)}, ${source.desc.interpretation})` : ""}.
            Not a display value.
          </Explanation>
          <Explanation title="Output sample:">
            decoded back out of the encoded artifact
            {output.desc ? ` (${sampleFormatLabel(output.desc.format)}, ${output.desc.interpretation})` : ""}.
            This is what a decoder will produce from the exported file.
          </Explanation>
          <Explanation title="Display RGB:">
            the tagged sRGB 8-bit value this canvas draws, after the preview colour pipeline. The colour you
            actually see also depends on your display calibration and the OS/webview colour path.
          </Explanation>
          {reduced ? (
            <Explanation tone="warn">
              The buffer on screen is a reduced-resolution approximation, so display coordinates do not map
              one-to-one onto source pixels. The source coordinate shown is the mapped position.
            </Explanation>
          ) : null}
        </InfoAffordance>
        <div className="flex-1" />
        {reduced ? (
          <span
            data-chip=""
            className="text-2xs text-fg-muted"
            title="The buffer on screen is a reduced-resolution approximation; the source coordinate is mapped, not one-to-one."
          >
            Reduced
          </span>
        ) : null}
      </div>

      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-0.5">
        {rows.map((row) => (
          <div key={row.label} className="contents">
            <dt className="text-xs whitespace-nowrap text-fg-muted">
              {row.label}
              {row.precision ? <span className="ml-1 text-2xs text-fg-subtle">{row.precision}</span> : null}
            </dt>
            <dd className="text-right font-mono text-xs whitespace-nowrap text-fg tabular-nums">
              <ReadingCell reading={row.reading} />
            </dd>
          </div>
        ))}
      </dl>

      <div className="border-t border-border pt-1 font-mono text-2xs text-fg-muted tabular-nums">
        {at ? (
          <>
            x {at.x}&nbsp;&nbsp; y {at.y}
            {displayToSource !== 1 && sourceX !== null
              ? `   · source x ${String(sourceX)}  y ${String(sourceY)}`
              : ""}
          </>
        ) : (
          <span title="Move the pointer over the image to sample a position.">No position</span>
        )}
      </div>
    </div>
  );
}
