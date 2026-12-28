/**
 * Histogram worker.
 *
 * Computes per-channel and luma histograms from a *display-referred* sRGB 8-bit buffer.
 * The result is labelled display-referred by the caller because that is what it is: the
 * numbers describe the preview the user is looking at, not the source-referred samples.
 * Off the main thread so a 4000 × 3000 buffer does not stall interaction.
 */

export type HistogramRequest = {
  requestId: number;
  /** RGBA display buffer, transferred (not copied). */
  pixels: ArrayBuffer;
  width: number;
  height: number;
  channels: number;
  stride: number;
};

export type HistogramData = {
  requestId: number;
  /** 256 bins per channel. */
  red: Uint32Array;
  green: Uint32Array;
  blue: Uint32Array;
  luma: Uint32Array;
  /** Pixels at 0 and at 255 per channel, for the clipping indicators. */
  clippedLow: [number, number, number];
  clippedHigh: [number, number, number];
  /** Total pixels examined. */
  pixelCount: number;
  /** Pixels skipped because they were fully transparent. */
  transparentCount: number;
};

/** Rec. 709 luma from sRGB-encoded values, matching what the display shows. */
export function computeHistogram(request: HistogramRequest): HistogramData {
  const { pixels, width, height, channels, stride } = request;
  const view = new Uint8Array(pixels);
  const red = new Uint32Array(256);
  const green = new Uint32Array(256);
  const blue = new Uint32Array(256);
  const luma = new Uint32Array(256);
  const clippedLow: [number, number, number] = [0, 0, 0];
  const clippedHigh: [number, number, number] = [0, 0, 0];
  let pixelCount = 0;
  let transparentCount = 0;

  for (let y = 0; y < height; y += 1) {
    const row = y * stride;
    for (let x = 0; x < width; x += 1) {
      const i = row + x * channels;
      const a = channels >= 4 ? (view[i + 3] ?? 255) : 255;
      if (a === 0) {
        transparentCount += 1;
        continue;
      }
      const r = view[i] ?? 0;
      const g = channels >= 3 ? (view[i + 1] ?? r) : r;
      const b = channels >= 3 ? (view[i + 2] ?? r) : r;
      red[r] = (red[r] ?? 0) + 1;
      green[g] = (green[g] ?? 0) + 1;
      blue[b] = (blue[b] ?? 0) + 1;
      const l = Math.round(0.2126 * r + 0.7152 * g + 0.0722 * b);
      luma[l] = (luma[l] ?? 0) + 1;
      if (r === 0) clippedLow[0] += 1;
      if (g === 0) clippedLow[1] += 1;
      if (b === 0) clippedLow[2] += 1;
      if (r === 255) clippedHigh[0] += 1;
      if (g === 255) clippedHigh[1] += 1;
      if (b === 255) clippedHigh[2] += 1;
      pixelCount += 1;
    }
  }

  return {
    requestId: request.requestId,
    red,
    green,
    blue,
    luma,
    clippedLow,
    clippedHigh,
    pixelCount,
    transparentCount,
  };
}

// Worker entry point. Guarded so this module can also be imported directly by the
// main-thread fallback and by tests.
type WorkerScope = {
  importScripts?: unknown;
  onmessage: ((event: MessageEvent<HistogramRequest>) => void) | null;
  postMessage: (message: unknown, transfer: Transferable[]) => void;
};

const scope: WorkerScope | undefined =
  typeof self === "undefined" ? undefined : (self as unknown as WorkerScope);

if (scope && typeof scope.importScripts === "function") {
  scope.onmessage = (event: MessageEvent<HistogramRequest>): void => {
    const data = computeHistogram(event.data);
    scope.postMessage(data, [
      data.red.buffer as ArrayBuffer,
      data.green.buffer as ArrayBuffer,
      data.blue.buffer as ArrayBuffer,
      data.luma.buffer as ArrayBuffer,
    ]);
  };
}
