/**
 * Viewer panel: toolbar, comparison canvas, frame bar, the readout bar, and the
 * approximation and comparison-basis reporting.
 *
 * ## Layout (owner's correction to the identity proposal)
 *
 * The image is the focal point, so the chrome around it is two bars and two floating cards:
 *
 *  · a toolbar above the stage — comparison mode, zoom, grid, inspector, alpha background;
 *  · the **approximation badge**, floated over the stage's top-right corner, always visible
 *    (contract § 3.2) and drawn on the neutral surround so its state reads at a glance;
 *  · the **pixel inspector**, floated over the stage's bottom-left corner when it is on;
 *  · one readout bar under the stage — comparison basis, output size with its qualifier,
 *    saving, render time, and the exact-preview action — instead of a basis row above the
 *    stage and a two-column block below it.
 *
 * ## Copy budget (UI contract § 10)
 *
 * The four honesty markers stay visible and unchanged — the approximation badge is still one
 * of "No preview" / "Preview pending" / "Approximate preview" / "Exact export preview", and
 * the byte count is still qualified "Exact", "Estimate" or "Pending". The paragraphs that sat
 * beside them are behind the basis selector's ⓘ, the byte count's ⓘ and the inspector's ⓘ;
 * the cache key is in the status bar with its reuse rule as a tooltip (§ 3.2).
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import * as DropdownMenuPrimitive from "@radix-ui/react-dropdown-menu";
import {
  Check,
  ChevronDown,
  Crosshair,
  Eye,
  FilePlus2,
  Image as ImageIcon,
  Ruler,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import type { PixelBufferDesc } from "../../bindings/preview";
import {
  IconBeforeAfter,
  IconCheckerboard,
  IconDifferenceMap,
  IconLoupe,
  IconPixelGrid,
  IconSideBySide,
  IconSplitCompare,
} from "../../icons";
import { useDisplayImageData, useDisplaySource, useSampleBytes } from "../../hooks/useDisplaySource";
import { useElementSize } from "../../hooks/useLayout";
import { formatZoom } from "../../lib/format";
import { COMPARISON_BASIS_INFO } from "../../settings/section-docs";
import { useAppStore } from "../../store/app-store";
import { approximationBadge, usePreviewStore } from "../../store/preview-store";
import { useQueueStore } from "../../store/queue-store";
import { useSettingsStore } from "../../store/settings-store";
import {
  alphaBackgroundLabel,
  MAX_ZOOM,
  PIXEL_GRID_ZOOM,
  useViewerStore,
  type AlphaBackground,
  type CompareMode,
} from "../../store/viewer-store";
import { useMetricsStore } from "../../store/metrics-store";
import {
  Badge,
  Button,
  EmptyState,
  ErrorState,
  Explanation,
  IconButton,
  InfoAffordance,
  LoadingState,
  Separator,
  Tooltip,
} from "../ui/primitives";
import { SegmentedControl, SelectField } from "../ui/fields";
import { Popover } from "../ui/overlays";
import { ApproximationBadge, ByteCountReadout } from "./ApproximationBadge";
import { CompareCanvas } from "./CompareCanvas";
import { FrameBar } from "./FrameBar";
import { PixelInspector } from "./PixelInspector";

const MODE_OPTIONS: ReadonlyArray<{
  value: CompareMode;
  label: string;
  icon: React.ReactNode;
  title: string;
}> = [
  { value: "split", label: "Split", icon: <IconSplitCompare size={13} />, title: "Split slider" },
  { value: "side_by_side", label: "Side by side", icon: <IconSideBySide size={13} />, title: "Side by side" },
  {
    value: "toggle",
    label: "Toggle",
    icon: <IconBeforeAfter size={13} />,
    title: "Before/after toggle (Space)",
  },
  { value: "loupe", label: "Loupe", icon: <IconLoupe size={13} />, title: "Loupe" },
  {
    value: "difference",
    label: "Difference",
    icon: <IconDifferenceMap size={13} />,
    title: "Difference map",
  },
];

const ALPHA_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: "checker", label: "Checkerboard" },
  { value: "black", label: "Black" },
  { value: "white", label: "White" },
  { value: "custom", label: "Custom colour" },
];

/** Below this toolbar width the comparison modes show icons only. */
const LABELLED_MODES_MIN_WIDTH = 600;

