/**
 * `do-artifact://` resolver.
 *
 * ADR 0003 §4: workers write raw sample buffers and encoded artifacts into a per-session
 * scratch directory; the main process maps them to opaque handles served through the
 * `do-artifact://` custom URI scheme. No base64 pixel buffers in JSON.
 *
 * Agreed shape (see docs/dev/handoffs.md → "D — frontend"):
 *
 *   do-artifact://<handle>
 *     · display buffers (`PixelBufferDesc.interpretation === "srgb8-display"`) are served
 *       as PNG with `Content-Type: image/png`; the UI decodes them with
 *       `createImageBitmap` and draws them directly.
 *     · every other buffer (source-referred samples, u16/f32) is served as the raw sample
 *       block with `Content-Type: application/octet-stream`, `Content-Length` equal to
 *       `stride * height`, and `Cache-Control: immutable`. Geometry is taken from the
 *       `PixelBufferDesc` in the command/event result, and mirrored in the
 *       `X-DO-Width` / `X-DO-Height` / `X-DO-Channels` / `X-DO-Format` / `X-DO-Stride`
 *       response headers for diagnostics.
 *
 * On Windows the scheme is reachable as `http://do-artifact.localhost/<handle>`, which is
 * what Tauri rewrites custom protocols to; `tauriArtifactResolver` picks the right form
 * from the platform at runtime.
 */
import type { PixelBufferDesc, SampleFormat } from "../bindings/preview";

export interface ArtifactResolver {
  /** Absolute URL for a handle, usable as an `<img>`/CSS source when it is a PNG. */
  url(handle: string): string;
  /** Raw bytes of a handle (for non-PNG sample buffers). */
  bytes(handle: string): Promise<ArrayBuffer>;
  /** Decoded bitmap of a PNG artifact. */
  bitmap(handle: string): Promise<ImageBitmap>;
  /**
   * How display buffers are served by this resolver: the real backend serves PNG, the
   * test double serves the raw RGBA block. The viewer branches on this instead of
   * guessing from a failed decode.
   */
  readonly displayEncoding: "png" | "raw";
}

/** True when a buffer is a display-referred sRGB 8-bit buffer served as PNG. */
export function isDisplayBuffer(desc: PixelBufferDesc): boolean {
  return desc.interpretation === "srgb8-display";
}

function artifactBase(): string {
  // Tauri rewrites custom schemes to `http://<scheme>.localhost/` on Windows and Android.
  const isWindows =
    typeof navigator !== "undefined" &&
    /win/i.test(navigator.userAgent ?? "") &&
    !/mac/i.test(navigator.userAgent ?? "");
  return isWindows ? "http://do-artifact.localhost/" : "do-artifact://localhost/";
}

/** Resolver for the real backend. */
export const tauriArtifactResolver: ArtifactResolver = {
  displayEncoding: "png",
  url(handle) {
    return `${artifactBase()}${encodeURIComponent(handle)}`;
  },
  async bytes(handle) {
    const response = await fetch(tauriArtifactResolver.url(handle));
    if (!response.ok) {
      throw new Error(`Artifact ${handle} could not be read (HTTP ${String(response.status)}).`);
    }
    return response.arrayBuffer();
  },
  async bitmap(handle) {
    const response = await fetch(tauriArtifactResolver.url(handle));
    if (!response.ok) {
      throw new Error(`Artifact ${handle} could not be read (HTTP ${String(response.status)}).`);
    }
    return createImageBitmap(await response.blob());
  },
};

const BYTES_PER_SAMPLE: Record<SampleFormat, number> = { u8: 1, u16: 2, f32: 4 };

/** A decoded display source ready to be drawn by either canvas path. */
export type DisplaySource =
  | { kind: "bitmap"; bitmap: ImageBitmap; width: number; height: number }
  | { kind: "image-data"; data: ImageData; width: number; height: number };

/** True when the environment can decode encoded images off the main thread. */
export function canDecodeBitmaps(): boolean {
  return typeof createImageBitmap === "function";
}

/**
 * Load a display-referred buffer through whichever route the resolver serves.
 * PNG artifacts need `createImageBitmap`; raw artifacts are converted to `ImageData`
 * so the main-thread canvas fallback works with no image decoder at all.
 */
export async function loadDisplaySource(
  resolver: ArtifactResolver,
  desc: PixelBufferDesc,
): Promise<DisplaySource> {
  if (resolver.displayEncoding === "png") {
    if (!canDecodeBitmaps()) {
      throw new Error("This runtime cannot decode encoded images (createImageBitmap is unavailable).");
    }
    const bitmap = await resolver.bitmap(desc.handle);
    return { kind: "bitmap", bitmap, width: bitmap.width, height: bitmap.height };
  }
  const data = pixelBufferToImageData(desc, await resolver.bytes(desc.handle));
  return { kind: "image-data", data, width: desc.width, height: desc.height };
}

