/**
 * Settings panel: destination format, change summary, loss contract, the primary codec
 * parameters, and every secondary section behind a collapsed header.
 *
 * Everything the panel writes goes through `useSettingsStore`, so a change is one undo
 * step, honours the Basic/Advanced tier, and either edits the batch default or the
 * per-item overrides for the current selection depending on the override switch. Mixed
 * values across a multi-item selection are indicated, never silently collapsed.
 *
 * Validation is not decorative: after every settled change the panel calls
 * `validate_settings` for the selected items and renders the returned errors, warnings
 * and change summary — including the effective contract, which the backend may downgrade
 * from the requested one with an explanation.
 *
 * ## Information load (owner's correction to the identity proposal)
 *
 * The panel no longer tries to expose eight settings at once. At rest it shows, top to
 * bottom: the destination format, the two mode switches, the change summary, the loss
 * contract as a closed selector, and the format's primary parameters (the basic tier of its
 * first schema group, as label · value · unit · slider). Everything else — the remaining
 * codec groups, locks, geometry, colour, metadata, preprocessing, masks — is a collapsed
 * section whose header carries a short readout (a count or the current value) so a closed
 * section still says what it holds. Nothing was removed; `copy-budget.test.tsx` reports the
 * visible word count and the explanatory prose separately.
 *
 * ## Copy budget (UI contract § 10)
 *
 *  · the format-switch, Advanced and override explanations are behind the header's ⓘ;
 *  · `migrate_settings`' migration notes are an "N changes" disclosure, not a bullet list;
 *  · the change summary is chips: the effective contract (its definition behind the ⓘ), one
 *    chip per category with the "discards" glyph where the backend says the change is lossy,
 *    and the backend's own one-line summaries behind an "N changes" disclosure;
 *  · warnings and contract notes are counted disclosures; **blocking errors keep their
 *    one-line message inline**, because an error you have to open is an error you miss;
 *  · the Explain toggle in the header turns on a one-sentence effect under each control and
 *    persists. It is off by default.
 */
import { useEffect, useMemo } from "react";
import { MessageSquareText, Redo2, RotateCcw, Undo2 } from "lucide-react";
import type { CapabilityRegistry, FormatCapability } from "../../bindings/capability";
import type { ChangeSummary, ExportSettings } from "../../bindings/settings";
import type { ImageInfo } from "../../bindings/inspect";
import { CONTRACT_INFO, FORMAT_LABELS } from "../../lib/format";
import { ENCODE_FORMATS, type EncodeFormat } from "../../settings/defaults";
import { useAppStore } from "../../store/app-store";
import { useQueueStore } from "../../store/queue-store";
import { editedFormat, editTargets, useSettingsStore, type MixedValue } from "../../store/settings-store";
import {
  Badge,
  Button,
  countLabel,
  Disclosure,
  Explanation,
  IconButton,
  InfoAffordance,
  NoteList,
  NotesDisclosure,
  Section,
} from "../ui/primitives";
import { DiscardsMark, SelectField, ToggleField, type Option } from "../ui/fields";
import { CodecAccordion, hiddenAdvancedCount } from "./CodecAccordion";
import {
  ColorSection,
  ContractField,
  GeometrySection,
  LocksSection,
  MasksSection,
  MetadataSection,
  PreprocessSection,
  type SectionProps,
} from "./sections";

/** Debounce before revalidating, so dragging a slider does not fire a call per frame. */
const VALIDATE_DEBOUNCE_MS = 250;

/** Why a destination format cannot be selected in this build, or `null` when it can. */
export function encodeBlockReason(
  registry: CapabilityRegistry | null,
  format: EncodeFormat,
): { blocked: true; reason: string } | { blocked: false; gate: string | null } {
  if (!registry) {
    return {
      blocked: true,
      reason: "The capability registry has not been read, so no destination can be offered yet.",
    };
  }
  const capability: FormatCapability | undefined = registry.formats.find((f) => f.format === format);
  if (!capability) {
    return { blocked: true, reason: `This build's registry lists no contract for ${FORMAT_LABELS[format]}.` };
  }
  if (!capability.encode) {
    const variants = capability.unsupported_variants.join("; ");
    return {
      blocked: true,
      reason: variants
        ? `No engine in this build encodes ${FORMAT_LABELS[format]}: ${variants}`
        : `No engine in this build encodes ${FORMAT_LABELS[format]}.`,
    };
  }
  return { blocked: false, gate: capability.encode_gate ?? null };
}

