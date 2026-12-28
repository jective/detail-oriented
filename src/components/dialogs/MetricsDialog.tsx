/**
 * Measured comparison.
 *
 * Every score is reported with the engine and version that produced it, the direction
 * ("higher is better"), the extent analysed and the preprocessing convention used, because
 * a bare number is not a measurement. Scores are only canonical against an *exact* export
 * preview; when the viewer is showing an approximate one the dialog refuses to score it
 * and says why rather than scoring the approximation and calling it the output.
 */
import type { MetricId, MetricScore } from "../../bindings/metrics";
import { formatMs } from "../../lib/format";
import { COMPARISON_BASIS_INFO } from "../../settings/section-docs";
import { useAppStore } from "../../store/app-store";
import { useMetricsStore } from "../../store/metrics-store";
import { usePreviewStore } from "../../store/preview-store";
import { useQueueStore } from "../../store/queue-store";
import { useViewerStore } from "../../store/viewer-store";
import { Dialog } from "../ui/overlays";
import {
  Badge,
  Button,
  DataRow,
  Disclosure,
  ErrorState,
  Explanation,
  InfoAffordance,
  LoadingState,
  Section,
} from "../ui/primitives";
import { MultiToggle, SegmentedControl } from "../ui/fields";

const METRIC_LABELS: Record<MetricId, string> = {
  ssimulacra2: "SSIMULACRA2",
  butteraugli: "Butteraugli",
  psnr: "PSNR",
};

function ScoreCard({ score }: { score: MetricScore }): React.ReactNode {
  return (
    <div className="space-y-1 rounded border border-border p-2">
      <div className="flex flex-wrap items-baseline gap-2">
        <span className="text-xs font-semibold text-fg">{METRIC_LABELS[score.metric]}</span>
        <span className="font-mono text-sm tabular-nums text-fg">{score.value.toFixed(4)}</span>
        {score.secondary !== null && score.secondary !== undefined ? (
          <span className="font-mono text-2xs text-fg-muted">3-norm {score.secondary.toFixed(4)}</span>
        ) : null}
        <Badge tone="neutral">{score.direction}</Badge>
      </div>
      <dl>
        <DataRow label="Produced by" mono>
          {score.engine} {score.engine_version}
        </DataRow>
        <DataRow label="Extent">
          {score.extent.kind === "full_image"
            ? "Whole image"
            : score.extent.kind === "crop"
              ? `Crop ${String(score.extent.rect.width)}×${String(score.extent.rect.height)} at (${String(score.extent.rect.x)}, ${String(score.extent.rect.y)})`
              : score.extent.kind === "region"
                ? `Region ${score.extent.region_id}`
                : `${String(score.extent.tiles)} sampled tiles`}
        </DataRow>
        <DataRow label="Convention">{score.convention}</DataRow>
      </dl>
    </div>
  );
}

