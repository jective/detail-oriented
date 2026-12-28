/**
 * Optimize to Target.
 *
 * Constraints are a maximum byte budget, a minimum measured quality, or both. The search
 * is bounded by an explicit work budget (candidate encodes and wall seconds) and can be
 * cancelled. Every candidate row is a complete encode that was actually measured — the
 * table shows its real byte count and its scores with the metric that produced them — and
 * when nothing met the constraints the dialog says so and shows the candidates it tried
 * instead of quietly returning the closest miss as if it were a success.
 */
import { useMemo, useState } from "react";
import { CircleStop, Crosshair } from "lucide-react";
import type { MetricId } from "../../bindings/metrics";
import { formatBytes, formatExactBytes, formatMs, formatSavings, UNKNOWN } from "../../lib/format";

import { getAtPath, PRIMARY_QUALITY_KEY } from "../../settings/schema";
import { isEncodeFormat } from "../../settings/defaults";
import { useAppStore } from "../../store/app-store";
import { useQueueStore } from "../../store/queue-store";
import { useSettingsStore } from "../../store/settings-store";
import { useTargetStore } from "../../store/metrics-store";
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
import { CheckboxField, NumberField, SegmentedControl, SelectField, SliderField } from "../ui/fields";

const METRIC_OPTIONS: ReadonlyArray<{ value: MetricId; label: string; note: string }> = [
  {
    value: "ssimulacra2",
    label: "SSIMULACRA2",
    note: "Higher is better; roughly 90 = visually lossless, 70 = high quality, 50 = medium.",
  },
  {
    value: "butteraugli",
    label: "Butteraugli",
    note: "Lower is better; the threshold is a maximum distance, so the constraint is inverted for you.",
  },
  { value: "psnr", label: "PSNR", note: "Higher is better; dB. A signal measure, not a perceptual one." },
];

