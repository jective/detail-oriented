/**
 * Histograms.
 *
 * Three histograms are shown side by side, one per comparison reference: the source, the
 * processed pre-encode reference, and the decoded output. Each panel is labelled with
 * **which kind of histogram it is**, because the two kinds available here answer different
 * questions and must never be read as each other:
 *
 * - **Source-referred** — `do_pipeline`'s counts of the samples *as stored*, at their own
 *   precision and in their own colour space, fetched with the `histograms` command for the
 *   cache key of the preview currently on screen. This is the only honest reading for a
 *   16-bit, CMYK, wide-gamut or HDR source, so it is preferred whenever it is available.
 * - **Display-referred** — computed in the page (a module worker where there is one) from
 *   the sRGB 8-bit buffers the viewer is showing. Used as the fallback when the backend has
 *   nothing to answer with, e.g. an approximate preview has no decoded output to count.
 *
 * Every panel prints the backend's own `interpretation` string when it has one, rather than
 * a sentence written here about what the numbers probably mean.
 */
import { useMemo, useState } from "react";
import type { Histogram, HistogramChannel } from "../../bindings/metrics";
import type { PixelBufferDesc } from "../../bindings/preview";
import { useHistogram, type HistogramState } from "../../hooks/useHistogram";
import { useSourceHistograms, type SourceHistogramState } from "../../hooks/useSourceHistograms";
import type { HistogramData } from "../../workers/histogram.worker";
import { useAppStore } from "../../store/app-store";
import { usePreviewStore } from "../../store/preview-store";
import { useQueueStore } from "../../store/queue-store";
import { Dialog } from "../ui/overlays";
import { Badge, countLabel, Disclosure, Explanation, LoadingState, Section } from "../ui/primitives";
import { SegmentedControl } from "../ui/fields";

type Channel = "luma" | "rgb";

const HISTOGRAM_WIDTH = 256;
const HISTOGRAM_HEIGHT = 96;

/** Fill per channel name, so a CMYK or greyscale set is not drawn as if it were RGB. */
const CHANNEL_FILL: Record<string, string> = {
  R: "#e0524f",
  G: "#4fae63",
  B: "#5b8fe0",
  A: "#9aa3ad",
  C: "#3bb7c9",
  M: "#c9519f",
  K: "#6b7280",
  Y: "#c9b23b",
};

/** One drawable curve. `values` is already numeric and already bin-ordered. */
type Series = { name: string; values: number[]; fill: string };

/**
 * A panel's data in one shape, whichever side produced it, so the chart and the readout
 * below it do not have to know. `luma` is null for a source-referred set that has no luma
 * channel: a luma histogram cannot be derived from independent per-channel counts, and
 * inventing one would be a fabricated measurement.
 */
type PanelData = {
  bins: number;
  channels: Series[];
  luma: Series | null;
  displayReferred: boolean;
  interpretation: string;
  /** Where the numbers were produced. Printed verbatim on the panel. */
  producedBy: string;
  pixels: string;
  /** Extra rows for the readout: label → value. */
  rows: Array<[string, string]>;
};

/**
 * A histogram is drawn as an SVG path per channel so it stays crisp at any device pixel
 * ratio without a canvas and its scaling bookkeeping.
 */
function channelPath(values: number[], bins: number, max: number): string {
  if (max <= 0 || bins <= 1) return "";
  const step = HISTOGRAM_WIDTH / (bins - 1);
  let d = `M 0 ${String(HISTOGRAM_HEIGHT)}`;
  for (let i = 0; i < bins; i += 1) {
    const value = values[i] ?? 0;
    const y = HISTOGRAM_HEIGHT - (value / max) * HISTOGRAM_HEIGHT;
    d += ` L ${(i * step).toFixed(2)} ${y.toFixed(2)}`;
  }
  d += ` L ${String(HISTOGRAM_WIDTH)} ${String(HISTOGRAM_HEIGHT)} Z`;
  return d;
}

