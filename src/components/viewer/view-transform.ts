/**
 * The viewer's coordinate model, kept out of the component so it can be reasoned about
 * and tested independently.
 *
 * Zoom is expressed relative to the *display buffer* the backend delivered: 100% means
 * one display-buffer pixel per CSS pixel. The canvas backing store is multiplied by
 * `devicePixelRatio` so that mapping stays crisp on high-DPI screens. When the preview is
 * an approximate reduced-resolution encode, the display buffer is smaller than the source
 * and the viewer says so — the zoom percentage is never presented as a source-pixel ratio
 * without that qualification.
 */

export type Viewport = { width: number; height: number };
export type ImageSize = { width: number; height: number };

export type ViewTransform = {
  /** CSS pixels per display-buffer pixel. */
  scale: number;
  /** Top-left of the image in CSS pixels, relative to the viewport. */
  originX: number;
  originY: number;
  /** Drawn size in CSS pixels. */
  width: number;
  height: number;
};

/** Scale at which the whole image fits inside the viewport with a small margin. */
export function fitScale(viewport: Viewport, image: ImageSize, margin = 8): number {
  if (image.width <= 0 || image.height <= 0) return 1;
  const usableW = Math.max(1, viewport.width - margin * 2);
  const usableH = Math.max(1, viewport.height - margin * 2);
  return Math.min(usableW / image.width, usableH / image.height);
}

export function computeTransform(
  viewport: Viewport,
  image: ImageSize,
  zoom: number | "fit",
  panX: number,
  panY: number,
): ViewTransform {
  const scale = zoom === "fit" ? fitScale(viewport, image) : zoom;
  const width = image.width * scale;
  const height = image.height * scale;
  return {
    scale,
    width,
    height,
    originX: (viewport.width - width) / 2 + panX,
    originY: (viewport.height - height) / 2 + panY,
  };
}

/** Viewport CSS point → display-buffer pixel (may fall outside the image). */
export function toImagePoint(transform: ViewTransform, x: number, y: number): { x: number; y: number } {
  return { x: (x - transform.originX) / transform.scale, y: (y - transform.originY) / transform.scale };
}

/** Display-buffer pixel → viewport CSS point. */
export function toViewportPoint(transform: ViewTransform, x: number, y: number): { x: number; y: number } {
  return { x: transform.originX + x * transform.scale, y: transform.originY + y * transform.scale };
}

/** Whether an image point is inside the image bounds. */
export function inBounds(image: ImageSize, x: number, y: number): boolean {
  return x >= 0 && y >= 0 && x < image.width && y < image.height;
}
