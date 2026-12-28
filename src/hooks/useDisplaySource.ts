/**
 * Loads `PixelBufferDesc` handles into drawable display sources, and caches the raw
 * sample bytes the pixel inspector reads.
 *
 * `OffscreenCanvas` is feature-detected: when present the decoded buffer is drawn once
 * into an offscreen canvas and blitted, which keeps the per-frame cost off the layout
 * path; otherwise the same drawing happens on a main-thread `<canvas>`. Both paths are
 * implemented, and `canvasPath()` reports which one is live so the viewer can say so.
 */
import { useEffect, useRef, useState } from "react";
import type { PixelBufferDesc } from "../bindings/preview";
import {
  loadDisplaySource,
  releaseDisplaySource,
  type ArtifactResolver,
  type DisplaySource,
} from "../ipc/artifacts";
import { useIpc } from "../ipc/provider";

export type CanvasPath = "offscreen" | "main-thread";

/** Whether `OffscreenCanvas` with a 2D context is available in this webview. */
export function detectCanvasPath(): CanvasPath {
  if (typeof OffscreenCanvas === "undefined") return "main-thread";
  try {
    const probe = new OffscreenCanvas(1, 1);
    return probe.getContext("2d") ? "offscreen" : "main-thread";
  } catch {
    return "main-thread";
  }
}

export type LoadState<T> =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "ready"; value: T }
  | { status: "error"; message: string };

/** Decoded display buffer for one descriptor, reloaded when the handle changes. */
export function useDisplaySource(desc: PixelBufferDesc | null | undefined): LoadState<DisplaySource> {
  const ipc = useIpc();
  const [state, setState] = useState<LoadState<DisplaySource>>({ status: "idle" });
  const currentRef = useRef<DisplaySource | null>(null);

  useEffect(() => {
    if (!desc) {
      releaseDisplaySource(currentRef.current);
      currentRef.current = null;
      setState({ status: "idle" });
      return;
    }
    let cancelled = false;
    setState({ status: "loading" });
    void loadDisplaySource(ipc.artifacts, desc)
      .then((source) => {
        if (cancelled) {
          releaseDisplaySource(source);
          return;
        }
        releaseDisplaySource(currentRef.current);
        currentRef.current = source;
        setState({ status: "ready", value: source });
      })
      .catch((cause: unknown) => {
        if (cancelled) return;
        setState({
          status: "error",
          message: cause instanceof Error ? cause.message : "The preview buffer could not be read.",
        });
      });
    return () => {
      cancelled = true;
    };
  }, [desc, ipc]);

  useEffect(
    () => () => {
      releaseDisplaySource(currentRef.current);
      currentRef.current = null;
    },
    [],
  );

  return state;
}

/** Raw bytes for a sample buffer, used by the pixel inspector's source/output readings. */
export function useSampleBytes(desc: PixelBufferDesc | null | undefined): LoadState<ArrayBuffer> {
  const ipc = useIpc();
  const [state, setState] = useState<LoadState<ArrayBuffer>>({ status: "idle" });
  useEffect(() => {
    if (!desc) {
      setState({ status: "idle" });
      return;
    }
    let cancelled = false;
    setState({ status: "loading" });
    void loadBytes(ipc.artifacts, desc.handle)
      .then((value) => {
        if (!cancelled) setState({ status: "ready", value });
      })
      .catch((cause: unknown) => {
        if (!cancelled) {
          setState({
            status: "error",
            message: cause instanceof Error ? cause.message : "The sample buffer could not be read.",
          });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [desc, ipc]);
  return state;
}

const byteCache = new Map<string, Promise<ArrayBuffer>>();
const BYTE_CACHE_LIMIT = 12;

/** Bounded cache: artifact handles are immutable, so a hit is always valid. */
function loadBytes(resolver: ArtifactResolver, handle: string): Promise<ArrayBuffer> {
  const cached = byteCache.get(handle);
  if (cached) return cached;
  const promise = resolver.bytes(handle);
  byteCache.set(handle, promise);
  if (byteCache.size > BYTE_CACHE_LIMIT) {
    const oldest = byteCache.keys().next();
    if (!oldest.done) byteCache.delete(oldest.value);
  }
  return promise;
}

/** Clear the artifact byte cache (used by tests and when a session's scratch is dropped). */
export function clearArtifactByteCache(): void {
  byteCache.clear();
}

/**
 * Readable pixels for a display source, for the inspector's "display RGB" reading.
 *
 * A raw buffer already is `ImageData`. A decoded PNG is drawn once into a staging canvas
 * and read back, which is the only way to sample a decoded bitmap; the cost is paid once
 * per preview, not per pointer move.
 */
export function useDisplayImageData(source: DisplaySource | null): ImageData | null {
  const [data, setData] = useState<ImageData | null>(null);
  useEffect(() => {
    if (!source) {
      setData(null);
      return;
    }
    if (source.kind === "image-data") {
      setData(source.data);
      return;
    }
    try {
      const { width, height } = source;
      const staging =
        typeof OffscreenCanvas === "undefined"
          ? Object.assign(document.createElement("canvas"), { width, height })
          : new OffscreenCanvas(width, height);
      const ctx = staging.getContext("2d") as
        CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D | null;
      if (!ctx) {
        setData(null);
        return;
      }
      ctx.drawImage(source.bitmap, 0, 0);
      setData(ctx.getImageData(0, 0, width, height));
    } catch {
      // A tainted or unsupported canvas leaves the display reading unavailable, which
      // the inspector states rather than guessing a value.
      setData(null);
    }
  }, [source]);
  return data;
}

/** Draw a display source into a 2D context at the given destination rectangle. */
export function drawDisplaySource(
  ctx: CanvasRenderingContext2D,
  source: DisplaySource,
  dx: number,
  dy: number,
  dw: number,
  dh: number,
  smoothing: boolean,
  scratch: { canvas: OffscreenCanvas | HTMLCanvasElement | null },
): void {
  ctx.imageSmoothingEnabled = smoothing;
  ctx.imageSmoothingQuality = "high";
  if (source.kind === "bitmap") {
    ctx.drawImage(source.bitmap, dx, dy, dw, dh);
    return;
  }
  // ImageData cannot be scaled by drawImage, so it is staged on a scratch canvas first.
  // The scratch canvas is either an OffscreenCanvas (preferred) or a detached <canvas>.
  const { width, height } = source;
  if (!scratch.canvas || scratch.canvas.width !== width || scratch.canvas.height !== height) {
    scratch.canvas =
      typeof OffscreenCanvas === "undefined"
        ? Object.assign(document.createElement("canvas"), { width, height })
        : new OffscreenCanvas(width, height);
  }
  const staged = scratch.canvas;
  const stagedCtx = staged.getContext("2d") as
    CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D | null;
  if (!stagedCtx) return;
  stagedCtx.putImageData(source.data, 0, 0);
  ctx.drawImage(staged, dx, dy, dw, dh);
}