export function MetricsDialog(): React.ReactNode {
  const open = useAppStore((s) => s.dialog === "metrics");
  const openDialog = useAppStore((s) => s.openDialog);
  const metrics = useMetricsStore();
  const preview = usePreviewStore();
  const basis = useViewerStore((s) => s.basis);
  const selection = useQueueStore((s) => s.selection);
  const itemId = selection[0] ?? null;

  const result = preview.result;
  const exact = result !== null && result.fidelity === "exact" && result.item_id === itemId;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        openDialog(next ? "metrics" : null);
      }}
      title="Measured comparison"
      description="Perceptual and signal metrics computed between the decoded output and the reference the comparison basis selects."
      width="58rem"
      footer={
        <>
          {metrics.running ? (
            <Button
              variant="danger"
              onClick={() => {
                void useMetricsStore.getState().cancel();
              }}
            >
              Cancel
            </Button>
          ) : null}
          <Button
            variant="primary"
            disabled={!exact || metrics.running || metrics.metrics.length === 0}
            onClick={() => {
              if (itemId === null || !result) return;
              void useMetricsStore.getState().run(itemId, result, basis);
            }}
          >
            Measure
          </Button>
        </>
      }
    >
      <div>
        {metrics.error ? <ErrorState error={metrics.error} /> : null}

        <Section title="What is being compared">
          {itemId === null ? (
            <Explanation tone="warn">Select a queued item first.</Explanation>
          ) : !exact ? (
            <Explanation tone="warn" title="An exact export preview is required.">
              Metrics are only meaningful against the complete encoded artifact. The viewer currently has{" "}
              {result === null ? "no preview" : "an approximate preview"}, whose artefacts and byte count
              differ from the export. Request the exact preview (Ctrl + E) and measure that.
            </Explanation>
          ) : (
            <dl>
              <DataRow label="Basis">{COMPARISON_BASIS_INFO[basis].label}</DataRow>
              <DataRow label="Reference">{COMPARISON_BASIS_INFO[basis].note}</DataRow>
              <DataRow label="Artifact" mono>
                {result.cache_key}
              </DataRow>
            </dl>
          )}
        </Section>

        <Section
          title="What to compute"
          info={
            <Explanation>
              Each metric is a separate engine invocation; asking for fewer is faster.
            </Explanation>
          }
        >
          <MultiToggle
            label="Metrics"
            values={metrics.metrics}
            options={(["ssimulacra2", "butteraugli", "psnr"] as MetricId[]).map((m) => ({
              value: m,
              label: METRIC_LABELS[m],
            }))}
            onChange={(next) => {
              useMetricsStore.getState().setMetrics(next);
            }}
          />
          <MultiToggle
            label="Difference maps"
            values={metrics.maps}
            options={[
              { value: "butteraugli", label: "Butteraugli", title: "Perceptual distance heat map" },
              { value: "abs_rgb", label: "|ΔRGB|" },
              { value: "abs_luma", label: "|ΔLuma|" },
              { value: "abs_chroma", label: "|ΔChroma|" },
              { value: "alpha", label: "ΔAlpha" },
            ]}
            onChange={(next) => {
              useMetricsStore.getState().setMaps(next);
            }}
          />
          <SegmentedControl<"black" | "white">
            label="Background for compositing transparent pixels"
            value={metrics.background.kind === "custom" ? "black" : metrics.background.kind}
            options={[
              { value: "black", label: "Black" },
              { value: "white", label: "White" },
            ]}
            onChange={(kind) => {
              useMetricsStore.getState().setBackground({ kind });
            }}
          />
          <Disclosure summary="Why the background matters">
            <Explanation>
              SDR metrics need opaque pixels, so transparency is composited first. Which background is used
              changes the score, so it is recorded with every result.
            </Explanation>
          </Disclosure>
        </Section>

        {metrics.running ? <LoadingState label="Measuring…" /> : null}

        {metrics.result ? (
          <Section
            title="Scores"
            action={<Badge tone="neutral">{formatMs(metrics.result.elapsed_ms)}</Badge>}
          >
            {metrics.result.scores.length === 0 ? (
              <p className="do-hint">The run returned no scores.</p>
            ) : (
              <div className="grid gap-2 md:grid-cols-2">
                {metrics.result.scores.map((score) => (
                  <ScoreCard key={score.metric} score={score} />
                ))}
              </div>
            )}
            {metrics.result.notes.length > 0 ? (
              <ul className="do-hint list-disc space-y-0.5 pl-4">
                {metrics.result.notes.map((note) => (
                  <li key={note}>{note}</li>
                ))}
              </ul>
            ) : null}
            {/*
              The "guidance, not a universal claim" caveat is § 4 vocabulary and stays on
              screen — as a chip whose ⓘ carries the sentence, so it is impossible to read a
              score without seeing the qualification.
            */}
            <div className="flex flex-wrap items-center gap-1.5">
              <Badge tone="neutral">Guidance, not a verdict</Badge>
              <InfoAffordance label="Guidance, not a verdict">
                <Explanation tone="info">
                  These numbers describe this image at these settings. They are guidance for this decision,
                  not a universal statement that one codec or quality value is better than another.
                </Explanation>
              </InfoAffordance>
              {metrics.result.maps.length > 0 ? (
                <Badge
                  tone="neutral"
                  title="Choose the “Difference” comparison mode in the viewer to see them with their legends."
                >
                  {metrics.result.maps.length} difference map(s)
                </Badge>
              ) : null}
            </div>
          </Section>
        ) : null}
      </div>
    </Dialog>
  );
}