/** Release whatever the display source holds. */
export function releaseDisplaySource(source: DisplaySource | null): void {
  if (source?.kind === "bitmap") source.bitmap.close();
}

/** Bytes each row of a buffer occupies according to its descriptor. */
export function expectedByteLength(desc: PixelBufferDesc): number {
  return desc.stride * desc.height;
}

/**
 * Convert a raw sample buffer into `ImageData` for the main-thread canvas path.
 *
 * u16 samples are shifted down by 8 and f32 samples are scaled from 0–1; both are
 * display conversions only, so every caller must label the result display-referred.
 * Premultiplied buffers are un-premultiplied first, because `ImageData` is straight.
 */
export function pixelBufferToImageData(desc: PixelBufferDesc, raw: ArrayBuffer): ImageData {
  const { width, height, channels, stride, format } = desc;
  const bps = BYTES_PER_SAMPLE[format];
  const needed = expectedByteLength(desc);
  if (raw.byteLength < needed) {
    throw new Error(
      `Artifact ${desc.handle} is ${String(raw.byteLength)} bytes but the descriptor needs ${String(needed)}.`,
    );
  }
  const out = new Uint8ClampedArray(width * height * 4);
  const view =
    format === "u8"
      ? new Uint8Array(raw)
      : format === "u16"
        ? new Uint16Array(raw, 0, Math.floor(raw.byteLength / 2))
        : new Float32Array(raw, 0, Math.floor(raw.byteLength / 4));
  const toByte = (v: number): number =>
    format === "u8" ? v : format === "u16" ? v >> 8 : Math.round(Math.min(1, Math.max(0, v)) * 255);

  for (let y = 0; y < height; y += 1) {
    const rowStart = (y * stride) / bps;
    for (let x = 0; x < width; x += 1) {
      const src = rowStart + x * channels;
      const dst = (y * width + x) * 4;
      const c0 = toByte(view[src] ?? 0);
      if (channels === 1) {
        out[dst] = c0;
        out[dst + 1] = c0;
        out[dst + 2] = c0;
        out[dst + 3] = 255;
      } else if (channels === 2) {
        const a = toByte(view[src + 1] ?? 0);
        out[dst] = c0;
        out[dst + 1] = c0;
        out[dst + 2] = c0;
        out[dst + 3] = a;
      } else {
        const c1 = toByte(view[src + 1] ?? 0);
        const c2 = toByte(view[src + 2] ?? 0);
        const a = channels >= 4 ? toByte(view[src + 3] ?? 0) : 255;
        if (desc.premultiplied && a > 0 && a < 255) {
          const s = 255 / a;
          out[dst] = Math.min(255, c0 * s);
          out[dst + 1] = Math.min(255, c1 * s);
          out[dst + 2] = Math.min(255, c2 * s);
        } else {
          out[dst] = c0;
          out[dst + 1] = c1;
          out[dst + 2] = c2;
        }
        out[dst + 3] = a;
      }
    }
  }
  return new ImageData(out, width, height);
}

/** Raw sample values at a pixel, in the buffer's own units (no display conversion). */
export function readRawSamples(
  desc: PixelBufferDesc,
  raw: ArrayBuffer,
  x: number,
  y: number,
): number[] | null {
  if (x < 0 || y < 0 || x >= desc.width || y >= desc.height) return null;
  const bps = BYTES_PER_SAMPLE[desc.format];
  const view =
    desc.format === "u8"
      ? new Uint8Array(raw)
      : desc.format === "u16"
        ? new Uint16Array(raw, 0, Math.floor(raw.byteLength / 2))
        : new Float32Array(raw, 0, Math.floor(raw.byteLength / 4));
  const base = (y * desc.stride) / bps + x * desc.channels;
  const out: number[] = [];
  for (let c = 0; c < desc.channels; c += 1) out.push(view[base + c] ?? 0);
  return out;
}

/** Maximum representable sample value, for labelling inspector readouts. */
export function sampleMax(format: SampleFormat): number | null {
  switch (format) {
    case "u8":
      return 255;
    case "u16":
      return 65535;
    case "f32":
      return null;
  }
}

/** Human label for a sample format, used beside inspector values. */
export function sampleFormatLabel(format: SampleFormat): string {
  switch (format) {
    case "u8":
      return "8-bit integer";
    case "u16":
      return "16-bit integer";
    case "f32":
      return "32-bit float";
  }
}