export function OptimizeDialog(): React.ReactNode {
  const open = useAppStore((s) => s.dialog === "optimize");
  const openDialog = useAppStore((s) => s.openDialog);
  const target = useTargetStore();
  const selection = useQueueStore((s) => s.selection);
  const items = useQueueStore((s) => s.items);
  const settings = useSettingsStore();
  const [useBytes, setUseBytes] = useState(true);
  const [useQuality, setUseQuality] = useState(false);
  const [metric, setMetric] = useState<MetricId>("ssimulacra2");
  const [threshold, setThreshold] = useState(85);

  const itemId = selection[0] ?? null;
  const item = useMemo(() => items.find((i) => i.id === itemId) ?? null, [items, itemId]);
  const effective = settings.effective(itemId);
  const format = effective.encode.format;
  const qualityKey = isEncodeFormat(format) ? PRIMARY_QUALITY_KEY[format] : null;

  const start = (): void => {
    if (itemId === null) return;
    const store = useTargetStore.getState();
    store.setMaxBytes(useBytes ? store.maxBytes : null);
    store.setMinQuality(useQuality ? [metric, threshold] : null);
    void store.start(itemId, effective);
  };

  const noConstraint = !useBytes && !useQuality;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        openDialog(next ? "optimize" : null);
      }}
      title="Optimize to target"
      description="Search the primary quality parameter for settings that meet a byte budget, a measured quality floor, or both."
      width="66rem"
      footer={
        <>
          {target.running ? (
            <Button
              variant="danger"
              icon={<CircleStop size={12} />}
              onClick={() => {
                void useTargetStore.getState().cancel();
              }}
            >
              Cancel search
            </Button>
          ) : null}
          <Button
            variant="primary"
            icon={<Crosshair size={12} />}
            disabled={itemId === null || target.running || noConstraint || qualityKey === null}
            onClick={start}
          >
            Search
          </Button>
        </>
      }
    >
      <div>
        {target.error ? <ErrorState error={target.error} /> : null}

        <Section title="Subject">
          {itemId === null ? (
            <Explanation tone="warn">
              Select a queued item first. The search encodes that specific image repeatedly; there is no
              generic answer to apply without one.
            </Explanation>
          ) : (
            <dl>
              <DataRow label="Item">{item?.display_name ?? itemId}</DataRow>
              <DataRow label="Source size" mono>
                {formatBytes(item?.size ?? null)}
              </DataRow>
              <DataRow label="Destination format" mono>
                {format}
              </DataRow>
              <DataRow label="Parameter searched" mono>
                {qualityKey ?? "none — this format has no single quality parameter to vary"}
              </DataRow>
              <DataRow label="Current value" mono>
                {qualityKey === null ? UNKNOWN : String(getAtPath(effective.encode, qualityKey))}
              </DataRow>
            </dl>
          )}
          {qualityKey === null && itemId !== null ? (
            <Explanation tone="warn">
              This destination format exposes no single primary quality parameter, so there is nothing for a
              one-dimensional search to vary. Change the destination format or adjust the parameters directly.
            </Explanation>
          ) : null}
        </Section>

        <Section title="Constraints">
          <CheckboxField
            label="Maximum output size"
            checked={useBytes}
            onChange={setUseBytes}
            info={
              <Explanation>
                Compared against the byte count of the complete artifact, not an estimate.
              </Explanation>
            }
          />
          {useBytes ? (
            <NumberField
              chrome={{ label: "Byte budget", units: "bytes" }}
              value={target.maxBytes}
              min={1024}
              // Step 1, not 1024: `NumberInput` rounds a committed value to the nearest
              // step, and rounding a *maximum* to the nearest kibibyte can only be wrong —
              // typing 60000 was silently becoming 60416, i.e. a budget 416 bytes looser
              // than the one asked for. Bytes are integers, so a step of 1 still keeps the
              // field integral.
              step={1}
              onChange={(bytes) => {
                useTargetStore.getState().setMaxBytes(bytes);
              }}
            />
          ) : null}
          {useBytes && target.maxBytes !== null && item ? (
            <p className="do-hint font-mono">
              {formatBytes(target.maxBytes)} · {formatExactBytes(target.maxBytes)} ·{" "}
              {formatSavings(item.size, target.maxBytes)} against the source
            </p>
          ) : null}

          <CheckboxField
            label="Minimum measured quality"
            checked={useQuality}
            onChange={setUseQuality}
            info={
              <Explanation>
                Every candidate is scored against the reference chosen below before it can be accepted.
              </Explanation>
            }
          />
          {useQuality ? (
            <>
              <SelectField
                chrome={{ label: "Metric" }}
                value={metric}
                options={METRIC_OPTIONS}
                onChange={setMetric}
              />
              <SliderField
                chrome={{
                  label: "Threshold",
                  units: metric === "butteraugli" ? "maximum Butteraugli distance" : "minimum score",
                }}
                value={threshold}
                min={metric === "butteraugli" ? 0.1 : 0}
                max={metric === "butteraugli" ? 10 : metric === "psnr" ? 60 : 100}
                step={metric === "butteraugli" ? 0.1 : 1}
                onChange={setThreshold}
              />
            </>
          ) : null}

          {noConstraint ? (
            <Explanation tone="warn">
              With neither constraint enabled there is nothing to search for.
            </Explanation>
          ) : null}

          <SegmentedControl
            label="Comparison basis for the quality constraint"
            value={target.basis}
            options={[
              { value: "compression_only", label: "Compression only" },
              { value: "total_processing_change", label: "Total processing change" },
            ]}
            onChange={(basis) => {
              useTargetStore.getState().setBasis(basis);
            }}
          />
          <Disclosure summary="What each basis compares">
            <Explanation title="Compression only.">
              Candidates are scored against the processed pre-encode reference, isolating what the encoder
              did.
            </Explanation>
            <Explanation title="Total processing change.">
              Candidates are scored against the original, so resizing, denoising and colour conversion count
              towards the score too.
            </Explanation>
          </Disclosure>
        </Section>

        <Section
          title="Work budget"
          info={
            <Explanation>
              The search stops at whichever limit it reaches first and reports what it managed.
            </Explanation>
          }
        >
          <NumberField
            chrome={{ label: "Maximum candidate encodes", units: "complete encodes" }}
            value={target.maxCandidates}
            min={1}
            max={64}
            step={1}
            onChange={(count) => {
              useTargetStore.getState().setMaxCandidates(count);
            }}
          />
          <NumberField
            chrome={{ label: "Maximum wall time", units: "seconds" }}
            value={target.maxSeconds}
            min={5}
            max={3600}
            step={5}
            onChange={(seconds) => {
              useTargetStore.getState().setMaxSeconds(seconds);
            }}
          />
        </Section>

        {target.running ? <LoadingState label="Encoding and measuring candidates…" /> : null}

        {target.result ? (
          <Section title="Result">
            {target.result.infeasible ? (
              <Explanation tone="warn" title="No candidate met the constraints.">
                Within the work budget the search could not satisfy them. The candidates it did try are below
                — pick one deliberately, or relax a constraint and search again.
              </Explanation>
            ) : target.result.best ? (
              <div className="space-y-2">
                <div className="flex flex-wrap items-center gap-2">
                  <Badge tone="ok">feasible</Badge>
                  <span className="font-mono text-2xs text-fg">
                    {formatBytes(target.result.best.bytes)} · {formatExactBytes(target.result.best.bytes)}
                  </span>
                </div>
                <Button
                  variant="primary"
                  onClick={() => {
                    const best = target.result?.best;
                    if (!best || itemId === null) return;
                    useSettingsStore
                      .getState()
                      .setSection(
                        settings.overrideMode ? [itemId] : [],
                        "encode",
                        best.settings.encode,
                        "Apply optimize-to-target result",
                      );
                    useViewerStore.getState().setBasis(target.basis);
                    openDialog(null);
                  }}
                >
                  Apply these settings
                </Button>
              </div>
            ) : null}

            {target.result.notes.length > 0 ? (
              <ul className="do-hint list-disc space-y-0.5 pl-4">
                {target.result.notes.map((note) => (
                  <li key={note}>{note}</li>
                ))}
              </ul>
            ) : null}

            <div className="flex flex-wrap items-center gap-1.5">
              <Badge tone="neutral">Exact byte counts</Badge>
              <InfoAffordance label="Measured candidates">
                <Explanation>
                  Every row is a complete encode that was actually measured, so its byte count is exact rather
                  than extrapolated.
                </Explanation>
              </InfoAffordance>
            </div>
            <div className="overflow-x-auto">
              <table className="w-full min-w-[40rem] border-collapse text-2xs">
                {/*
                  Rule 9: "tables keep their headers only". The caption is the table's
                  accessible name, so it stays — as a two-word one, with the guarantee it
                  used to spell out moved to the chip and ⓘ above.
                */}
                <caption className="sr-only">Measured candidates</caption>
                <thead>
                  <tr className="border-b border-border text-left text-fg-muted">
                    <th className="py-1 pr-2 font-semibold">Quality parameter</th>
                    <th className="py-1 pr-2 font-semibold">Bytes</th>
                    <th className="py-1 pr-2 font-semibold">Against source</th>
                    <th className="py-1 pr-2 font-semibold">Scores</th>
                    <th className="py-1 pr-2 font-semibold">Time</th>
                    <th className="py-1 font-semibold">Meets constraints</th>
                  </tr>
                </thead>
                <tbody>
                  {target.result.candidates.map((candidate) => (
                    <tr key={candidate.cache_key} className="border-b border-border/60 align-top">
                      <td className="py-1 pr-2 font-mono text-fg">
                        {qualityKey === null
                          ? UNKNOWN
                          : String(getAtPath(candidate.settings.encode, qualityKey))}
                      </td>
                      <td className="py-1 pr-2 font-mono text-fg">{formatBytes(candidate.bytes)}</td>
                      <td className="py-1 pr-2 font-mono text-fg-muted">
                        {item ? formatSavings(item.size, candidate.bytes) : UNKNOWN}
                      </td>
                      <td className="py-1 pr-2 font-mono text-fg-muted">
                        {candidate.scores.length === 0
                          ? "not measured"
                          : candidate.scores.map((s) => `${s.metric} ${s.value.toFixed(3)}`).join(" · ")}
                      </td>
                      <td className="py-1 pr-2 font-mono text-fg-subtle">{formatMs(candidate.elapsed_ms)}</td>
                      <td className="py-1">
                        <Badge tone={candidate.feasible ? "ok" : "neutral"}>
                          {candidate.feasible ? "yes" : "no"}
                        </Badge>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </Section>
        ) : null}
      </div>
    </Dialog>
  );
}
