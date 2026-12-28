/**
 * Presets: list, apply, save, rename, delete, import and export.
 *
 * A preset that this build cannot honour is listed with the validation report the backend
 * returned — missing engine, gated encoder, unknown settings — and cannot be applied.
 * Presets are never silently substituted or partially applied.
 */
import { useEffect, useState } from "react";
import { Download, Pencil, Plus, Trash2, Upload } from "lucide-react";
import type { Preset, PresetValidation } from "../../bindings/preset";
import { FORMAT_LABELS } from "../../lib/format";
import { isEncodeFormat } from "../../settings/defaults";
import { useAppStore } from "../../store/app-store";
import { useLibraryStore } from "../../store/library-store";
import { useSettingsStore } from "../../store/settings-store";
import { Dialog } from "../ui/overlays";
import {
  Badge,
  Button,
  ErrorState,
  Explanation,
  InfoAffordance,
  LoadingState,
  Separator,
} from "../ui/primitives";
import { TextField } from "../ui/fields";

function ValidationNotes({ validation }: { validation: PresetValidation | undefined }): React.ReactNode {
  if (!validation) return null;
  const has =
    validation.errors.length > 0 ||
    validation.warnings.length > 0 ||
    validation.unknown_settings.length > 0 ||
    validation.migrated_from !== null;
  if (!has) return null;
  return (
    <div className="mt-1 space-y-1">
      {validation.errors.map((e) => (
        <p key={e} className="do-hint text-err">
          {e}
        </p>
      ))}
      {validation.warnings.map((w) => (
        <p key={w} className="do-hint text-warn">
          {w}
        </p>
      ))}
      {validation.migrated_from !== null ? (
        <p className="do-hint">Migrated from schema version {validation.migrated_from} when it was read.</p>
      ) : null}
      {validation.unknown_settings.length > 0 ? (
        <details className="do-hint">
          <summary className="cursor-pointer select-none">
            {validation.unknown_settings.length} unknown setting(s) in the file were ignored
          </summary>
          <ul className="mt-1 list-disc space-y-0.5 pl-4 font-mono">
            {validation.unknown_settings.map(([path, value]) => (
              <li key={path}>
                {path} = {value}
              </li>
            ))}
          </ul>
        </details>
      ) : null}
    </div>
  );
}

function PresetRow({
  preset,
  validation,
  onApply,
}: {
  preset: Preset;
  validation: PresetValidation | undefined;
  onApply: (preset: Preset) => void;
}): React.ReactNode {
  const [renaming, setRenaming] = useState(false);
  const [name, setName] = useState(preset.name);
  const [description, setDescription] = useState(preset.description);
  const blocked = (validation?.errors.length ?? 0) > 0;
  const format = preset.settings.encode.format;

  return (
    <li className="border-b border-border px-4 py-2.5 last:border-b-0">
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-xs font-semibold text-fg">{preset.name}</span>
            {preset.builtin ? <Badge tone="neutral">built in</Badge> : null}
            <Badge tone="accent">{isEncodeFormat(format) ? FORMAT_LABELS[format] : format}</Badge>
            {blocked ? <Badge tone="err">unusable in this build</Badge> : null}
          </div>
          <p className="do-hint mt-0.5">{preset.description || "No description."}</p>
          <ValidationNotes validation={validation} />
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <Button
            variant="primary"
            disabled={blocked}
            onClick={() => {
              onApply(preset);
            }}
          >
            Apply
          </Button>
          <Button
            icon={<Pencil size={12} />}
            disabled={preset.builtin}
            onClick={() => {
              setRenaming((v) => !v);
            }}
          >
            Rename
          </Button>
          <Button
            icon={<Download size={12} />}
            onClick={() => {
              void useLibraryStore.getState().exportPreset(preset.id);
            }}
          >
            Export
          </Button>
          <Button
            variant="danger"
            icon={<Trash2 size={12} />}
            disabled={preset.builtin}
            onClick={() => {
              void useLibraryStore.getState().deletePreset(preset.id);
            }}
          >
            Delete
          </Button>
        </div>
      </div>
      {renaming ? (
        <div className="mt-2 space-y-2 rounded border border-border bg-elev p-2">
          <TextField chrome={{ label: "Name" }} value={name} onChange={setName} />
          <TextField chrome={{ label: "Description" }} value={description} onChange={setDescription} />
          <Button
            variant="primary"
            onClick={() => {
              void useLibraryStore.getState().renamePreset(preset.id, name, description);
              setRenaming(false);
            }}
          >
            Save changes
          </Button>
        </div>
      ) : null}
    </li>
  );
}

