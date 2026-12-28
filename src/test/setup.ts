/**
 * jsdom environment shims.
 *
 * jsdom implements no layout and none of the observer APIs the app uses, so a component
 * test would otherwise fail on plumbing rather than on behaviour. Everything stubbed here
 * is a *browser* API jsdom lacks — no application behaviour is faked, and nothing here is
 * reachable from the production bundle.
 */
import "@testing-library/react";
import { afterEach, beforeEach } from "vitest";
import { cleanup } from "@testing-library/react";

type Ctor = new (...args: never[]) => unknown;

/** A no-op observer with the right shape, for code that only needs it not to throw. */
class NoopObserver {
  observe(): void {
    /* jsdom never resizes or intersects anything */
  }
  unobserve(): void {
    /* no-op */
  }
  disconnect(): void {
    /* no-op */
  }
  takeRecords(): unknown[] {
    return [];
  }
}

/**
 * A ResizeObserver that reports the element's box once, on observe.
 *
 * The virtualized queue asks the scroll element for its size through a ResizeObserver. A
 * no-op stub would report nothing, the window would be zero rows tall, and the 10,000-item
 * virtualization test would pass without ever rendering a row.
 */
class MeasuringResizeObserver {
  constructor(private readonly callback: ResizeObserverCallback) {}

  observe(target: Element): void {
    const rect = target.getBoundingClientRect();
    const entry = {
      target,
      contentRect: rect,
      borderBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
      contentBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
      devicePixelContentBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
    } as unknown as ResizeObserverEntry;
    this.callback([entry], this);
  }

  unobserve(): void {
    /* nothing changes size in jsdom */
  }

  disconnect(): void {
    /* nothing to tear down */
  }
}

const scope = globalThis as unknown as Record<string, unknown>;
scope.ResizeObserver ??= MeasuringResizeObserver as unknown as Ctor;
scope.IntersectionObserver ??= NoopObserver as unknown as Ctor;

if (typeof window !== "undefined") {
  // Radix uses pointer capture and `scrollIntoView`; jsdom implements neither.
  const proto = Element.prototype as unknown as Record<string, unknown>;
  proto.hasPointerCapture ??= () => false;
  proto.setPointerCapture ??= () => undefined;
  proto.releasePointerCapture ??= () => undefined;
  proto.scrollIntoView ??= () => undefined;

  // jsdom has no canvas implementation and logs a "Not implemented" error for every call.
  // Returning null is what jsdom does anyway; the stub only removes the noise. Every
  // canvas path in the app already handles a null context (see `prepareCanvas`).
  HTMLCanvasElement.prototype.getContext = (): null => null;

  if (typeof window.matchMedia !== "function") {
    window.matchMedia = (query: string): MediaQueryList => ({
      matches: false,
      media: query,
      onchange: null,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      addListener: () => undefined,
      removeListener: () => undefined,
      dispatchEvent: () => false,
    });
  }
}

/**
 * Give every element a non-zero box.
 *
 * `@tanstack/react-virtual` computes its window from the scroll element's measured height;
 * in jsdom that is 0, so no rows would ever be rendered and the virtualization test would
 * pass vacuously. Every element reports the same box, which is crude but enough for the
 * behaviour under test; the one place it misleads is documented in `App.test.tsx`.
 */
const viewport = { width: 1440, height: 900 };

beforeEach(() => {
  Object.defineProperty(HTMLElement.prototype, "clientHeight", {
    configurable: true,
    get(): number {
      return viewport.height;
    },
  });
  Object.defineProperty(HTMLElement.prototype, "clientWidth", {
    configurable: true,
    get(): number {
      return viewport.width;
    },
  });
  Element.prototype.getBoundingClientRect = function getBoundingClientRect(): DOMRect {
    return {
      width: viewport.width,
      height: viewport.height,
      top: 0,
      left: 0,
      right: viewport.width,
      bottom: viewport.height,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    };
  };
});

afterEach(() => {
  cleanup();
});