export function SettingsPanel(): React.ReactNode {
  const advanced = useAppStore((s) => s.advancedMode);
  const setAdvanced = useAppStore((s) => s.setAdvancedMode);
  const explain = useAppStore((s) => s.explainMode);
  const setExplain = useAppStore((s) => s.setExplainMode);
  const registry = useAppStore((s) => s.registry);
  const selection = useQueueStore((s) => s.selection);
  const items = useQueueStore((s) => s.items);
  const settings = useSettingsStore();

  const targets = useMemo(() => editTargets(settings, selection), [settings, selection]);
  const format = editedFormat(settings, selection);
  const primaryId = selection[0] ?? null;
  const effective = settings.effective(settings.overrideMode ? primaryId : null);
  const info: ImageInfo | null = useMemo(
    () => items.find((i) => i.id === primaryId)?.info ?? null,
    [items, primaryId],
  );

  const read = useMemo<SectionProps["read"]>(
    () =>
      (path: string): MixedValue<unknown> =>
        settings.readAcross(selection, path),
    [settings, selection],
  );
  const write = useMemo<SectionProps["write"]>(
    () => (path, value, label) => {
      settings.setParam(targets, path, value, label);
    },
    [settings, targets],
  );
  const resetSection = useMemo<SectionProps["resetSection"]>(
    () => (section) => {
      settings.resetSection(targets, section);
    },
    [settings, targets],
  );

  // Revalidate the selected items after each settled change. Nothing here fabricates a
  // verdict: with no selection there is no source to validate against, and the panel
  // says so instead of showing a green tick.
  useEffect(() => {
    if (selection.length === 0) return;
    const timer = setTimeout(() => {
      void useSettingsStore.getState().validate(selection);
    }, VALIDATE_DEBOUNCE_MS);
    return () => {
      clearTimeout(timer);
    };
  }, [selection, settings.base, settings.overrides]);

  const formatOptions: ReadonlyArray<Option<EncodeFormat>> = useMemo(
    () =>
      ENCODE_FORMATS.map((f): Option<EncodeFormat> => {
        const status = encodeBlockReason(registry, f);
        const note = status.blocked ? status.reason : status.gate;
        return {
          value: f,
          label: FORMAT_LABELS[f],
          disabled: status.blocked,
          ...(note === null ? {} : { note }),
        };
      }),
    [registry],
  );

  const sectionProps: SectionProps = {
    settings: effective,
    info,
    registry,
    advanced,
    read,
    write,
    resetSection,
  };

  const validation = primaryId === null ? undefined : settings.validation[primaryId];
  const hiddenAdvanced = advanced ? 0 : hiddenAdvancedCount(format);

  return (
    <section
      aria-label="Export settings"
      data-shortcut-zone="settings"
      className="flex h-full min-h-0 flex-col bg-panel"
    >
      <header className="flex shrink-0 items-center gap-1 px-3 pt-2.5 pb-1">
        <h2 className="do-section-title">Export settings</h2>
        <InfoAffordance label="Export settings" side="bottom">
          <Explanation title="Destination format.">
            Switching format runs <span className="font-mono">migrate_settings</span> in the backend, which
            reports every parameter it carried across, changed or dropped. Formats this build cannot write are
            listed but not selectable, with the reason attached.
          </Explanation>
          <Explanation title="Advanced.">
            Basic hides advanced parameters but never hides that they exist: each closed section counts what
            it is holding back.
          </Explanation>
          <Explanation title="Selected only.">
            {selection.length === 0
              ? "Inert until an item is selected: nothing is selected, so there is no item to override. "
              : ""}
            {settings.overrideMode
              ? `Changes write per-item overrides for ${String(selection.length)} selected item(s). The batch default is untouched.`
              : "Changes write the batch default that every item without an override follows."}
          </Explanation>
        </InfoAffordance>
        <div className="flex-1" />
        {/*
          The Explain toggle (UI contract § 10). Off by default and persisted; when on it
          adds the one-sentence effect under each control — still not the full paragraph,
          which stays behind each control's ⓘ.
        */}
        <IconButton
          label={
            explain
              ? "Explain: on — a one-sentence effect under each control. Click to turn it off."
              : "Explain: off — click to show a one-sentence effect under each control."
          }
          icon={<MessageSquareText size={14} />}
          pressed={explain}
          onClick={() => {
            setExplain(!explain);
          }}
        />
        <IconButton
          label={
            settings.history.undoLabel === null
              ? "Undo (nothing to undo)"
              : `Undo: ${settings.history.undoLabel}`
          }
          icon={<Undo2 size={14} />}
          disabled={settings.history.past.length === 0}
          onClick={settings.undo}
        />
        <IconButton
          label={
            settings.history.redoLabel === null
              ? "Redo (nothing to redo)"
              : `Redo: ${settings.history.redoLabel}`
          }
          icon={<Redo2 size={14} />}
          disabled={settings.history.future.length === 0}
          onClick={settings.redo}
        />
        <IconButton
          label="Reset every section to its documented defaults"
          icon={<RotateCcw size={14} />}
          onClick={() => {
            useSettingsStore.getState().transact("Reset all settings", () => {
              const store = useSettingsStore.getState();
              for (const section of ["geometry", "color", "metadata", "preprocess", "locks"] as const) {
                store.resetSection(targets, section);
              }
            });
          }}
        />
      </header>

      <div className="min-h-0 flex-1 overflow-auto">
        <div className="space-y-2 px-3 pt-1 pb-3">
          <SelectField<EncodeFormat>
            chrome={{
              label: "Destination format",
              mixed: read("encode.format").mixed,
              explain: "Switching format migrates the parameters and reports what changed.",
            }}
            value={format}
            options={formatOptions}
            onChange={(next) => {
              void useSettingsStore.getState().switchFormat(targets, next);
            }}
          />

          {/*
            Migration notes are backend output, so § 10 shows them as a count with a
            disclosure. The chip is deliberately worded as a change, not as "notes": a format
            switch that dropped a parameter is a thing that happened, not a footnote.
          */}
          {settings.migrationNotes.length > 0 ? (
            <Disclosure
              summary={`${countLabel(settings.migrationNotes.length, "change")} from the format switch`}
              tone="warn"
            >
              <NoteList notes={settings.migrationNotes} />
            </Disclosure>
          ) : null}

          <div className="grid grid-cols-2 gap-x-4">
            <ToggleField
              chrome={{
                label: "Advanced",
                explain: "Basic hides advanced parameters; each section still counts what it hides.",
                ...(hiddenAdvanced > 0
                  ? {
                      action: <span className="sr-only">{hiddenAdvanced} advanced parameters hidden</span>,
                    }
                  : {}),
              }}
              checked={advanced}
              onChange={setAdvanced}
            />
            <ToggleField
              chrome={{
                label: "Selected only",
                // Inert without a selection; the reason is on the header's ⓘ ("Selected
                // only.") rather than as a chip, because the chip does not fit beside a
                // half-width label and the ⓘ is the reachable place for it anyway.
                disabled: selection.length === 0,
                explain: settings.overrideMode
                  ? `Changes write per-item overrides for ${String(selection.length)} selected item(s).`
                  : "Changes write the batch default.",
              }}
              checked={settings.overrideMode}
              onChange={settings.setOverrideMode}
            />
          </div>

          {settings.overrideMode && selection.length > 0 ? (
            <Button
              icon={<RotateCcw size={12} />}
              onClick={() => {
                settings.clearOverrides(selection);
              }}
            >
              Drop overrides for the selection
            </Button>
          ) : null}
        </div>

        <ValidationReport
          validation={validation}
          validating={settings.validating}
          selectionSize={selection.length}
          requestedContract={effective.contract}
        />

        {/* Primary controls: the contract as a closed selector, then the first codec group. */}
        <div className="space-y-2.5 border-t border-border px-3 pt-2.5 pb-3">
          <ContractField {...sectionProps} />
        </div>
        <CodecAccordion
          format={format}
          params={effective.encode}
          registry={registry}
          advanced={advanced}
          read={read}
          write={write}
          resetGroup={(group) => {
            settings.resetGroup(targets, group);
          }}
          {...(settings.overrideMode && selection.length > 0
            ? { overrideMarker: <Badge tone="accent">Override</Badge> }
            : {})}
        />

        <LocksSection {...sectionProps} />
        <GeometrySection {...sectionProps} />
        <ColorSection {...sectionProps} />
        <MetadataSection {...sectionProps} />
        <PreprocessSection {...sectionProps} />
        <MasksSection
          itemId={primaryId}
          masks={settings.masksFor(primaryId)}
          onChange={(masks) => {
            if (primaryId !== null) settings.setMasks(primaryId, masks);
          }}
          onRemove={(regionId) => {
            if (primaryId !== null) settings.removeMaskRegion(primaryId, regionId);
          }}
        />
      </div>
    </section>
  );
}