function HistogramChart({
  series,
  bins,
  label,
}: {
  series: Series[];
  bins: number;
  label: string;
}): React.ReactNode {
  const max = useMemo(() => {
    let peak = 0;
    for (const s of series) {
      for (const v of s.values) peak = Math.max(peak, v);
    }
    return peak;
  }, [series]);

  return (
    <svg
      viewBox={`0 0 ${String(HISTOGRAM_WIDTH)} ${String(HISTOGRAM_HEIGHT)}`}
      preserveAspectRatio="none"
      className="h-24 w-full rounded border border-border bg-elev"
      role="img"
      aria-label={label}
    >
      <g style={series.length > 1 ? { mixBlendMode: "screen" } : undefined}>
        {series.map((s) => (
          <path
            key={s.name}
            d={channelPath(s.values, bins, max)}
            fill={s.fill}
            opacity={series.length > 1 ? 0.75 : 1}
          />
        ))}
      </g>
    </svg>
  );
}

function seriesFromChannel(channel: HistogramChannel): Series {
  return {
    name: channel.name,
    values: channel.counts.map(Number),
    fill: CHANNEL_FILL[channel.name] ?? "#9aa3ad",
  };
}

/** Names a `Histogram` channel may use for luma or a single grey channel. */
function isLumaChannel(name: string): boolean {
  return name === "Y" || name === "Luma" || name === "Gray" || name === "L";
}

function panelFromBackend(histogram: Histogram): PanelData {
  const channels = histogram.channels.map(seriesFromChannel);
  // A CMYK set has a "Y" channel that is yellow ink, not luma; only treat "Y" as luma when
  // there is no "C"/"M"/"K" beside it.
  const cmyk = histogram.channels.some((c) => c.name === "C" || c.name === "M" || c.name === "K");
  const lumaIndex = cmyk ? -1 : histogram.channels.findIndex((c) => isLumaChannel(c.name));
  const luma = lumaIndex >= 0 ? (channels[lumaIndex] ?? null) : null;
  return {
    bins: histogram.bins,
    channels,
    luma,
    displayReferred: histogram.display_referred,
    interpretation: histogram.interpretation,
    producedBy: "the backend, from the samples as stored",
    pixels: histogram.pixels.toLocaleString(),
    rows: histogram.channels.map((c) => [
      `Clipped low / high (${c.name})`,
      `${c.clipped_low.toLocaleString()} / ${c.clipped_high.toLocaleString()}`,
    ]),
  };
}

function panelFromDisplay(data: HistogramData, computedOn: "worker" | "main-thread"): PanelData {
  const toValues = (bins: Uint32Array): number[] => Array.from(bins);
  return {
    bins: 256,
    channels: [
      { name: "R", values: toValues(data.red), fill: CHANNEL_FILL.R ?? "#e0524f" },
      { name: "G", values: toValues(data.green), fill: CHANNEL_FILL.G ?? "#4fae63" },
      { name: "B", values: toValues(data.blue), fill: CHANNEL_FILL.B ?? "#5b8fe0" },
    ],
    luma: { name: "Luma", values: toValues(data.luma), fill: "#9aa3ad" },
    displayReferred: true,
    interpretation:
      "Computed in the page from the sRGB 8-bit buffer the viewer is showing. For an 8-bit " +
      "sRGB source that is the same thing as the samples; for anything else it is a " +
      "histogram of a rendering, and a clipped bar can mean the rendering clipped.",
    producedBy: computedOn === "worker" ? "this page, on a module worker" : "this page, on the main thread",
    pixels: data.pixelCount.toLocaleString(),
    rows: [
      ["Fully transparent, excluded", data.transparentCount.toLocaleString()],
      ["Clipped at 0 (R/G/B)", data.clippedLow.join(" / ")],
      ["Clipped at 255 (R/G/B)", data.clippedHigh.join(" / ")],
    ],
  };
}

