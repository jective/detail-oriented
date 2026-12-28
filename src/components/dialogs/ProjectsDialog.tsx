/**
 * Projects: save the session (queue references, settings, overrides, masks, output and
 * comparison state) and load it back.
 *
 * A project stores references, not pixels. On load the backend re-stats every referenced
 * file and returns a reload report; this dialog shows which files are missing and which
 * changed since the project was saved, before anything is previewed or exported with
 * settings that were chosen for a different file.
 */
import { useMemo, useState } from "react";
import { FolderOpen, Save } from "lucide-react";
import type { ItemReloadStatus, ProjectReloadReport } from "../../bindings/project";
import { formatBytes, formatTimestamp } from "../../lib/format";
import { useAppStore } from "../../store/app-store";
import { useBatchStore } from "../../store/batch-store";
import { buildProject, useLibraryStore } from "../../store/library-store";
import { useQueueStore } from "../../store/queue-store";
import { useSettingsStore } from "../../store/settings-store";
import { alphaBackgroundLabel, useViewerStore } from "../../store/viewer-store";
import { Dialog } from "../ui/overlays";
import { Badge, Button, DataRow, ErrorState, Explanation, InfoAffordance } from "../ui/primitives";
import { TextField } from "../ui/fields";

const STATUS_TONE: Record<ItemReloadStatus, "ok" | "warn" | "err"> = {
  unchanged: "ok",
  changed: "warn",
  missing: "err",
};

const STATUS_NOTE: Record<ItemReloadStatus, string> = {
  unchanged: "Size, modification time and digest match what the project recorded.",
  changed:
    "The file on disk differs from the one the project recorded; its saved settings may no longer suit it.",
  missing: "No file is at the recorded path, so it was not re-queued.",
};