/* ------------------------------------------------------------ validation --- */

/**
 * The change summary: chips plus a one-line effective-contract readout (§ 10).
 *
 * One chip per category, in the backend's order; a category that discards information
 * carries the "discards" glyph inside the chip and the warn tone, and every chip's tooltip is
 * the backend's own one-line summary for that category. The summaries are also listed in
 * full behind an "N changes" disclosure, so the sentence behind each chip is one click away
 * rather than on screen eleven times.
 */
export function ChangeSummaryList({ summary }: { summary: ChangeSummary }): React.ReactNode {
  const contract = CONTRACT_INFO[summary.effective_contract];
  const lossy = summary.entries.filter((e) => e.lossy).length;
  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="text-xs text-fg-muted">Effective</span>
        <Badge tone={summary.effective_contract === "visually_similar_lossy" ? "warn" : "ok"}>
          {contract.label}
        </Badge>
        <InfoAffordance label={contract.label}>
          <Explanation>{contract.definition}</Explanation>
        </InfoAffordance>
      </div>
      <NotesDisclosure notes={summary.contract_notes} tone="warn" />
      {summary.entries.length === 0 ? (
        <p className="do-hint text-xs">No change to the decoded image.</p>
      ) : (
        <>
          <ul className="flex flex-wrap gap-x-3 gap-y-1" aria-label="Change categories">
            {summary.entries.map((entry) => (
              <li key={`${entry.category}:${entry.summary}`}>
                <Badge
                  tone={entry.lossy ? "warn" : "neutral"}
                  title={`${entry.summary}${entry.lossy ? " — discards information." : ""}`}
                >
                  {entry.lossy ? <DiscardsMark compact /> : null}
                  {entry.category}
                </Badge>
              </li>
            ))}
          </ul>
          <Disclosure
            summary={`${countLabel(summary.entries.length, "change")}${lossy > 0 ? ` · ${String(lossy)} discard` : ""}`}
          >
            <NoteList notes={summary.entries.map((entry) => `${entry.category}: ${entry.summary}`)} />
          </Disclosure>
        </>
      )}
    </div>
  );
}

