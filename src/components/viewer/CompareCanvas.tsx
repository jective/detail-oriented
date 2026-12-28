/**
 * The comparison canvas.
 *
 * One `<canvas>` draws every comparison mode. The backing store is `devicePixelRatio`
 * times the CSS size (see `prepareCanvas`), so a 1:1 zoom is pixel-exact on high-DPI
 * displays. `OffscreenCanvas` is used as the staging surface when the runtime has it and
 * a detached `<canvas>` otherwise; `canvasPath` reports which, and the viewer prints it.
 *
 * Pan and zoom are driven by pointer, wheel and keyboard equally — the keyboard route is
 * in `useShortcuts` and both write the same store state, so the two can never disagree.
 */
import { useEffect, useMemo, useRef } from "react";
import type { MaskRegion } from "../../bindings/settings";
import type { DisplaySource } from "../../ipc/artifacts";
import { drawDisplaySource } from "../../hooks/useDisplaySource";
import { prepareCanvas, useDevicePixelRatio, useElementSize } from "../../hooks/useLayout";
import {
  alphaBackgroundCss,
  PIXEL_GRID_ZOOM,
  useViewerStore,
  type AlphaBackground,
  type CompareMode,
} from "../../store/viewer-store";
import { computeTransform, inBounds, toImagePoint, type ViewTransform } from "./view-transform";
import { cn } from "../../lib/cn";

export type CompareCanvasProps = {
  /** Left / "before" image: the comparison reference for the selected basis. */
  before: DisplaySource | null;
  /** Right / "after" image: the decoded output. */
  after: DisplaySource | null;
  /** Difference map to draw in difference mode, when one has been produced. */
  difference: DisplaySource | null;
  mode: CompareMode;
  alphaBackground: AlphaBackground;
  masks: MaskRegion[];
  /** Ratio between the display buffer and the source, for mask coordinate mapping. */
  maskScale: number;
  /** Called with the display-buffer pixel under the pointer, or null when it leaves. */
  onHover: (point: { x: number; y: number } | null) => void;
  /** Called when the user clicks while a mask tool is active. */
  onMaskPoint?: (point: [number, number]) => void;
  /** In-progress mask polygon, in source pixels. */
  maskDraft: Array<[number, number]>;
  labels: { before: string; after: string };
};

const SPLIT_HANDLE_WIDTH = 2;

