/**
 * Synthetic images for the FakeIpc test double.
 *
 * These are procedurally generated RGBA blocks — not compressed anything. They exist so
 * the viewer, histogram, inspector and difference views have real pixel data to render
 * during `pnpm dev` in a browser and in component tests. Nothing here compresses an
 * image and no byte count derived from them describes a real encoder.
 */
import type { PixelBufferDesc } from "../../bindings/preview";
import type { ArtifactResolver } from "../artifacts";

export type SyntheticKind = "photo" | "graphic" | "transparency" | "gradient16";

/** Deterministic value noise so repeated runs look identical. */
function hash2(x: number, y: number, seed: number): number {
  let h = x * 374761393 + y * 668265263 + seed * 2246822519;
  h = (h ^ (h >>> 13)) * 1274126177;
  return ((h ^ (h >>> 16)) >>> 0) / 4294967295;
}

function smoothNoise(x: number, y: number, scale: number, seed: number): number {
  const fx = x / scale;
  const fy = y / scale;
  const x0 = Math.floor(fx);
  const y0 = Math.floor(fy);
  const tx = fx - x0;
  const ty = fy - y0;
  const ease = (t: number): number => t * t * (3 - 2 * t);
  const a = hash2(x0, y0, seed);
  const b = hash2(x0 + 1, y0, seed);
  const c = hash2(x0, y0 + 1, seed);
  const d = hash2(x0 + 1, y0 + 1, seed);
  const ex = ease(tx);
  const ey = ease(ty);
  return (a * (1 - ex) + b * ex) * (1 - ey) + (c * (1 - ex) + d * ex) * ey;
}

/**
 * Render one synthetic RGBA image.
 *
 * `degrade` simulates the *appearance* of block-transform loss (8×8 mean shift plus
 * chroma flattening) purely so the compare views and difference maps have a visible
 * difference to render. It is a drawing routine, not a codec.
 */