function ValidationReport({
  validation,
  validating,
  selectionSize,
  requestedContract,
}: {
  validation:
    | {
        changes: ChangeSummary;
        errors: readonly { message: string; suggestion?: string | null }[];
        warnings: readonly string[];
      }
    | undefined;
  validating: boolean;
  selectionSize: number;
  requestedContract: ExportSettings["contract"];
}): React.ReactNode {
  const sectionInfo = (
    <Explanation>
      A change summary describes what happens to one <em>specific</em> source, so it is produced by validating
      these settings against the selected item. With a multi-item selection the first item&rsquo;s summary is
      shown; each item is validated separately and the rest appear in the export dialog.
    </Explanation>
  );

  if (selectionSize === 0) {
    // Empty state: one line, one action — the action lives in the queue panel's own
    // "Add files", so this state offers only the line § 10 allows.
    return (
      <Section
        title="Change summary"
        info={sectionInfo}
        note="Select a queued item to validate."
        className="border-t border-border"
      />
    );
  }
  if (!validation) {
    return (
      <Section
        title="Change summary"
        info={sectionInfo}
        className="border-t border-border"
        action={validating ? <Badge tone="neutral">Validating…</Badge> : null}
        note={validating ? undefined : "Not validated yet."}
      />
    );
  }
  const downgraded = validation.changes.effective_contract !== requestedContract;
  return (
    <Section
      title="Change summary"
      info={sectionInfo}
      className="border-t border-border"
      action={
        <div className="flex items-center gap-1.5">
          {selectionSize > 1 ? <Badge tone="neutral">First of {selectionSize}</Badge> : null}
          {validating ? <Badge tone="neutral">Revalidating…</Badge> : null}
        </div>
      }
    >
      {/*
        § 10 keeps a *blocking* error's one-line message inline: an error behind a
        disclosure is an error the user does not read. Suggestions and any second error
        stay with it, because this is the state that stops an export.
      */}
      {validation.errors.length > 0 ? (
        <div role="alert" className="space-y-1 rounded border border-err/50 p-2">
          <p className="text-xs font-semibold text-err">Cannot be exported</p>
          {validation.errors.map((error) => (
            <div key={error.message}>
              <p className="text-xs text-fg">{error.message}</p>
              {error.suggestion ? <p className="do-hint">{error.suggestion}</p> : null}
            </div>
          ))}
        </div>
      ) : null}
      <NotesDisclosure notes={validation.warnings} noun="warning" tone="warn" />
      {downgraded ? (
        <div className="flex flex-wrap items-center gap-1.5">
          <Badge tone="warn">Contract downgraded</Badge>
          <InfoAffordance label="Contract downgraded">
            <Explanation tone="warn">
              You asked for “{CONTRACT_INFO[requestedContract].label}”; validation reports “
              {CONTRACT_INFO[validation.changes.effective_contract].label}” for this source and these
              settings.
            </Explanation>
          </InfoAffordance>
        </div>
      ) : null}
      <ChangeSummaryList summary={validation.changes} />
    </Section>
  );
}
