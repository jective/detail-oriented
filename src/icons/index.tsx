/**
 * Original icons for concepts Lucide does not cover, plus the application wordmark.
 *
 * All are inline SVG components on a 24 × 24 grid with a 1.6 stroke, drawn in
 * `currentColor` so they inherit theme and state colour. Each is decorative by default
 * (`aria-hidden`); the accessible name lives on the control that contains it.
 */
import type { SVGProps } from "react";

export type IconProps = Omit<SVGProps<SVGSVGElement>, "children"> & { size?: number };

function Svg({ size = 16, ...props }: IconProps): React.ReactElement {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.6}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
      {...props}
    />
  );
}

/** Split comparison: one frame divided by a draggable seam. */
export function IconSplitCompare(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M12 2.5v19" />
      <path d="M9.5 10.5 7 12l2.5 1.5" />
      <path d="M14.5 10.5 17 12l-2.5 1.5" />
    </Svg>
  );
}

/** Side-by-side comparison: two independent frames. */
export function IconSideBySide(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="2.5" y="5" width="8.5" height="14" rx="1.5" />
      <rect x="13" y="5" width="8.5" height="14" rx="1.5" />
    </Svg>
  );
}

/** Before/after toggle: two stacked frames swapping places. */
export function IconBeforeAfter(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="3" y="3" width="13" height="13" rx="1.5" />
      <path d="M8 21h11a2 2 0 0 0 2-2V8" />
      <path d="m18 5 3 3-3 3" />
    </Svg>
  );
}

/** Loupe: a magnifier over a pixel grid. */
export function IconLoupe(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <circle cx="10.5" cy="10.5" r="6.5" />
      <path d="M15.5 15.5 21 21" />
      <path d="M7.5 10.5h6M10.5 7.5v6" />
    </Svg>
  );
}

/** Difference map: two overlapping frames with a hatched intersection. */
export function IconDifferenceMap(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="3" y="3" width="13" height="13" rx="1.5" />
      <rect x="8" y="8" width="13" height="13" rx="1.5" />
      <path d="M8 13h8M8 16h8M11 8v8M14 8v8" strokeWidth={0.9} />
    </Svg>
  );
}

/** Pixel grid: discrete sample cells. */
export function IconPixelGrid(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="3" y="3" width="18" height="18" rx="1.5" />
      <path d="M9 3v18M15 3v18M3 9h18M3 15h18" strokeWidth={1} />
    </Svg>
  );
}

/** Alpha checkerboard background. */
export function IconCheckerboard(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="3" y="3" width="18" height="18" rx="1.5" />
      <path
        d="M3 3h6v6H3zM15 3h6v6h-6zM9 9h6v6H9zM3 15h6v6H3zM15 15h6v6h-6z"
        fill="currentColor"
        stroke="none"
        opacity="0.5"
      />
    </Svg>
  );
}

/** Chroma subsampling: full luma grid, sparse chroma samples. */
export function IconChroma(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="3" y="3" width="18" height="18" rx="1.5" />
      <path d="M3 9h18M3 15h18M9 3v18M15 3v18" strokeWidth={0.8} />
      <circle cx="6" cy="6" r="1.4" fill="currentColor" stroke="none" />
      <circle cx="18" cy="6" r="1.4" fill="currentColor" stroke="none" />
      <circle cx="6" cy="18" r="1.4" fill="currentColor" stroke="none" />
      <circle cx="18" cy="18" r="1.4" fill="currentColor" stroke="none" />
    </Svg>
  );
}

/** Alpha channel: a solid shape fading to transparent. */
export function IconAlpha(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <path d="M4 19c2.5-9 4.5-14 6.5-14S15 10 17.5 19" />
      <path d="M7.5 13.5h8" />
      <path d="M20 5v14" strokeWidth={0.9} opacity="0.55" />
    </Svg>
  );
}

/** Density (dots per inch): a ruler measuring a sample run. */
export function IconDensity(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <path d="M3 15h18" />
      <path d="M4.5 15v3M9 15v4M13.5 15v3M18 15v4" />
      <circle cx="6" cy="8" r="1.1" fill="currentColor" stroke="none" />
      <circle cx="10.5" cy="8" r="1.1" fill="currentColor" stroke="none" />
      <circle cx="15" cy="8" r="1.1" fill="currentColor" stroke="none" />
      <circle cx="19.5" cy="8" r="1.1" fill="currentColor" stroke="none" />
    </Svg>
  );
}

