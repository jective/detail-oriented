/**
 * Export dialog: output settings, preflight, and the running batch.
 *
 * Nothing here animates a guess. Progress comes from `batch://progress` events with a
 * per-job sequence number; a stage that reports no percentage renders an indeterminate
 * bar labelled as such. Pause is described as "pauses between files" because a codec
 * cannot stop mid-encode. Overwrites require an explicit confirmation of the exact list
 * the preflight returned.
 *
 * ## Copy budget (UI contract § 10, rule 9)
 *
 * The dialog keeps its one-line subtitle. Every inline paragraph is now a disclosure or an
 * ⓘ, with two deliberate exceptions that are *not* explanation: the overwrite-confirmation
 * checkbox, which is the sentence the user is agreeing to, and an item's error message,
 * which is a blocking error.
 */
import { useMemo, useState } from "react";
import { CirclePause, CirclePlay, CircleStop, FolderOpen, Play, RefreshCw } from "lucide-react";
import type { ItemResult, Verification } from "../../bindings/job";
import type { PreflightSeverity } from "../../bindings/output";
import type { ReportFormat } from "../../ipc/commands";
import {
  formatBytes,
  formatMs,
  formatSavings,
  savingsDirection,
  STAGE_LABELS,
  UNKNOWN,
} from "../../lib/format";
import { COLLISION_INFO } from "../../settings/section-docs";
import { NAMING_TOKENS, useBatchStore, validateNamingTemplate } from "../../store/batch-store";
import { useAppStore } from "../../store/app-store";
import { useQueueStore } from "../../store/queue-store";
import { useSettingsStore } from "../../store/settings-store";
import { Dialog } from "../ui/overlays";
import {
  Badge,
  Button,
  DataRow,
  Disclosure,
  ErrorState,
  Explanation,
  ProgressBar,
  Section,
  Separator,
  VerifiedMark,
} from "../ui/primitives";
import { CheckboxField, SegmentedControl, SelectField, TextField, ToggleField } from "../ui/fields";

const SEVERITY_TONE: Record<PreflightSeverity, "err" | "warn" | "neutral"> = {
  error: "err",
  warning: "warn",
  info: "neutral",
};

/** Plain-language statement of what was verified, or that nothing was. */
export function verificationLabel(verification: Verification): { text: string; verified: boolean } {
  switch (verification.kind) {
    case "byte_identity":
      return {
        text: `Byte identity confirmed (BLAKE3 ${verification.digest.slice(0, 12)}…)`,
        verified: true,
      };
    case "jpeg_reconstruction":
      return {
        text: verification.matched
          ? "Original JPEG byte stream reconstructed and its digest matched"
          : "Reconstruction digest did NOT match the source JPEG",
        verified: verification.matched,
      };
    case "sample_exact":
      return {
        text:
          verification.mismatches === 0n
            ? `Sample-exact: ${verification.samples_compared.toLocaleString()} samples compared at source precision, 0 mismatches`
            : `${verification.mismatches.toLocaleString()} of ${verification.samples_compared.toLocaleString()} samples differ (max |Δ| ${String(verification.max_abs_diff)})`,
        verified: verification.mismatches === 0n,
      };
    case "reopened":
      return { text: `Output re-opened and decoded by ${verification.decoder}`, verified: true };
    case "not_verified":
      return { text: `Not verified: ${verification.reason}`, verified: false };
  }
}

function ResultRow({ result }: { result: ItemResult }): React.ReactNode {
  const verification = verificationLabel(result.verification);
  const direction = savingsDirection(result.source_bytes, result.output_bytes);
  return (
    <li className="border-b border-border py-1.5 last:border-b-0">
      <div className="flex flex-wrap items-baseline gap-2">
        <Badge
          tone={
            result.stage === "complete"
              ? "ok"
              : result.stage === "failed"
                ? "err"
                : result.stage === "skipped"
                  ? "warn"
                  : "neutral"
          }
        >
          {STAGE_LABELS[result.stage]}
        </Badge>
        <span className="min-w-0 flex-1 truncate text-2xs text-fg" title={result.source_path}>
          {result.source_path}
        </span>
        <span className="font-mono text-2xs text-fg-muted">
          {formatBytes(result.source_bytes)} →{" "}
          {result.output_bytes === null || result.output_bytes === undefined
            ? UNKNOWN
            : formatBytes(result.output_bytes)}
        </span>
        <span
          className={
            direction === "larger"
              ? "font-mono text-2xs text-warn"
              : direction === "smaller"
                ? "font-mono text-2xs text-ok"
                : "font-mono text-2xs text-fg-muted"
          }
        >
          {formatSavings(result.source_bytes, result.output_bytes)}
        </span>
        <span className="font-mono text-2xs text-fg-subtle">{formatMs(result.elapsed_ms)}</span>
      </div>
      <div className="mt-0.5 pl-1">
        {verification.verified ? (
          <VerifiedMark label={verification.text} />
        ) : (
          <span className="do-hint text-warn">{verification.text}</span>
        )}
      </div>
      {result.skipped_not_smaller ? (
        <Badge
          tone="warn"
          title="The complete output was not smaller than the source, and “only keep smaller” is on."
        >
          Not written
        </Badge>
      ) : null}
      {result.error ? (
        <p className="do-hint text-err">
          {result.error.message}
          {result.error.suggestion ? ` — ${result.error.suggestion}` : ""}
        </p>
      ) : null}
    </li>
  );
}