export function PresetsDialog(): React.ReactNode {
  const open = useAppStore((s) => s.dialog === "presets");
  const openDialog = useAppStore((s) => s.openDialog);
  const library = useLibraryStore();
  const base = useSettingsStore((s) => s.base);
  const applyPreset = useSettingsStore((s) => s.applyPreset);
  const appliedPreset = useSettingsStore((s) => s.appliedPreset);
  const [newName, setNewName] = useState("");
  const [newDescription, setNewDescription] = useState("");

  useEffect(() => {
    if (open) void useLibraryStore.getState().loadPresets();
  }, [open]);

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        openDialog(next ? "presets" : null);
      }}
      title="Presets"
      description="Named, versioned export settings. Applying one replaces the batch default and clears per-item overrides."
      width="60rem"
    >
      <div className="space-y-3 p-4 pb-0">
        {library.presetError ? <ErrorState error={library.presetError} /> : null}
        {library.lastImport ? (
          <div className="rounded border border-accent/45 p-2">
            <p className="do-label">Imported “{library.lastImport.preset.name}”</p>
            <ValidationNotes validation={library.lastImport.validation} />
            <Button
              className="mt-1"
              onClick={() => {
                useLibraryStore.getState().dismissImport();
              }}
            >
              Dismiss
            </Button>
          </div>
        ) : null}
        {appliedPreset ? (
          <div className="flex flex-wrap items-center gap-1.5">
            <Badge tone="accent">Applied: {appliedPreset.name}</Badge>
            <InfoAffordance label="Applied preset">
              <Explanation tone="info">
                Changing any parameter afterwards leaves the preset file untouched — save a new preset to keep
                the change.
              </Explanation>
            </InfoAffordance>
          </div>
        ) : null}

        <div className="space-y-2 rounded border border-border p-2">
          <p className="do-label">Save the current settings as a preset</p>
          <TextField
            chrome={{ label: "Name" }}
            value={newName}
            onChange={setNewName}
            placeholder="e.g. Web hero images"
          />
          <TextField chrome={{ label: "Description" }} value={newDescription} onChange={setNewDescription} />
          <Button
            variant="primary"
            icon={<Plus size={12} />}
            disabled={newName.trim().length === 0}
            onClick={() => {
              void useLibraryStore
                .getState()
                .savePreset(newName.trim(), newDescription.trim(), base)
                .then(() => {
                  setNewName("");
                  setNewDescription("");
                });
            }}
          >
            Save preset
          </Button>
        </div>
        <Separator />
      </div>

      {library.loadingPresets ? (
        <LoadingState label="Reading presets…" />
      ) : library.presets.length === 0 ? (
        <p className="do-hint p-4">No presets are stored yet.</p>
      ) : (
        <ul>
          {library.presets.map((preset) => (
            <PresetRow
              key={preset.id}
              preset={preset}
              validation={library.validations[preset.id]}
              onApply={(p) => {
                applyPreset(p);
                openDialog(null);
              }}
            />
          ))}
        </ul>
      )}

      <div className="flex gap-2 p-4">
        <Button
          icon={<Upload size={12} />}
          onClick={() => {
            void useLibraryStore.getState().importPreset();
          }}
        >
          Import a preset file…
        </Button>
      </div>
    </Dialog>
  );
}