export function CompareCanvas({
  before,
  after,
  difference,
  mode,
  alphaBackground,
  masks,
  maskScale,
  onHover,
  onMaskPoint,
  maskDraft,
  labels,
}: CompareCanvasProps): React.ReactNode {
  const [containerRef, size] = useElementSize<HTMLDivElement>();
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const scratchA = useRef<{ canvas: OffscreenCanvas | HTMLCanvasElement | null }>({ canvas: null });
  const scratchB = useRef<{ canvas: OffscreenCanvas | HTMLCanvasElement | null }>({ canvas: null });
  const dragRef = useRef<{ pointerId: number; lastX: number; lastY: number; kind: "pan" | "split" } | null>(
    null,
  );
  const dpr = useDevicePixelRatio();

  const zoom = useViewerStore((s) => s.zoom);
  const panX = useViewerStore((s) => s.panX);
  const panY = useViewerStore((s) => s.panY);
  const split = useViewerStore((s) => s.split);
  const showingBefore = useViewerStore((s) => s.showingBefore);
  const showPixelGrid = useViewerStore((s) => s.showPixelGrid);
  const loupeAt = useViewerStore((s) => s.loupeAt);
  const loupeZoom = useViewerStore((s) => s.loupeZoom);
  const setEffectiveZoom = useViewerStore((s) => s.setEffectiveZoom);
  const setPan = useViewerStore((s) => s.setPan);
  const setSplit = useViewerStore((s) => s.setSplit);
  const setLoupeAt = useViewerStore((s) => s.setLoupeAt);
  const setZoom = useViewerStore((s) => s.setZoom);

  const image = useMemo(() => {
    const source = after ?? before ?? difference;
    return source ? { width: source.width, height: source.height } : { width: 0, height: 0 };
  }, [after, before, difference]);

  const transform: ViewTransform = useMemo(
    () => computeTransform(size, image, zoom, panX, panY),
    [size, image, zoom, panX, panY],
  );

  useEffect(() => {
    setEffectiveZoom(transform.scale);
  }, [transform.scale, setEffectiveZoom]);

  // --- drawing -----------------------------------------------------------
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || size.width === 0 || size.height === 0) return;
    const ctx = prepareCanvas(canvas, size.width, size.height, dpr);
    if (!ctx) return;

    ctx.clearRect(0, 0, size.width, size.height);
    const { originX, originY, width, height, scale } = transform;
    // At 200% and above, nearest-neighbour so the user sees real samples, not interpolation.
    const smoothing = scale < 2;

    const drawInto = (
      source: DisplaySource | null,
      clip?: { x: number; width: number },
      scratch = scratchA,
    ): void => {
      if (!source) return;
      ctx.save();
      if (clip) {
        ctx.beginPath();
        ctx.rect(clip.x, 0, clip.width, size.height);
        ctx.clip();
      }
      drawDisplaySource(ctx, source, originX, originY, width, height, smoothing, scratch.current);
      ctx.restore();
    };

    switch (mode) {
      case "split": {
        const seam = size.width * split;
        drawInto(before, { x: 0, width: seam }, scratchA);
        drawInto(after, { x: seam, width: size.width - seam }, scratchB);
        ctx.fillStyle = "rgba(255,255,255,0.9)";
        ctx.fillRect(seam - SPLIT_HANDLE_WIDTH / 2, 0, SPLIT_HANDLE_WIDTH, size.height);
        ctx.fillStyle = "rgba(0,0,0,0.45)";
        ctx.fillRect(seam - SPLIT_HANDLE_WIDTH / 2 - 1, 0, 1, size.height);
        ctx.fillRect(seam + SPLIT_HANDLE_WIDTH / 2, 0, 1, size.height);
        break;
      }
      case "side_by_side": {
        const half = size.width / 2;
        ctx.save();
        ctx.beginPath();
        ctx.rect(0, 0, half - 1, size.height);
        ctx.clip();
        if (before)
          drawDisplaySource(
            ctx,
            before,
            originX * 0.5,
            originY,
            width * 0.5,
            height * 0.5,
            smoothing,
            scratchA.current,
          );
        ctx.restore();
        ctx.save();
        ctx.beginPath();
        ctx.rect(half + 1, 0, half - 1, size.height);
        ctx.clip();
        if (after)
          drawDisplaySource(
            ctx,
            after,
            half + originX * 0.5,
            originY,
            width * 0.5,
            height * 0.5,
            smoothing,
            scratchB.current,
          );
        ctx.restore();
        ctx.fillStyle = "rgba(128,128,128,0.6)";
        ctx.fillRect(half - 1, 0, 2, size.height);
        break;
      }
      case "toggle":
        drawInto(showingBefore ? before : after, undefined, scratchA);
        break;
      case "difference":
        drawInto(difference ?? after, undefined, scratchA);
        break;
      case "loupe": {
        drawInto(after, undefined, scratchA);
        if (loupeAt && before) {
          const radius = Math.min(140, Math.max(60, Math.min(size.width, size.height) * 0.22));
          const cx = transform.originX + loupeAt.x * scale;
          const cy = transform.originY + loupeAt.y * scale;
          ctx.save();
          ctx.beginPath();
          ctx.arc(cx, cy, radius, 0, Math.PI * 2);
          ctx.clip();
          const magnified = scale * loupeZoom;
          drawDisplaySource(
            ctx,
            before,
            cx - loupeAt.x * magnified,
            cy - loupeAt.y * magnified,
            image.width * magnified,
            image.height * magnified,
            false,
            scratchB.current,
          );
          ctx.restore();
          ctx.beginPath();
          ctx.arc(cx, cy, radius, 0, Math.PI * 2);
          ctx.lineWidth = 1.5;
          ctx.strokeStyle = "rgba(255,255,255,0.85)";
          ctx.stroke();
          ctx.lineWidth = 0.75;
          ctx.strokeStyle = "rgba(0,0,0,0.6)";
          ctx.stroke();
        }
        break;
      }
    }

    // Pixel grid: only where a grid line is at least a few pixels apart.
    if (showPixelGrid && scale >= PIXEL_GRID_ZOOM) {
      ctx.save();
      ctx.beginPath();
      ctx.rect(
        Math.max(0, originX),
        Math.max(0, originY),
        Math.min(width, size.width),
        Math.min(height, size.height),
      );
      ctx.clip();
      ctx.lineWidth = 1 / dpr;
      ctx.strokeStyle = "rgba(128,132,140,0.55)";
      ctx.beginPath();
      const startX = Math.max(0, Math.floor(-originX / scale));
      const endX = Math.min(image.width, Math.ceil((size.width - originX) / scale));
      for (let ix = startX; ix <= endX; ix += 1) {
        const sx = Math.round(originX + ix * scale) + 0.5 / dpr;
        ctx.moveTo(sx, Math.max(0, originY));
        ctx.lineTo(sx, Math.min(size.height, originY + height));
      }
      const startY = Math.max(0, Math.floor(-originY / scale));
      const endY = Math.min(image.height, Math.ceil((size.height - originY) / scale));
      for (let iy = startY; iy <= endY; iy += 1) {
        const sy = Math.round(originY + iy * scale) + 0.5 / dpr;
        ctx.moveTo(Math.max(0, originX), sy);
        ctx.lineTo(Math.min(size.width, originX + width), sy);
      }
      ctx.stroke();
      ctx.restore();
    }

    // Protection masks, drawn in source coordinates scaled to the display buffer.
    const drawPolygon = (
      points: Array<[number, number]>,
      fill: string,
      stroke: string,
      dashed: boolean,
    ): void => {
      if (points.length < 2) return;
      ctx.save();
      ctx.beginPath();
      points.forEach(([px, py], index) => {
        const sx = originX + px * maskScale * scale;
        const sy = originY + py * maskScale * scale;
        if (index === 0) ctx.moveTo(sx, sy);
        else ctx.lineTo(sx, sy);
      });
      ctx.closePath();
      ctx.fillStyle = fill;
      ctx.fill();
      ctx.lineWidth = 1.5;
      if (dashed) ctx.setLineDash([4, 3]);
      ctx.strokeStyle = stroke;
      ctx.stroke();
      ctx.restore();
    };

    for (const region of masks) {
      if (!region.enabled) continue;
      drawPolygon(region.points, "rgba(22,104,168,0.18)", "rgba(22,104,168,0.9)", false);
    }
    if (maskDraft.length > 0) {
      drawPolygon(maskDraft, "rgba(138,83,0,0.15)", "rgba(138,83,0,0.9)", true);
    }
  }, [
    size,
    dpr,
    transform,
    mode,
    before,
    after,
    difference,
    split,
    showingBefore,
    showPixelGrid,
    loupeAt,
    loupeZoom,
    image,
    masks,
    maskDraft,
    maskScale,
  ]);

  // --- pointer interaction ------------------------------------------------
  const backdrop = alphaBackgroundCss(alphaBackground);

  return (
    <div
      ref={containerRef}
      className={cn("relative h-full w-full overflow-hidden", backdrop.className)}
      style={backdrop.style}
    >
      <canvas
        ref={canvasRef}
        className={cn(
          "absolute inset-0 h-full w-full touch-none",
          dragRef.current?.kind === "pan"
            ? "cursor-grabbing"
            : mode === "split"
              ? "cursor-ew-resize"
              : "cursor-grab",
        )}
        role="img"
        aria-label={`Comparison view: ${labels.before} on the left, ${labels.after} on the right. Use the arrow keys to pan, plus and minus to zoom, and the bracket keys to move the split.`}
        onPointerDown={(event) => {
          const rect = event.currentTarget.getBoundingClientRect();
          const localX = event.clientX - rect.left;
          const localY = event.clientY - rect.top;
          if (onMaskPoint) {
            const point = toImagePoint(transform, localX, localY);
            if (inBounds(image, point.x, point.y)) {
              onMaskPoint([Math.round(point.x / maskScale), Math.round(point.y / maskScale)]);
              return;
            }
          }
          const nearSeam = mode === "split" && Math.abs(localX - size.width * split) < 12;
          dragRef.current = {
            pointerId: event.pointerId,
            lastX: event.clientX,
            lastY: event.clientY,
            kind: nearSeam ? "split" : "pan",
          };
          event.currentTarget.setPointerCapture(event.pointerId);
        }}
        onPointerMove={(event) => {
          const rect = event.currentTarget.getBoundingClientRect();
          const localX = event.clientX - rect.left;
          const localY = event.clientY - rect.top;
          const point = toImagePoint(transform, localX, localY);
          const inside = inBounds(image, point.x, point.y);
          onHover(inside ? { x: Math.floor(point.x), y: Math.floor(point.y) } : null);
          if (mode === "loupe") setLoupeAt(inside ? { x: point.x, y: point.y } : null);

          const drag = dragRef.current;
          if (!drag || drag.pointerId !== event.pointerId) return;
          if (drag.kind === "split") {
            setSplit(localX / Math.max(1, size.width));
          } else {
            setPan(panX + (event.clientX - drag.lastX), panY + (event.clientY - drag.lastY));
          }
          drag.lastX = event.clientX;
          drag.lastY = event.clientY;
        }}
        onPointerUp={(event) => {
          if (dragRef.current?.pointerId === event.pointerId) {
            event.currentTarget.releasePointerCapture(event.pointerId);
            dragRef.current = null;
          }
        }}
        onPointerLeave={() => {
          onHover(null);
          if (mode === "loupe") setLoupeAt(null);
        }}
        onWheel={(event) => {
          if (!event.ctrlKey && !event.metaKey) return;
          event.preventDefault();
          const factor = event.deltaY < 0 ? 1.15 : 1 / 1.15;
          const next = Math.min(32, Math.max(0.02, transform.scale * factor));
          setZoom(next);
        }}
      />
      {mode === "side_by_side" ? (
        <>
          <span className="pointer-events-none absolute bottom-0 left-0 bg-panel/90 px-2 py-0.5 text-2xs font-semibold text-fg">
            {labels.before}
          </span>
          <span className="pointer-events-none absolute right-0 bottom-0 bg-panel/90 px-2 py-0.5 text-2xs font-semibold text-fg">
            {labels.after}
          </span>
        </>
      ) : null}
      {mode === "toggle" ? (
        <span className="pointer-events-none absolute bottom-0 left-0 bg-panel/90 px-2 py-0.5 text-2xs font-semibold text-fg">
          Showing: {showingBefore ? labels.before : labels.after} — press Space to swap
        </span>
      ) : null}
      {mode === "loupe" ? (
        <span className="pointer-events-none absolute bottom-0 left-0 bg-panel/90 px-2 py-0.5 text-2xs font-semibold text-fg">
          Loupe shows {labels.before} at {loupeZoom}× over {labels.after}
        </span>
      ) : null}
    </div>
  );
}