export function ExportDialog(): React.ReactNode {
  const open = useAppStore((s) => s.dialog === "batch");
  const openDialog = useAppStore((s) => s.openDialog);
  const batch = useBatchStore();
  const items = useQueueStore((s) => s.items);
  const selection = useQueueStore((s) => s.selection);
  const settings = useSettingsStore();
  const [scope, setScope] = useState<"all" | "selection">("all");

  const ids = useMemo(
    () => (scope === "selection" && selection.length > 0 ? selection : items.map((i) => i.id)),
    [scope, selection, items],
  );

  const template = batch.output.naming.template;
  const templateCheck = useMemo(() => validateNamingTemplate(template), [template]);
  const status = batch.job?.status ?? null;
  const running = status !== null && !status.finished;
  const errorIssues = batch.preflight?.issues.filter((i) => i.severity === "error") ?? [];
  const blockedByPreflight = errorIssues.length > 0;
  const needsOverwriteConfirmation =
    batch.output.collision === "overwrite" && (batch.preflight?.overwrites.length ?? 0) > 0;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        openDialog(next ? "batch" : null);
      }}
      title="Export"
      description="Where the outputs go, what they are called, what would be overwritten, and how the batch is progressing."
      width="64rem"
      footer={
        <>
          <Button
            onClick={() => {
              openDialog(null);
            }}
          >
            Close
          </Button>
          <Button
            variant="primary"
            icon={<Play size={12} />}
            disabled={
              ids.length === 0 ||
              running ||
              batch.starting ||
              templateCheck.errors.length > 0 ||
              blockedByPreflight ||
              (needsOverwriteConfirmation && !batch.overwritesConfirmed)
            }
            onClick={() => {
              void useBatchStore.getState().start(ids, settings.base, settings.overrides, settings.masks);
            }}
          >
            {batch.starting ? "Starting…" : `Export ${String(ids.length)} file(s)`}
          </Button>
        </>
      }
    >
      <div className="space-y-0">
        {batch.error ? <ErrorState error={batch.error} /> : null}

        <Section title="What to export">
          <SegmentedControl
            label="Export scope"
            value={scope}
            options={[
              { value: "all", label: `Whole queue (${String(items.length)})` },
              {
                value: "selection",
                label: `Selection (${String(selection.length)})`,
                title: selection.length === 0 ? "Nothing is selected" : "Export the selected items only",
              },
            ]}
            onChange={setScope}
          />
          {scope === "selection" && selection.length === 0 ? (
            <Explanation tone="warn">
              Nothing is selected, so the whole queue would be exported. Select items first or switch back.
            </Explanation>
          ) : null}
        </Section>

        <Section title="Where outputs go">
          <SegmentedControl
            label="Output location"
            value={batch.output.location.kind}
            options={[
              { value: "same_folder", label: "Beside each source" },
              { value: "folder", label: "One output folder" },
            ]}
            onChange={(kind) => {
              if (kind === "same_folder") {
                useBatchStore.getState().setOutputLocation({ kind: "same_folder" });
                return;
              }
              const root = batch.outputFolder?.handle;
              if (root === undefined) {
                void useBatchStore.getState().pickOutputFolder();
                return;
              }
              useBatchStore.getState().setOutputLocation({ kind: "folder", root, preserve_hierarchy: true });
            }}
          />
          {batch.output.location.kind === "folder" ? (
            <div className="space-y-2">
              <div className="flex items-center gap-2">
                <Button
                  icon={<FolderOpen size={12} />}
                  onClick={() => {
                    void useBatchStore.getState().pickOutputFolder();
                  }}
                >
                  Choose folder…
                </Button>
                <span className="font-mono text-2xs text-fg-muted">
                  {batch.outputFolder?.display_path ?? "No folder chosen yet"}
                </span>
              </div>
              <CheckboxField
                label="Recreate the folder structure below each scanned root"
                checked={batch.output.location.preserve_hierarchy}
                onChange={(preserve) => {
                  const location = useBatchStore.getState().output.location;
                  if (location.kind !== "folder") return;
                  useBatchStore.getState().setOutputLocation({ ...location, preserve_hierarchy: preserve });
                }}
                info={
                  <Explanation>
                    Off puts every output directly in the folder, so files with the same name from different
                    source folders collide.
                  </Explanation>
                }
              />
            </div>
          ) : (
            <Disclosure summary="Beside each source">
              <Explanation>
                Each output is written next to its source. The naming template must therefore differ from the
                source name, or the collision policy decides what happens.
              </Explanation>
            </Disclosure>
          )}
        </Section>

        <Section title="File naming">
          <TextField
            chrome={{
              label: "Naming template",
              units: "tokens in braces are expanded per file",
            }}
            value={template}
            monospace
            onChange={(next) => {
              useBatchStore.getState().setNamingTemplate(next);
            }}
          />
          {templateCheck.errors.map((e) => (
            <Explanation key={e} tone="err">
              {e}
            </Explanation>
          ))}
          {templateCheck.warnings.map((w) => (
            <Explanation key={w} tone="warn">
              {w}
            </Explanation>
          ))}
          <details className="do-hint">
            <summary className="cursor-pointer select-none">Available tokens</summary>
            <dl className="mt-1">
              {NAMING_TOKENS.map((token) => (
                <DataRow key={token.token} label={token.token} mono>
                  {token.meaning}
                </DataRow>
              ))}
            </dl>
          </details>

          <SelectField
            chrome={{ label: "If the output path already exists" }}
            value={batch.output.collision}
            options={(["skip", "rename", "overwrite", "backup"] as const).map((policy) => ({
              value: policy,
              label: COLLISION_INFO[policy].label,
              note: COLLISION_INFO[policy].note,
            }))}
            onChange={(policy) => {
              useBatchStore.getState().setCollision(policy);
            }}
          />

          <ToggleField
            chrome={{
              label: "Preserve the source modification time on outputs",
              info: (
                <Explanation>
                  Where the platform allows it. The created time is always the time of writing.
                </Explanation>
              ),
            }}
            checked={batch.output.preserve_mtime}
            onChange={(preserve) => {
              useBatchStore.getState().setPreserveMtime(preserve);
            }}
          />
        </Section>

        <Section
          title="Preflight"
          action={
            <Button
              icon={<RefreshCw size={12} />}
              disabled={ids.length === 0 || batch.preflightRunning}
              onClick={() => {
                void useBatchStore.getState().runPreflight(ids, settings.base, settings.overrides);
              }}
            >
              {batch.preflightRunning ? "Checking…" : "Run preflight"}
            </Button>
          }
          info={
            <Explanation>
              Checks every planned output path, permission and settings conflict before anything is written.
              Preflight is not required to export, but it is the only way to see the exact list of files an
              overwrite would replace.
            </Explanation>
          }
        >
          {!batch.preflight ? (
            <p className="do-hint">Not run yet.</p>
          ) : (
            <div className="space-y-2">
              <div className="flex flex-wrap gap-1.5">
                <Badge tone={errorIssues.length > 0 ? "err" : "ok"}>
                  {errorIssues.length} blocking issue(s)
                </Badge>
                <Badge tone="warn">
                  {batch.preflight.issues.filter((i) => i.severity === "warning").length} warning(s)
                </Badge>
                <Badge tone={batch.preflight.overwrites.length > 0 ? "warn" : "neutral"}>
                  {batch.preflight.overwrites.length} file(s) would be replaced
                </Badge>
              </div>

              {batch.preflight.issues.length > 0 ? (
                <ul className="space-y-1">
                  {batch.preflight.issues.map((issue) => (
                    <li key={`${issue.item_id}:${issue.code}`} className="flex items-start gap-1.5">
                      <Badge tone={SEVERITY_TONE[issue.severity]} className="mt-px shrink-0">
                        {issue.code}
                      </Badge>
                      <span className="min-w-0 text-2xs text-fg">
                        {issue.message}
                        {issue.output_path ? (
                          <span className="do-hint block font-mono">{issue.output_path}</span>
                        ) : null}
                      </span>
                    </li>
                  ))}
                </ul>
              ) : null}

              {batch.preflight.overwrites.length > 0 ? (
                <div className="space-y-1.5 rounded border border-warn/45 p-2">
                  <p className="do-label text-warn">These existing files would be replaced</p>
                  <ul className="max-h-40 overflow-auto font-mono text-2xs text-fg">
                    {batch.preflight.overwrites.map((path) => (
                      <li key={path}>{path}</li>
                    ))}
                  </ul>
                  {needsOverwriteConfirmation ? (
                    <CheckboxField
                      label={`I have read this list of ${String(batch.preflight.overwrites.length)} file(s) and want them replaced.`}
                      checked={batch.overwritesConfirmed}
                      onChange={(confirmed) => {
                        useBatchStore.getState().confirmOverwrites(confirmed);
                      }}
                    />
                  ) : null}
                </div>
              ) : null}

              <details className="do-hint">
                <summary className="cursor-pointer select-none">
                  Planned output paths ({batch.preflight.planned_outputs.length})
                </summary>
                <ul className="mt-1 max-h-52 overflow-auto font-mono">
                  {batch.preflight.planned_outputs.map(([id, path]) => (
                    <li key={id}>{path}</li>
                  ))}
                </ul>
              </details>
            </div>
          )}
        </Section>

        {batch.job ? (
          <Section
            title="Batch progress"
            action={
              <div className="flex gap-1">
                <Button
                  icon={status?.paused ? <CirclePlay size={12} /> : <CirclePause size={12} />}
                  disabled={!running}
                  onClick={() => {
                    void (status?.paused
                      ? useBatchStore.getState().resume()
                      : useBatchStore.getState().pause());
                  }}
                >
                  {status?.paused ? "Resume" : "Pause between files"}
                </Button>
                <Button
                  variant="danger"
                  icon={<CircleStop size={12} />}
                  disabled={!running}
                  onClick={() => {
                    void useBatchStore.getState().cancel();
                  }}
                >
                  Cancel
                </Button>
              </div>
            }
          >
            {!status ? (
              <p
                className="do-hint"
                aria-live="polite"
                title="Nothing is shown until the backend reports something real."
              >
                Job {batch.job.jobId} started — waiting for the first progress event.
              </p>
            ) : (
              <div className="space-y-2">
                <ProgressBar
                  value={
                    status.total === 0
                      ? null
                      : (status.complete + status.failed + status.skipped) / status.total
                  }
                  label={`Batch progress: ${String(status.complete)} of ${String(status.total)} complete`}
                />
                <div className="flex flex-wrap gap-1.5" aria-live="polite">
                  <Badge tone="neutral">{status.total} total</Badge>
                  <Badge tone="ok">{status.complete} complete</Badge>
                  <Badge tone={status.failed > 0 ? "err" : "neutral"}>{status.failed} failed</Badge>
                  <Badge tone="warn">{status.skipped} skipped</Badge>
                  <Badge tone="neutral">{status.canceled} canceled</Badge>
                  {status.paused ? <Badge tone="warn">paused between files</Badge> : null}
                  {status.finished ? <Badge tone="ok">finished</Badge> : null}
                </div>

                {status.active.length > 0 ? (
                  <div className="space-y-1">
                    {status.active.map((id) => {
                      const per = batch.job?.perItem[id];
                      const item = items.find((i) => i.id === id);
                      return (
                        <div key={id} className="space-y-0.5">
                          <div className="flex items-baseline justify-between gap-2">
                            <span className="min-w-0 truncate text-2xs text-fg">
                              {item?.display_name ?? id}
                            </span>
                            <span className="font-mono text-2xs text-fg-muted">
                              {per ? STAGE_LABELS[per.stage] : "starting"}
                              {per?.message ? ` — ${per.message}` : ""}
                            </span>
                          </div>
                          <ProgressBar
                            value={per?.fraction ?? null}
                            label={`${item?.display_name ?? id}: ${per ? STAGE_LABELS[per.stage] : "starting"}`}
                          />
                        </div>
                      );
                    })}
                  </div>
                ) : null}

                {status.failed > 0 ? (
                  <Button
                    icon={<RefreshCw size={12} />}
                    onClick={() => {
                      void useBatchStore.getState().retryFailed();
                    }}
                  >
                    Retry the {status.failed} failed item(s)
                  </Button>
                ) : null}

                {status.results.length > 0 ? (
                  <>
                    <Separator />
                    <ul className="max-h-72 overflow-auto">
                      {status.results.map((result) => (
                        <ResultRow key={result.item_id} result={result} />
                      ))}
                    </ul>
                    <div className="flex gap-2">
                      {(["json", "csv"] as ReportFormat[]).map((format) => (
                        <Button
                          key={format}
                          onClick={() => {
                            void useBatchStore.getState().exportReport(format);
                          }}
                        >
                          Write {format.toUpperCase()} report
                        </Button>
                      ))}
                    </div>
                    {batch.reportPath ? (
                      <p className="do-hint font-mono">Report written to {batch.reportPath}</p>
                    ) : null}
                  </>
                ) : null}
              </div>
            )}
          </Section>
        ) : null}
      </div>
    </Dialog>
  );
}