function PanelBody({ data, channel }: { data: PanelData; channel: Channel }): React.ReactNode {
  const wantLuma = channel === "luma";
  const series = wantLuma && data.luma ? [data.luma] : data.channels;
  const label =
    wantLuma && data.luma
      ? `${data.luma.name} histogram, ${String(data.bins)} bins, ${data.displayReferred ? "display-referred" : "source-referred"}`
      : `${series.map((s) => s.name).join(", ")} histograms, ${String(data.bins)} bins each, ${
          data.displayReferred ? "display-referred" : "source-referred"
        }`;

  return (
    <>
      {wantLuma && !data.luma ? (
        <Disclosure summary="No luma channel — channels shown instead" tone="warn">
          <Explanation tone="info">
            These counts are per stored channel ({data.channels.map((s) => s.name).join(", ")}), and a luma
            histogram cannot be derived from independent per-channel counts. The channels are shown instead.
          </Explanation>
        </Disclosure>
      ) : null}
      <HistogramChart series={series} bins={data.bins} label={label} />
      <dl className="do-hint space-y-0.5">
        <div className="flex justify-between gap-2">
          <dt>Pixels counted</dt>
          <dd className="font-mono">{data.pixels}</dd>
        </div>
        {data.rows.map(([key, value]) => (
          <div key={key} className="flex justify-between gap-2">
            <dt>{key}</dt>
            <dd className="font-mono">{value}</dd>
          </div>
        ))}
      </dl>
    </>
  );
}

function HistogramPanel({
  title,
  note,
  backend,
  backendState,
  desc,
  enabled,
  channel,
}: {
  title: string;
  note: string;
  /** The backend's histogram for this stage, when it produced one. */
  backend: Histogram | null;
  /** The state of the whole `histograms` call, so a failure can be named on the panel. */
  backendState: SourceHistogramState;
  desc: PixelBufferDesc | null;
  enabled: boolean;
  channel: Channel;
}): React.ReactNode {
  // The display-referred fallback is only computed when the backend has no histogram for
  // this stage — one preview should not decode the same buffer twice.
  const fallbackEnabled = enabled && backend === null && backendState.status !== "loading";
  const state: HistogramState = useHistogram(desc, fallbackEnabled);
  const data: PanelData | null = backend
    ? panelFromBackend(backend)
    : state.status === "ready"
      ? panelFromDisplay(state.data, state.computedOn)
      : null;

  return (
    <div className="space-y-1.5">
      <div className="flex flex-wrap items-baseline gap-1.5">
        <h4 className="text-xs font-semibold text-fg">{title}</h4>
        {data ? (
          <Badge tone={data.displayReferred ? "warn" : "accent"} title={data.interpretation}>
            {data.displayReferred ? "display-referred" : "source-referred"}
          </Badge>
        ) : null}
        {data ? (
          <Badge tone="neutral" title={`computed by ${data.producedBy}`}>
            {data.producedBy.startsWith("the backend") ? "backend" : "this page"}
          </Badge>
        ) : null}
      </div>
      {backend === null && backendState.status === "loading" ? (
        <LoadingState
          label={`Asking the backend for the ${title.toLowerCase()} histogram…`}
          className="p-3"
        />
      ) : state.status === "loading" ? (
        <LoadingState label={`Computing the ${title.toLowerCase()} histogram…`} className="p-3" />
      ) : data ? (
        <>
          <PanelBody data={data} channel={channel} />
          {/*
            Rule 9 again: the backend's own `interpretation` string, this stage's note and
            the provenance line are all facts and all stay in the document — as a counted
            disclosure rather than three paragraphs under every one of three panels.
            `HistogramsDialog.test.tsx` still finds each of them by text, because a closed
            `<details>` keeps its content in the DOM.
          */}
          <Disclosure summary={countLabel(2, "note")}>
            <p className="do-hint">{note}</p>
            <p className="do-hint">{data.interpretation}</p>
            <p className="do-hint">computed by {data.producedBy}</p>
          </Disclosure>
        </>
      ) : state.status === "error" ? (
        <p className="do-hint text-err">{state.message}</p>
      ) : (
        <p className="do-hint">No buffer for this stage yet.</p>
      )}
    </div>
  );
}