export function renderSynthetic(
  kind: SyntheticKind,
  width: number,
  height: number,
  degrade = 0,
): Uint8ClampedArray {
  const out = new Uint8ClampedArray(width * height * 4);
  const put = (x: number, y: number, r: number, g: number, b: number, a: number): void => {
    const i = (y * width + x) * 4;
    out[i] = r;
    out[i + 1] = g;
    out[i + 2] = b;
    out[i + 3] = a;
  };

  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const u = x / (width - 1);
      const v = y / (height - 1);
      switch (kind) {
        case "photo": {
          // Sky-to-ground gradient with cloud noise, a hard horizon and a colour target.
          const horizon = 0.55 + 0.05 * Math.sin(u * 6.2831);
          if (v < horizon) {
            const cloud = smoothNoise(x, y, 90, 7) * 0.6 + smoothNoise(x, y, 26, 11) * 0.4;
            const t = v / horizon;
            put(x, y, 70 + 120 * t + cloud * 90, 120 + 90 * t + cloud * 80, 200 - 40 * t + cloud * 45, 255);
          } else {
            const t = (v - horizon) / (1 - horizon);
            const grain = smoothNoise(x, y, 7, 3) * 40 - 20;
            put(x, y, 60 + 70 * t + grain, 80 + 55 * t + grain, 40 + 30 * t + grain * 0.6, 255);
          }
          // 6 × 2 colour patch grid, bottom-left.
          const gx = Math.floor(((x - 20) / (width * 0.42)) * 6);
          const gy = Math.floor(((y - height * 0.68) / (height * 0.24)) * 2);
          if (gx >= 0 && gx < 6 && gy >= 0 && gy < 2 && x > 20 && y > height * 0.68) {
            const patches = [
              [220, 40, 40],
              [40, 200, 90],
              [40, 90, 220],
              [235, 220, 40],
              [235, 235, 235],
              [20, 20, 20],
              [200, 120, 60],
              [120, 60, 200],
              [60, 200, 200],
              [180, 180, 180],
              [110, 110, 110],
              [50, 50, 50],
            ];
            const p = patches[gy * 6 + gx] ?? [128, 128, 128];
            put(x, y, p[0] ?? 128, p[1] ?? 128, p[2] ?? 128, 255);
          }
          break;
        }
        case "graphic": {
          // Flat panels, hairlines and text-like bars: the content codecs handle worst.
          const panel = Math.floor(u * 4) + Math.floor(v * 3) * 4;
          const base = [
            [246, 247, 249],
            [22, 27, 34],
            [15, 92, 140],
            [246, 247, 249],
            [22, 27, 34],
            [246, 247, 249],
            [222, 228, 234],
            [15, 92, 140],
            [246, 247, 249],
            [22, 27, 34],
            [246, 247, 249],
            [222, 228, 234],
          ][panel] ?? [200, 200, 200];
          let [r, g, b] = [base[0] ?? 200, base[1] ?? 200, base[2] ?? 200];
          if (y % 24 < 3 && x % 160 > 12 && x % 160 < 140) {
            // "text" bars
            r = 255 - r;
            g = 255 - g;
            b = 255 - b;
          }
          if (x % 64 === 0 || y % 64 === 0) {
            r = 128;
            g = 132;
            b = 140;
          }
          put(x, y, r, g, b, 255);
          break;
        }
        case "transparency": {
          const cx = u - 0.5;
          const cy = v - 0.5;
          const d = Math.sqrt(cx * cx + cy * cy) * 2;
          const alpha = Math.max(0, Math.min(1, 1.15 - d * 1.15));
          // Fully transparent pixels deliberately carry non-neutral RGB so the
          // "preserve RGB under transparency" controls have something to demonstrate.
          const r = alpha > 0 ? 40 + 200 * u : 255;
          const g = alpha > 0 ? 200 - 120 * v : 0;
          const b = alpha > 0 ? 120 + 100 * v : 255;
          put(x, y, r, g, b, Math.round(alpha * 255));
          break;
        }
        case "gradient16": {
          // Smooth wide-range ramp: shows banding and clipping in the histogram.
          const value = Math.min(1, Math.max(0, u * 1.08 - 0.04));
          put(x, y, value * 255, value * 255 * (0.4 + 0.6 * v), value * 255 * (1 - 0.5 * v), 255);
          break;
        }
      }
    }
  }

  if (degrade > 0) {
    applyBlockDegradation(out, width, height, degrade);
  }
  return out;
}

/**
 * Shift each 8×8 block toward its mean and flatten chroma, in proportion to `amount`.
 * This mimics what block-transform loss *looks like* so the compare and difference views
 * are exercised. It is not a DCT and produces no file.
 */
function applyBlockDegradation(px: Uint8ClampedArray, width: number, height: number, amount: number): void {
  const a = Math.min(1, Math.max(0, amount));
  for (let by = 0; by < height; by += 8) {
    for (let bx = 0; bx < width; bx += 8) {
      let sr = 0;
      let sg = 0;
      let sb = 0;
      let n = 0;
      for (let y = by; y < Math.min(by + 8, height); y += 1) {
        for (let x = bx; x < Math.min(bx + 8, width); x += 1) {
          const i = (y * width + x) * 4;
          sr += px[i] ?? 0;
          sg += px[i + 1] ?? 0;
          sb += px[i + 2] ?? 0;
          n += 1;
        }
      }
      if (n === 0) continue;
      const mr = sr / n;
      const mg = sg / n;
      const mb = sb / n;
      for (let y = by; y < Math.min(by + 8, height); y += 1) {
        for (let x = bx; x < Math.min(bx + 8, width); x += 1) {
          const i = (y * width + x) * 4;
          const r = px[i] ?? 0;
          const g = px[i + 1] ?? 0;
          const b = px[i + 2] ?? 0;
          px[i] = r + (mr - r) * a * 0.7;
          px[i + 1] = g + (mg - g) * a * 0.55;
          px[i + 2] = b + (mb - b) * a * 0.8;
        }
      }
    }
  }
}