/** Resampling kernel: a filter response curve over sample positions. */
export function IconKernel(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <path d="M2.5 17c2 0 2.6-3 4-3s1.4-8 5.5-8 4.1 8 5.5 8 2 3 4 3" />
      <path d="M2.5 20.5h19" strokeWidth={0.9} />
      <path d="M7 20.5v-1.5M12 20.5v-1.5M17 20.5v-1.5" strokeWidth={0.9} />
    </Svg>
  );
}

/** Histogram: tonal distribution. */
export function IconHistogram(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <path d="M3 20h18" />
      <path d="M5.5 20v-4M8.5 20v-8M11.5 20v-12M14.5 20v-7M17.5 20v-3" />
    </Svg>
  );
}

/** Rectangular protection mask. */
export function IconMaskRectangle(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="3" y="3" width="18" height="18" rx="1.5" strokeDasharray="1 2.5" strokeWidth={1.2} />
      <rect x="7" y="8" width="10" height="8" rx="1" />
    </Svg>
  );
}

/** Polygonal protection mask. */
export function IconMaskPolygon(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="3" y="3" width="18" height="18" rx="1.5" strokeDasharray="1 2.5" strokeWidth={1.2} />
      <path d="M7 15 9.5 7.5l6 1L17 16z" />
      <circle cx="7" cy="15" r="1.1" fill="currentColor" stroke="none" />
      <circle cx="9.5" cy="7.5" r="1.1" fill="currentColor" stroke="none" />
      <circle cx="15.5" cy="8.5" r="1.1" fill="currentColor" stroke="none" />
      <circle cx="17" cy="16" r="1.1" fill="currentColor" stroke="none" />
    </Svg>
  );
}

/** Exact export preview: a sealed artifact. */
export function IconExactPreview(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="m7.5 12 3 3 6-6" />
    </Svg>
  );
}

/** Approximate preview: a frame with an approximation mark. */
export function IconApproximatePreview(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="3" y="4" width="18" height="16" rx="2" strokeDasharray="3 2.2" />
      <path d="M7.5 13.5c1.5-2 3-2 4.5 0s3 2 4.5 0" />
      <path d="M7.5 10c1.5-2 3-2 4.5 0s3 2 4.5 0" />
    </Svg>
  );
}

/** Loss contract: a lock over a sample grid. */
export function IconContract(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="4" y="10.5" width="16" height="10" rx="1.8" />
      <path d="M8 10.5V8a4 4 0 0 1 8 0v2.5" />
      <path d="M9 15h6" strokeWidth={1} />
    </Svg>
  );
}

/** Print size / physical dimensions. */
export function IconPrintSize(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <rect x="5" y="3" width="14" height="18" rx="1.5" />
      <path d="M8 6h8M8 9.5h8M8 13h5" strokeWidth={1} />
      <path d="M2.5 3v18M21.5 3v18" strokeWidth={0.9} opacity="0.6" />
    </Svg>
  );
}

/** Soft proof (preview-only colour simulation). */
export function IconSoftProof(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <circle cx="9" cy="10" r="5.5" />
      <circle cx="15" cy="14" r="5.5" strokeDasharray="3 2.2" />
    </Svg>
  );
}

/** "Discards information" glyph: a solid warning triangle on the hairline grid. */
export function IconDiscards(props: IconProps): React.ReactElement {
  return (
    <Svg {...props}>
      <path d="M12 4.5 21 19.5H3z" fill="currentColor" stroke="none" />
      <path d="M12 10v4.2M12 16.6v.4" stroke="var(--do-panel)" strokeWidth={1.8} />
    </Svg>
  );
}

/**
 * Application wordmark: the product name in the display serif, "Pro" set back in the muted
 * colour, with an eyebrow line beneath. Rendered as text, not as a drawn glyph, so it sets
 * in the bundled Newsreader face and scales with the header.
 */
export function Wordmark({
  compact = false,
  className,
}: {
  compact?: boolean;
  className?: string;
}): React.ReactElement {
  return (
    <span
      role="img"
      aria-label="DetailOriented Pro"
      className={className}
      style={{ display: "inline-flex", flexDirection: "column", justifyContent: "center", lineHeight: 1 }}
    >
      <span
        aria-hidden="true"
        className="do-display"
        style={{ fontSize: compact ? 20 : 26, lineHeight: 1.02, whiteSpace: "nowrap", color: "var(--do-fg)" }}
      >
        DetailOriented <span style={{ color: "var(--do-fg-muted)" }}>Pro</span>
      </span>
      {compact ? null : (
        <span
          aria-hidden="true"
          style={{
            marginTop: 3,
            fontSize: 11,
            lineHeight: 1,
            color: "var(--do-fg-subtle)",
            whiteSpace: "nowrap",
          }}
        >
          Image compression · offline
        </span>
      )}
    </span>
  );
}
