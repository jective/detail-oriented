/**
 * Preview fidelity and byte-count reporting.
 *
 * Brief §8 requires the approximation state to be prominent and the byte count to be
 * shown as exact, an explicitly qualified estimate, or pending. These two components are
 * the only place the app states a preview's size, so the qualification cannot be lost.
 *
 * ## Copy budget (UI contract § 10)
 *
 * The **qualifier stays visible and the explanation moves**. `ByteCountReadout` prints
 *
 *     Output  149,554 B  Exact  −69.6 %
 *
 * as a label, a mono value and a one-word chip, with the basis note, the "this is the size
 * the export will write" guarantee and the crop-extrapolation caveat behind the ⓘ.
 *
 * `ApproximationBadge`'s four labels — "No preview", "Preview pending", "Approximate
 * preview", "Exact export preview" — are § 4 vocabulary that must appear verbatim; § 10 says
 * outright that "the badge text in § 4 is the whole badge". The four states share one quiet
 * shape and differ in weight: exact is the one ink-filled chip, approximate is outlined,
 * pending is warn-toned, and no-preview is a dashed outline in the subtle colour.
 */
import { Check, Loader2 } from "lucide-react";
import type { ByteCount } from "../../bindings/preview";
import { formatBytes, formatSavings, savingsDirection, UNKNOWN } from "../../lib/format";
import type { ApproximationBadge as BadgeState } from "../../store/preview-store";
import { Badge, Explanation, InfoAffordance, Tooltip } from "../ui/primitives";
import { cn } from "../../lib/cn";

export function ApproximationBadge({
  state,
  className,
}: {
  state: BadgeState;
  className?: string;
}): React.ReactNode {
  return (
    <Tooltip content={state.note}>
      <span
        className={cn("inline-flex", className)}
        data-testid="approximation-badge"
        data-fidelity={state.kind}
      >
        <span
          data-chip=""
          className={cn(
            "inline-flex h-6 items-center gap-1.5 rounded-[3px] px-2 text-2xs font-semibold whitespace-nowrap",
            state.kind === "exact" && "bg-accent text-accent-fg",
            state.kind === "approximate" && "border border-border-strong bg-panel text-fg",
            state.kind === "pending" && "border border-border-strong bg-panel text-fg-muted",
            state.kind === "none" && "border border-dashed border-border-strong bg-panel text-fg-muted",
          )}
        >
          {state.kind === "exact" ? (
            <Check size={12} strokeWidth={2.2} aria-hidden="true" />
          ) : state.kind === "pending" ? (
            <Loader2 size={11} className="animate-spin" aria-hidden="true" />
          ) : (
            <span
              aria-hidden="true"
              className={cn(
                "h-2 w-2 shrink-0 border",
                state.kind === "approximate" &&
                  "border-fg [background:repeating-linear-gradient(45deg,var(--do-fg)_0_1px,transparent_1px_3px)]",
                state.kind === "none" && "border-fg-subtle",
              )}
            />
          )}
          {state.label}
        </span>
      </span>
    </Tooltip>
  );
}

/** Exact byte counts with grouping and the short unit, for the readout bar. */
function bytesReadout(bytes: number | bigint): string {
  return `${Number(bytes).toLocaleString()} B`;
}

/**
 * Byte count for the previewed output. An estimate always carries its basis; a pending
 * count shows nothing rather than a stale number.
 */
export function ByteCountReadout({
  count,
  notes,
  sourceBytes,
  className,
}: {
  count: ByteCount | null;
  notes: readonly string[];
  sourceBytes: bigint | number | null;
  className?: string;
}): React.ReactNode {
  if (!count) {
    return (
      <div className={cn("flex flex-wrap items-center gap-1.5", className)}>
        <span className="text-xs text-fg-muted">Output</span>
        <span className="font-mono text-xs text-fg-muted">{UNKNOWN}</span>
        <Badge tone="neutral">No preview</Badge>
        <InfoAffordance label="Output size" side="top">
          <Explanation>No preview has been produced yet, so there is no output size to report.</Explanation>
        </InfoAffordance>
      </div>
    );
  }

  if (count.kind === "pending") {
    return (
      <div className={cn("flex flex-wrap items-center gap-1.5", className)}>
        <span className="text-xs text-fg-muted">Output</span>
        <Badge tone="neutral">Pending</Badge>
        <InfoAffordance label="Output size" side="top">
          <Explanation>
            The complete artifact has not been encoded yet. No size is shown, because an estimate from a
            partial encode would not be the output size.
          </Explanation>
        </InfoAffordance>
      </div>
    );
  }

  const direction = sourceBytes === null ? "unknown" : savingsDirection(sourceBytes, count.bytes);
  const savings = sourceBytes === null ? UNKNOWN : formatSavings(sourceBytes, count.bytes);
  const exact = count.kind === "exact";

  return (
    <div className={cn("flex flex-wrap items-center gap-1.5", className)} data-testid="byte-count">
      <span className="text-xs text-fg-muted">Output</span>
      {/*
        The number and its qualifier sit side by side, so a size can never be read without
        the word that says what kind of number it is: "149,554 B · Exact" or "~121 KiB ·
        Estimate".
      */}
      <span className="font-mono text-xs text-fg tabular-nums">
        {exact ? bytesReadout(count.bytes) : `~${formatBytes(count.bytes)}`}
      </span>
      <Badge tone={exact ? "ok" : "warn"}>{exact ? "Exact" : "Estimate"}</Badge>
      {sourceBytes === null ? null : (
        <>
          <span className="ml-1 text-xs text-fg-muted">Saving</span>
          <span
            className={cn(
              "font-mono text-xs tabular-nums",
              direction === "smaller" && "text-ok",
              direction === "larger" && "text-err",
            )}
            title={
              direction === "larger"
                ? "The output is larger than the source — the savings figure is positive."
                : undefined
            }
          >
            {savings}
          </span>
        </>
      )}
      <InfoAffordance label={exact ? "Exact output size" : "Estimated output size"} side="top">
        {exact ? (
          <Explanation>
            Measured from the complete encoded artifact with metadata muxed, then decoded for display. This is
            the size the export will write.
            {direction === "larger"
              ? " The output is larger than the source — the savings figure is positive."
              : ""}
          </Explanation>
        ) : (
          <Explanation tone="warn" title="Estimate.">
            Basis: {notes[count.basis_note_index] ?? "not reported by the backend"}. Crop byte counts are not
            extrapolated into an authoritative output size — request the exact export preview for that.
          </Explanation>
        )}
      </InfoAffordance>
    </div>
  );
}
