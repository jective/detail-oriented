/**
 * Codec-specific parameters, generated from the `EncodeParams` variant for the current
 * destination format.
 *
 * Progressive disclosure (owner's correction to the identity proposal): the panel at rest
 * shows the **primary controls only** — the basic-tier fields of the format's first schema
 * group, rendered flat under the loss contract — and every other group is a collapsed
 * accordion section with its own reset. Fields marked `advanced` appear only in Advanced
 * mode; each closed section still says how many it is holding back ("+4 advanced"), so
 * Basic mode never silently conceals that more exists (contract § 3.3).
 */
import { useMemo, useState } from "react";
import { RotateCcw } from "lucide-react";
import type { CapabilityRegistry } from "../../bindings/capability";
import type { EncodeParams } from "../../bindings/params";
import type { EncodeFormat } from "../../settings/defaults";
import { FORMAT_SCHEMA, type FieldSpec } from "../../settings/schema";
import { Button, IconButton } from "../ui/primitives";
import { Accordion, AccordionSection } from "../ui/overlays";
import { useAppStore } from "../../store/app-store";
import { deflatePatch, ParameterControl, qualityKindPatch } from "./ParameterControl";

export type CodecAccordionProps = {
  format: EncodeFormat;
  params: EncodeParams;
  registry: CapabilityRegistry | null;
  advanced: boolean;
  /** Reads a parameter across the current edit targets. */
  read: (path: string) => { mixed: false; value: unknown } | { mixed: true; values: unknown[] };
  /** Writes a parameter to the current edit targets. */
  write: (path: string, value: unknown, label: string) => void;
  /** Resets one group to its documented defaults as a single undo step. */
  resetGroup: (group: string) => void;
  /** True when the selection has per-item overrides for this format's parameters. */
  overrideMarker?: React.ReactNode;
};

/** Number of advanced-tier codec fields Basic mode hides for this format. */
export function hiddenAdvancedCount(format: EncodeFormat): number {
  return FORMAT_SCHEMA[format].fields.filter((f) => f.tier === "advanced").length;
}

export function CodecAccordion({
  format,
  params,
  registry,
  advanced,
  read,
  write,
  resetGroup,
  overrideMarker,
}: CodecAccordionProps): React.ReactNode {
  const schema = FORMAT_SCHEMA[format];
  const [open, setOpen] = useState<string[]>([]);

  const byGroup = useMemo(() => {
    const map = new Map<string, FieldSpec[]>();
    for (const group of schema.groups) map.set(group, []);
    for (const field of schema.fields) {
      const list = map.get(field.group);
      if (list) list.push(field);
    }
    return map;
  }, [schema]);

  const renderField = (field: FieldSpec): React.ReactNode => (
    <ParameterControl
      key={field.key}
      format={format}
      field={field}
      registry={registry}
      params={params}
      read={read(`encode.${field.key}`)}
      {...(overrideMarker ? { action: overrideMarker } : {})}
      onChange={(value, label) => {
        // Discriminated-union tags need the sibling field rebuilt too, so the
        // whole variant is written as one change.
        if (field.key === "quality.kind" && typeof value === "string") {
          write("encode.quality", qualityKindPatch(value), label);
          return;
        }
        if (field.key.endsWith("deflate.kind") && typeof value === "string") {
          write(`encode.${field.key.replace(/\.kind$/, "")}`, deflatePatch(value), label);
          return;
        }
        write(`encode.${field.key}`, value, label);
      }}
    />
  );

  const primaryGroup = schema.groups[0];
  const primaryFields = primaryGroup === undefined ? [] : (byGroup.get(primaryGroup) ?? []);
  const primaryBasic = primaryFields.filter((f) => f.tier === "basic");
  const primaryAdvanced = primaryFields.filter((f) => f.tier === "advanced");

  // The primary group's advanced fields become their own collapsed section, so the flat
  // primary list never grows when Advanced is switched on.
  const sections: Array<{ key: string; title: string; group: string; fields: FieldSpec[] }> = [];
  if (primaryGroup !== undefined && primaryAdvanced.length > 0) {
    sections.push({
      key: `${primaryGroup}:advanced`,
      title: `${primaryGroup} · advanced`,
      group: primaryGroup,
      fields: primaryAdvanced,
    });
  }
  for (const group of schema.groups.slice(1)) {
    const fields = byGroup.get(group) ?? [];
    if (fields.length > 0) sections.push({ key: group, title: group, group, fields });
  }

  return (
    <>
      {primaryBasic.length > 0 ? (
        <div className="space-y-2.5 px-3 pb-3" data-testid="primary-parameters">
          {primaryBasic.map(renderField)}
        </div>
      ) : null}
      <Accordion value={open} onValueChange={setOpen}>
        {sections.map((section) => {
          const visible = section.fields.filter((f) => advanced || f.tier === "basic");
          const hidden = section.fields.length - visible.length;
          if (visible.length === 0 && hidden === 0) return null;
          return (
            <AccordionSection
              key={section.key}
              value={section.key}
              title={section.title}
              badge={
                hidden > 0 && !advanced ? (
                  <span
                    className="text-2xs text-fg-subtle"
                    title={`${String(hidden)} advanced parameters in this section are hidden in Basic mode.`}
                  >
                    +{hidden} advanced
                  </span>
                ) : (
                  <span className="text-2xs text-fg-subtle">{visible.length}</span>
                )
              }
              action={
                <IconButton
                  label={`Reset the ${section.group} section to its documented defaults`}
                  icon={<RotateCcw size={12} />}
                  onClick={() => {
                    resetGroup(section.group);
                  }}
                />
              }
            >
              {visible.length === 0 ? (
                // One line plus one action (§ 10), instead of the sentence that was here.
                <div className="flex items-center gap-2">
                  <p className="do-hint">All advanced.</p>
                  <Button
                    onClick={() => {
                      useAppStore.getState().setAdvancedMode(true);
                    }}
                  >
                    Show advanced
                  </Button>
                </div>
              ) : (
                visible.map(renderField)
              )}
            </AccordionSection>
          );
        })}
      </Accordion>
    </>
  );
}