export function HistogramsDialog(): React.ReactNode {
  const open = useAppStore((s) => s.dialog === "histograms");
  const openDialog = useAppStore((s) => s.openDialog);
  const result = usePreviewStore((s) => s.result);
  const selection = useQueueStore((s) => s.selection);
  const items = useQueueStore((s) => s.items);
  const [channel, setChannel] = useState<Channel>("rgb");

  const itemId = selection[0] ?? null;
  const info = useMemo(() => items.find((i) => i.id === itemId)?.info ?? null, [items, itemId]);
  const usable = result !== null && result.item_id === itemId;
  const cacheKey = usable ? result.cache_key : null;

  // Preferred source of truth: the backend's source-referred distributions for exactly the
  // preview on screen. The display-referred fallback lives inside each panel.
  const backendState = useSourceHistograms(itemId, cacheKey, open && usable);
  const backendSet = backendState.status === "ready" ? backendState.set : null;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        openDialog(next ? "histograms" : null);
      }}
      title="Histograms"
      description="Tonal distribution of the source, the processed reference and the decoded output."
      width="70rem"
    >
      <div>
        <Section title="Reading these">
          {backendSet ? (
            <Explanation tone="info" title="Source-referred where the backend could answer.">
              Panels badged <strong>source-referred</strong> come from the backend&rsquo;s counts of the
              samples as stored, for the preview currently on screen. Panels badged{" "}
              <strong>display-referred</strong> were computed in this page from the sRGB 8-bit buffer the
              viewer is showing — for a 16-bit, CMYK, wide-gamut or HDR source that is a histogram of a
              rendering, not of the file.
            </Explanation>
          ) : (
            <Explanation tone="warn" title="Display-referred, not source-referred.">
              {backendState.status === "error"
                ? `The backend declined to produce source-referred histograms (${backendState.error.message}), so these were computed in this page from the sRGB 8-bit buffers the viewer displays. `
                : "These were computed in this page from the sRGB 8-bit buffers the viewer displays. "}
              For an 8-bit sRGB source that is the same thing as the samples; for a 16-bit, CMYK, wide-gamut
              or HDR source it is not, and a clipped bar here can mean the display rendering clipped rather
              than the file.
              {info?.hdr_signaled
                ? " This source carries HDR signalling, so these histograms describe an SDR rendering of it."
                : ""}
              {info && info.precision !== "int8"
                ? ` This source stores ${info.precision} samples; the histogram bins are the 8-bit display values.`
                : ""}
            </Explanation>
          )}
          {backendState.status === "error" && backendState.error.detail ? (
            <p className="do-hint font-mono break-all">{backendState.error.detail}</p>
          ) : null}
          <SegmentedControl
            label="Channels"
            value={channel}
            options={[
              { value: "rgb", label: "Red / green / blue" },
              { value: "luma", label: "Luma (Rec. 709)" },
            ]}
            onChange={setChannel}
          />
        </Section>

        {!usable ? (
          <Explanation className="p-4" tone="warn">
            No preview is on screen for the selected item, so there are no buffers to measure.
          </Explanation>
        ) : (
          <div className="grid gap-4 p-4 lg:grid-cols-3">
            <HistogramPanel
              title="Source"
              note="The decoded source, before any preprocessing."
              backend={backendSet?.source ?? null}
              backendState={backendState}
              desc={result.original_display}
              enabled={open}
              channel={channel}
            />
            <HistogramPanel
              title="Processed reference"
              note="After orientation, crop, denoise, resize, sharpen and colour conversion — but before the encoder."
              backend={backendSet?.processed ?? null}
              backendState={backendState}
              desc={result.reference_display}
              enabled={open}
              channel={channel}
            />
            <HistogramPanel
              title="Decoded output"
              note={
                result.fidelity === "exact"
                  ? "The encoded artifact decoded again (exact preview)."
                  : "The approximate preview's output buffer. An approximate preview has no complete artifact, so the backend has nothing to decode for this stage."
              }
              backend={backendSet?.decoded_output ?? null}
              backendState={backendState}
              desc={result.output_display}
              enabled={open}
              channel={channel}
            />
          </div>
        )}
      </div>
    </Dialog>
  );
}