export function ReloadReportView({ report }: { report: ProjectReloadReport }): React.ReactNode {
  const counts = useMemo(() => {
    const tally: Record<ItemReloadStatus, number> = { unchanged: 0, changed: 0, missing: 0 };
    for (const [, status] of report.items) tally[status] += 1;
    return tally;
  }, [report]);
  const items = useQueueStore((s) => s.items);
  const notable = report.items.filter(([, status]) => status !== "unchanged");

  return (
    <div className="space-y-2">
      <div className="flex flex-wrap gap-1.5">
        <Badge tone="ok">{counts.unchanged} unchanged</Badge>
        <Badge tone={counts.changed > 0 ? "warn" : "neutral"}>{counts.changed} changed</Badge>
        <Badge tone={counts.missing > 0 ? "err" : "neutral"}>{counts.missing} missing</Badge>
      </div>
      {report.warnings.map((w) => (
        <p key={w} className="do-hint text-warn">
          {w}
        </p>
      ))}
      {notable.length === 0 ? (
        <p className="do-hint">Every referenced file is present and unchanged.</p>
      ) : (
        <ul className="space-y-1">
          {notable.map(([id, status]) => {
            const item = items.find((i) => i.id === id);
            return (
              <li key={id} className="flex items-start gap-2">
                <Badge tone={STATUS_TONE[status]} className="mt-px shrink-0">
                  {status}
                </Badge>
                <span className="min-w-0 text-2xs break-words text-fg" title={STATUS_NOTE[status]}>
                  {item?.display_path ?? id}
                </span>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}

export function ProjectsDialog(): React.ReactNode {
  const open = useAppStore((s) => s.dialog === "projects");
  const openDialog = useAppStore((s) => s.openDialog);
  const appVersion = useAppStore((s) => s.appVersion);
  const library = useLibraryStore();
  const items = useQueueStore((s) => s.items);
  const settings = useSettingsStore();
  const output = useBatchStore((s) => s.output);
  const viewer = useViewerStore();
  const [name, setName] = useState("");

  const missingDigests = items.filter((i) => !i.info).length;

  const save = (saveAs: boolean): void => {
    const project = buildProject({
      name: name.trim() || library.project?.name || "Untitled project",
      items: items.map((item) => ({
        id: item.id,
        path: item.display_path,
        size: Number(item.size),
        mtimeMs: Number(item.mtime_ms),
        // A digest only exists once the file has been inspected. An empty string records
        // "not inspected" honestly rather than inventing a hash the reload could compare.
        digest: item.info?.file_digest ?? "",
        previewFrame: viewer.frameIndex,
      })),
      base: settings.base,
      overrides: settings.overrides,
      masks: settings.masks,
      output,
      comparison: {
        mode: viewer.mode,
        zoom: viewer.zoom === "fit" ? 0 : viewer.zoom * 100,
        pan_x: viewer.panX,
        pan_y: viewer.panY,
        split: viewer.split,
        alpha_background: alphaBackgroundLabel(viewer.alphaBackground),
        basis: viewer.basis,
      },
      appVersion,
    });
    void useLibraryStore.getState().saveProject(project, saveAs);
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        openDialog(next ? "projects" : null);
      }}
      title="Projects"
      description="Save and reload a whole session: queued files, batch defaults, per-item overrides, masks, output settings and comparison state."
      width="52rem"
    >
      <div className="space-y-3 p-4">
        {library.projectError ? <ErrorState error={library.projectError} /> : null}

        <dl className="rounded border border-border p-2">
          <DataRow label="Current project">{library.project?.name ?? "None loaded"}</DataRow>
          <DataRow label="Saved to" mono>
            {library.projectPath ?? "Not saved yet"}
          </DataRow>
          <DataRow label="Queued files" mono>
            {items.length.toLocaleString()}
          </DataRow>
          <DataRow label="Total source bytes" mono>
            {formatBytes(items.reduce((sum, i) => sum + Number(i.size), 0))}
          </DataRow>
          <DataRow label="Per-item overrides" mono>
            {Object.keys(settings.overrides).length.toLocaleString()}
          </DataRow>
          {library.project ? (
            <DataRow label="Last saved" mono>
              {formatTimestamp(Date.parse(library.project.saved_at))}
            </DataRow>
          ) : null}
        </dl>

        {missingDigests > 0 ? (
          <div className="flex flex-wrap items-center gap-1.5">
            <Badge tone="warn">
              {missingDigests} of {items.length} not inspected
            </Badge>
            <InfoAffordance label="Files without a digest">
              <Explanation tone="warn">
                {missingDigests} of {items.length} queued files have no digest yet, so the reload report will
                only be able to compare their size and modification time. Inspect them first for a stronger
                check.
              </Explanation>
            </InfoAffordance>
          </div>
        ) : null}

        <TextField
          chrome={{ label: "Project name", info: <Explanation>Used as the default file name.</Explanation> }}
          value={name}
          onChange={setName}
          placeholder={library.project?.name ?? "Untitled project"}
        />

        <div className="flex flex-wrap gap-2">
          <Button
            variant="primary"
            icon={<Save size={12} />}
            disabled={items.length === 0}
            onClick={() => {
              save(false);
            }}
          >
            Save project
          </Button>
          <Button
            icon={<Save size={12} />}
            disabled={items.length === 0}
            onClick={() => {
              save(true);
            }}
          >
            Save as…
          </Button>
          <Button
            icon={<FolderOpen size={12} />}
            onClick={() => {
              void useLibraryStore
                .getState()
                .loadProject()
                .then((loaded) => {
                  if (!loaded) return;
                  useSettingsStore.getState().hydrateFromProject({
                    base: loaded.project.default_settings,
                    overrides: Object.fromEntries(
                      loaded.project.items
                        .filter((i) => i.settings !== null && i.settings !== undefined)
                        .map((i) => [i.id, i.settings!]),
                    ),
                    masks: Object.fromEntries(loaded.project.items.map((i) => [i.id, i.masks])),
                  });
                  useBatchStore.setState({ output: loaded.project.output });
                  void useQueueStore.getState().refresh();
                });
            }}
          >
            Load a project…
          </Button>
        </div>

        {library.reloadReport ? (
          <div className="space-y-2 rounded border border-border p-2">
            <p className="do-label">Reload report</p>
            <ReloadReportView report={library.reloadReport} />
            <Button
              onClick={() => {
                useLibraryStore.getState().dismissReloadReport();
              }}
            >
              Dismiss
            </Button>
          </div>
        ) : null}
      </div>
    </Dialog>
  );
}