export function ViewerPanel(): React.ReactNode {
  const selection = useQueueStore((s) => s.selection);
  const items = useQueueStore((s) => s.items);
  const preview = usePreviewStore();
  const viewer = useViewerStore();
  const metricsResult = useMetricsStore((s) => s.result);
  const effective = useSettingsStore((s) => s.effective);
  const masksFor = useSettingsStore((s) => s.masksFor);
  const upsertMaskRegion = useSettingsStore((s) => s.upsertMaskRegion);
  const [customAlpha, setCustomAlpha] = useState<[number, number, number]>([128, 128, 128]);
  const [toolbarRef, toolbarSize] = useElementSize<HTMLDivElement>();

  const itemId = selection[0] ?? null;
  const item = useMemo(() => items.find((i) => i.id === itemId) ?? null, [items, itemId]);
  const result = preview.result && preview.result.item_id === itemId ? preview.result : null;

  /**
   * Inspect the selected item once, if nothing has yet.
   *
   * `inspect_item` is what the source-pixel readout, the print-size readout, the frame bar
   * and the approximate preview's reduction all read, and selecting a file used to ask for
   * none of it — only the metadata dialog and the context menu did, so the viewer showed
   * "—" for a file's own dimensions until one of those was opened. The ref keeps a failed
   * inspection from being retried on every unrelated queue update; "Inspect again" in the
   * row context menu is the deliberate retry.
   */
  const inspected = useRef(new Set<string>());
  useEffect(() => {
    if (itemId === null || inspected.current.has(itemId)) return;
    const queue = useQueueStore.getState();
    if (queue.items.find((i) => i.id === itemId)?.info) return;
    if (queue.runtime[itemId]?.inspecting === true) return;
    inspected.current.add(itemId);
    void queue.inspect(itemId);
  }, [itemId, items]);

  // Schedule a preview whenever the selection, settings or frame change.
  const settingsForItem = itemId === null ? null : effective(itemId);
  // The source long edge decides whether an approximate preview reduces at all
  // (`approximateMaxEdge`), so an inspection landing after the first schedule has to
  // re-arm it. The 180 ms debounce collapses the two into one request when the inspection
  // is quick, and `request()` cancels the earlier one when it is not.
  const sourceLongEdge = item?.info ? Math.max(item.info.width, item.info.height) : null;
  useEffect(() => {
    if (itemId === null || !settingsForItem) {
      usePreviewStore.getState().clear();
      return;
    }
    usePreviewStore.getState().schedule(itemId, settingsForItem, viewer.frameIndex);
  }, [itemId, settingsForItem, viewer.frameIndex, sourceLongEdge]);

  const beforeDesc: PixelBufferDesc | null = result
    ? viewer.basis === "compression_only"
      ? result.reference_display
      : result.original_display
    : null;
  const afterDesc = result?.output_display ?? null;
  const diffDesc =
    metricsResult?.maps.find((m) => m.kind === "butteraugli" || m.kind === "abs_luma")?.display ?? null;

  const beforeState = useDisplaySource(beforeDesc);
  const afterState = useDisplaySource(afterDesc);
  const diffState = useDisplaySource(viewer.mode === "difference" ? diffDesc : null);
  const afterPixels = useDisplayImageData(afterState.status === "ready" ? afterState.value : null);
  const outputSamples = useSampleBytes(result?.output_samples ?? null);
  // No source-referred reference buffer exists in the current PreviewResult schema; the
  // inspector says so rather than substituting a display-referred value. See the request
  // to Workstream C in docs/dev/handoffs.md.
  const sourceSamples = useSampleBytes(null);

  const badge = approximationBadge(preview);
  const masks = masksFor(itemId);
  const sourceWidth = item?.info?.width ?? afterDesc?.width ?? 1;
  const maskScale = afterDesc && sourceWidth > 0 ? afterDesc.width / sourceWidth : 1;
  const reduced = Boolean(afterDesc && item?.info && afterDesc.width < item.info.width);

  const onHover = useCallback((point: { x: number; y: number } | null) => {
    useViewerStore.getState().setInspectorAt(point);
  }, []);

  const onMaskPoint = useCallback(
    (point: [number, number]) => {
      const store = useViewerStore.getState();
      if (store.maskTool === "none" || itemId === null) return;
      if (store.maskTool === "rectangle") {
        const draft = store.maskDraft;
        if (draft.length === 0) {
          store.pushMaskPoint(point);
          return;
        }
        const first = draft[0];
        if (!first) return;
        const [x0, y0] = first;
        const [x1, y1] = point;
        upsertMaskRegion(itemId, {
          id: `mask-${String(Date.now())}`,
          name: `Rectangle ${String(masks.regions.length + 1)}`,
          points: [
            [Math.min(x0, x1), Math.min(y0, y1)],
            [Math.max(x0, x1), Math.min(y0, y1)],
            [Math.max(x0, x1), Math.max(y0, y1)],
            [Math.min(x0, x1), Math.max(y0, y1)],
          ],
          feather_px: 8,
          strength: 1,
          enabled: true,
        });
        store.clearMaskDraft();
        return;
      }
      store.pushMaskPoint(point);
    },
    [itemId, masks.regions.length, upsertMaskRegion],
  );

  if (itemId === null) {
    return (
      <section aria-label="Viewer" className="flex h-full items-center justify-center bg-canvas-void">
        <EmptyState
          icon={<ImageIcon size={28} strokeWidth={1.2} />}
          title="Nothing selected"
          body="Select a queued file to compare it."
          action={
            <Button
              icon={<FilePlus2 size={13} />}
              onClick={() => {
                void useQueueStore.getState().pickSources();
              }}
            >
              Add files
            </Button>
          }
        />
      </section>
    );
  }

  // Short labels on the canvas; the long form of what each side is lives on the basis ⓘ.
  const labels = {
    before: viewer.basis === "compression_only" ? "Reference" : "Original",
    after: "Output",
  };
  const compactModes = toolbarSize.width > 0 && toolbarSize.width < LABELLED_MODES_MIN_WIDTH;

  return (
    <section aria-label="Viewer" data-shortcut-zone="viewer" className="flex h-full min-h-0 flex-col bg-bg">
      {/* toolbar */}
      <div
        ref={toolbarRef}
        className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-border bg-panel px-3 py-1.5"
      >
        <SegmentedControl
          label="Comparison mode"
          value={viewer.mode}
          options={MODE_OPTIONS}
          onChange={viewer.setMode}
          compact={compactModes}
        />
        <Separator vertical className="mx-1 h-5" />
        <IconButton
          label="Zoom out (−)"
          icon={<ZoomOut size={15} strokeWidth={1.6} />}
          onClick={() => {
            viewer.zoomBy(-1);
          }}
        />
        {/*
          The zoom readout is also the preset menu (Fit / 100 % / 200 %, contract § 3.2), so
          the readout, the presets and the current preset's name share one control instead
          of a readout beside a three-segment group.
        */}
        <DropdownMenuPrimitive.Root>
          <Tooltip
            content={`Zoom, relative to the ${afterDesc ? `${String(afterDesc.width)} × ${String(afterDesc.height)}` : "display"} preview buffer. 100% is one buffer pixel per CSS pixel; the canvas backing store is scaled by the device pixel ratio.`}
          >
            <DropdownMenuPrimitive.Trigger asChild>
              <button
                type="button"
                className="do-btn do-btn-ghost h-7 min-w-16 gap-1 px-1.5 font-mono text-xs font-normal tabular-nums"
                aria-label={`Zoom: ${formatZoom(viewer.effectiveZoom)}${viewer.zoom === "fit" ? ", fit to the panel" : ""}. Choose a preset`}
              >
                {viewer.zoom === "fit" ? <span className="font-sans text-fg-muted">Fit</span> : null}
                {formatZoom(viewer.effectiveZoom)}
                <ChevronDown size={11} aria-hidden="true" className="text-fg-muted" />
              </button>
            </DropdownMenuPrimitive.Trigger>
          </Tooltip>
          <DropdownMenuPrimitive.Portal>
            <DropdownMenuPrimitive.Content
              align="start"
              sideOffset={4}
              aria-label="Zoom presets"
              className="do-anim-in z-50 min-w-36 rounded border border-border bg-panel p-1 shadow-[var(--do-shadow)]"
            >
              <DropdownMenuPrimitive.RadioGroup
                value={
                  viewer.zoom === "fit"
                    ? "fit"
                    : viewer.zoom === 1
                      ? "100"
                      : viewer.zoom === 2
                        ? "200"
                        : "custom"
                }
                onValueChange={(value) => {
                  if (value === "fit") viewer.setZoom("fit");
                  else if (value === "100") viewer.setZoom(1);
                  else if (value === "200") viewer.setZoom(2);
                }}
              >
                {[
                  { value: "fit", label: "Fit to the panel", shortcut: "1" },
                  { value: "100", label: "100%", shortcut: "2" },
                  { value: "200", label: "200%", shortcut: "3" },
                ].map((preset) => (
                  <DropdownMenuPrimitive.RadioItem
                    key={preset.value}
                    value={preset.value}
                    className="relative flex min-h-7 cursor-pointer items-center justify-between gap-4 rounded px-2 pl-6 text-xs text-fg outline-none data-[highlighted]:bg-selection"
                  >
                    <DropdownMenuPrimitive.ItemIndicator className="absolute left-1.5">
                      <Check size={11} aria-hidden="true" />
                    </DropdownMenuPrimitive.ItemIndicator>
                    {preset.label}
                    <span className="font-mono text-2xs text-fg-muted">{preset.shortcut}</span>
                  </DropdownMenuPrimitive.RadioItem>
                ))}
              </DropdownMenuPrimitive.RadioGroup>
            </DropdownMenuPrimitive.Content>
          </DropdownMenuPrimitive.Portal>
        </DropdownMenuPrimitive.Root>
        <IconButton
          label="Zoom in (+)"
          icon={<ZoomIn size={15} strokeWidth={1.6} />}
          onClick={() => {
            viewer.zoomBy(1);
          }}
        />
        <Separator vertical className="mx-1 h-5" />
        <IconButton
          label={`Pixel grid (G) — drawn at ${String(PIXEL_GRID_ZOOM * 100)}% and above`}
          icon={<IconPixelGrid size={15} />}
          pressed={viewer.showPixelGrid}
          onClick={() => {
            viewer.setShowPixelGrid(!viewer.showPixelGrid);
          }}
        />
        <IconButton
          label="Pixel inspector (I)"
          icon={<Crosshair size={15} strokeWidth={1.6} />}
          pressed={viewer.showInspector}
          onClick={() => {
            viewer.setShowInspector(!viewer.showInspector);
          }}
        />
        <Popover
          label="Alpha background"
          trigger={
            <button
              type="button"
              className="do-btn do-btn-ghost h-7 w-7 p-0 text-fg-muted hover:text-fg"
              aria-label={`Alpha background: ${alphaBackgroundLabel(viewer.alphaBackground)}`}
            >
              <IconCheckerboard size={15} />
            </button>
          }
        >
          <div className="space-y-2">
            <SelectField
              chrome={{
                label: "Background behind transparency",
                info: (
                  <Explanation>
                    Transparent areas are composited over this so alpha edges can be judged. It affects the
                    preview only.
                  </Explanation>
                ),
              }}
              value={viewer.alphaBackground.kind}
              options={ALPHA_OPTIONS}
              onChange={(kind) => {
                const next: AlphaBackground =
                  kind === "custom"
                    ? { kind: "custom", rgb: customAlpha }
                    : { kind: kind as "checker" | "black" | "white" };
                viewer.setAlphaBackground(next);
              }}
            />
            {viewer.alphaBackground.kind === "custom" ? (
              <label className="do-label flex items-center gap-2">
                Custom colour
                <input
                  type="color"
                  aria-label="Custom alpha background colour"
                  value={`#${customAlpha.map((c) => c.toString(16).padStart(2, "0")).join("")}`}
                  onChange={(event) => {
                    const hex = event.target.value.replace("#", "");
                    const rgb: [number, number, number] = [
                      Number.parseInt(hex.slice(0, 2), 16),
                      Number.parseInt(hex.slice(2, 4), 16),
                      Number.parseInt(hex.slice(4, 6), 16),
                    ];
                    setCustomAlpha(rgb);
                    viewer.setAlphaBackground({ kind: "custom", rgb });
                  }}
                />
              </label>
            ) : null}
          </div>
        </Popover>
        {viewer.effectiveZoom > MAX_ZOOM * 0.99 ? <Badge tone="warn">Maximum zoom</Badge> : null}
      </div>

      {/* stage */}
      {/*
        `min-h-48` is a floor for the comparison canvas. Without it the readouts below —
        which are `shrink-0` — starved the canvas at small window heights: at 900 × 600 the
        image was 55 px tall and "Fit" computed 4 %. The readout bar is one line, so the
        stage keeps its share.
      */}
      <div className="relative min-h-48 flex-1 bg-canvas-void">
        {preview.error ? (
          <ErrorState
            error={preview.error}
            onRetry={() => {
              if (settingsForItem)
                void usePreviewStore
                  .getState()
                  .request(itemId, settingsForItem, viewer.frameIndex, preview.fidelity);
            }}
          />
        ) : beforeState.status === "error" ? (
          <ErrorState
            error={{
              code: "io",
              message: beforeState.message,
              detail: null,
              suggestion: "Request the preview again.",
            }}
          />
        ) : afterState.status === "error" ? (
          <ErrorState
            error={{
              code: "io",
              message: afterState.message,
              detail: null,
              suggestion: "Request the preview again.",
            }}
          />
        ) : !result ? (
          <LoadingState
            label={
              preview.pendingFidelity === "exact"
                ? "Encoding the exact export preview…"
                : "Rendering the approximate preview…"
            }
          />
        ) : (
          <CompareCanvas
            before={beforeState.status === "ready" ? beforeState.value : null}
            after={afterState.status === "ready" ? afterState.value : null}
            difference={diffState.status === "ready" ? diffState.value : null}
            mode={viewer.mode}
            alphaBackground={viewer.alphaBackground}
            masks={masks.regions}
            maskScale={maskScale}
            onHover={onHover}
            {...(viewer.maskTool === "none" ? {} : { onMaskPoint })}
            maskDraft={viewer.maskDraft}
            labels={labels}
          />
        )}

        {/* The approximation badge: always visible, floated on the surround (§ 3.2). */}
        <div className="pointer-events-auto absolute top-3 right-3 flex items-center gap-1.5">
          {result?.sdr_rendering_of_hdr ? (
            <Badge
              tone="warn"
              className="h-6 border border-border-strong bg-panel px-2"
              title="The source carries HDR signalling. What you see here is an SDR rendering produced by the preview pipeline; this webview is not a reference HDR mastering environment."
            >
              <Eye size={11} aria-hidden="true" />
              SDR rendering of HDR source
            </Badge>
          ) : null}
          <ApproximationBadge state={badge} />
        </div>

        {viewer.showInspector ? (
          <PixelInspector
            className="absolute bottom-3 left-3 max-w-[calc(100%-1.5rem)]"
            at={viewer.inspectorAt}
            displayToSource={maskScale}
            display={{ data: afterPixels, desc: afterDesc }}
            output={{
              desc: result?.output_samples ?? null,
              bytes: outputSamples.status === "ready" ? outputSamples.value : null,
              error: outputSamples.status === "error" ? outputSamples.message : null,
            }}
            source={{
              desc: null,
              bytes: sourceSamples.status === "ready" ? sourceSamples.value : null,
              error: null,
            }}
            reduced={reduced}
          />
        ) : null}

        {viewer.mode === "difference" && !diffDesc ? (
          <div className="absolute right-3 bottom-3 flex flex-wrap items-center gap-2 rounded border border-warn/50 bg-panel/95 p-2 shadow-[var(--do-shadow)]">
            <Badge tone="warn">No difference map</Badge>
            <InfoAffordance label="No difference map" side="top">
              <Explanation tone="warn">
                Run a measurement to produce a Butteraugli difference map with its legend. The output image is
                shown meanwhile; a generic absolute difference is never labelled as a perceptual map.
              </Explanation>
            </InfoAffordance>
            <Button
              icon={<Ruler size={12} />}
              onClick={() => {
                useAppStore.getState().openDialog("metrics");
              }}
            >
              Measure…
            </Button>
          </div>
        ) : null}
      </div>

      {item?.info ? (
        <FrameBar
          frames={item.info.frames}
          isAnimation={item.info.is_animation}
          loopCount={item.info.loop_count ?? null}
        />
      ) : null}

      {/* readout bar */}
      <div
        data-testid="viewer-readouts"
        className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1.5 border-t border-border bg-panel px-3 py-1.5"
      >
        <SegmentedControl
          label="Comparison basis"
          value={viewer.basis}
          options={[
            { value: "compression_only", label: "Compression only" },
            { value: "total_processing_change", label: "Total processing change" },
          ]}
          onChange={viewer.setBasis}
        />
        {/*
          Both bases are described inside, not just the active one: which reference is in
          use is only meaningful next to the one it is not.
        */}
        <InfoAffordance label="Comparison basis" side="top" className="-ml-2">
          {(["compression_only", "total_processing_change"] as const).map((basis) => (
            <Explanation
              key={basis}
              title={`${COMPARISON_BASIS_INFO[basis].label}.`}
              {...(basis === viewer.basis ? { tone: "info" as const } : {})}
            >
              {COMPARISON_BASIS_INFO[basis].note}
            </Explanation>
          ))}
        </InfoAffordance>
        <Separator vertical className="h-5" />
        <ByteCountReadout
          count={result?.byte_count ?? null}
          notes={result?.notes ?? []}
          sourceBytes={item?.size ?? null}
        />
        {result ? (
          <span className="flex items-center gap-1.5 text-xs">
            <span className="text-fg-muted">Render</span>
            <span className="font-mono text-fg tabular-nums">{result.elapsed_ms} ms</span>
          </span>
        ) : null}
        <div className="flex-1" />
        {preview.pendingRequestId !== null ? (
          <Button
            onClick={() => {
              void usePreviewStore.getState().cancel();
            }}
          >
            Cancel preview
          </Button>
        ) : null}
        <Button
          pressed={preview.fidelity === "exact"}
          icon={<Ruler size={12} />}
          onClick={() => {
            const next = preview.fidelity === "exact" ? "approximate" : "exact";
            usePreviewStore.getState().setFidelity(next);
            if (settingsForItem)
              void usePreviewStore.getState().request(itemId, settingsForItem, viewer.frameIndex, next);
          }}
        >
          {preview.fidelity === "exact" ? "Exact export preview on" : "Preview exact export"}
        </Button>
      </div>
    </section>
  );
}