/** False-colour absolute difference between two RGBA blocks, for the demo difference map. */
export function differenceMap(
  a: Uint8ClampedArray,
  b: Uint8ClampedArray,
  width: number,
  height: number,
): { pixels: Uint8ClampedArray; max: number } {
  const out = new Uint8ClampedArray(width * height * 4);
  let max = 0;
  for (let i = 0; i < width * height; i += 1) {
    const o = i * 4;
    const d = Math.max(
      Math.abs((a[o] ?? 0) - (b[o] ?? 0)),
      Math.abs((a[o + 1] ?? 0) - (b[o + 1] ?? 0)),
      Math.abs((a[o + 2] ?? 0) - (b[o + 2] ?? 0)),
    );
    if (d > max) max = d;
    // viridis-like ramp so the legend is meaningful
    const t = Math.min(1, d / 48);
    out[o] = 40 + t * 215;
    out[o + 1] = 20 + t * 180 * (1 - 0.3 * t);
    out[o + 2] = 110 - t * 80;
    out[o + 3] = 255;
  }
  return { pixels: out, max };
}

/**
 * Build an `ImageData` from an RGBA block. The copy exists because `ImageData` requires a
 * buffer backed by an `ArrayBuffer` (not a `SharedArrayBuffer`), which the type system
 * cannot prove for an arbitrary view.
 */
export function toImageData(pixels: Uint8ClampedArray, width: number, height: number): ImageData {
  const buffer = new ArrayBuffer(pixels.byteLength);
  const view = new Uint8ClampedArray(buffer);
  view.set(pixels);
  return new ImageData(view, width, height);
}

/** 1×1 fully transparent PNG, used where no canvas exists (jsdom) to draw a thumbnail. */
export const BLANK_PNG_DATA_URL =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

/**
 * Encode an RGBA block as a data URL for the fake `thumbnail` command, which the real
 * backend answers with a PNG artifact URL. Falls back to a blank PNG when the runtime has
 * no canvas (jsdom), so tests still exercise the `<img>` path without pretending to have
 * produced an image.
 */
export function toThumbnailDataUrl(pixels: Uint8ClampedArray, width: number, height: number): string {
  try {
    if (typeof document === "undefined") return BLANK_PNG_DATA_URL;
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (!ctx) return BLANK_PNG_DATA_URL;
    ctx.putImageData(toImageData(pixels, width, height), 0, 0);
    return canvas.toDataURL("image/png");
  } catch {
    return BLANK_PNG_DATA_URL;
  }
}

/**
 * In-memory artifact store for the test double. Handles are opaque strings just like the
 * real backend's, and the resolver serves the raw RGBA block rather than a PNG — see
 * `ArtifactResolver.displayEncoding`.
 */
export class FakeArtifactStore implements ArtifactResolver {
  readonly displayEncoding = "raw" as const;
  private readonly buffers = new Map<string, ArrayBuffer>();
  private counter = 0;

  /** Register an RGBA block and return its descriptor. */
  put(pixels: Uint8ClampedArray, width: number, height: number, interpretation: string): PixelBufferDesc {
    this.counter += 1;
    const handle = `fake-${String(this.counter).padStart(6, "0")}`;
    const copy = new ArrayBuffer(pixels.length);
    new Uint8Array(copy).set(pixels);
    this.buffers.set(handle, copy);
    return {
      handle,
      width,
      height,
      channels: 4,
      format: "u8",
      stride: width * 4,
      premultiplied: false,
      interpretation,
    };
  }

  url(handle: string): string {
    return `do-artifact://fake/${handle}`;
  }

  bytes(handle: string): Promise<ArrayBuffer> {
    const found = this.buffers.get(handle);
    if (!found) return Promise.reject(new Error(`FakeIpc: no artifact ${handle}`));
    return Promise.resolve(found);
  }

  async bitmap(handle: string): Promise<ImageBitmap> {
    if (typeof createImageBitmap !== "function") {
      throw new Error("FakeIpc: createImageBitmap is unavailable in this runtime.");
    }
    const raw = await this.bytes(handle);
    return createImageBitmap(toImageData(new Uint8ClampedArray(raw), 1, raw.byteLength / 4));
  }

  size(): number {
    return this.buffers.size;
  }
}
