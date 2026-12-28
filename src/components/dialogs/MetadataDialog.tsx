/**
 * Metadata inspector.
 *
 * Left: what the source actually carries, block by block, with the parsed key/value
 * preview the inspection returned. Right: what the selected metadata policy will do to it,
 * and which blocks the destination format can carry at all. Nothing is guessed — a field
 * the inspector could not parse is shown as an unparsed block of N bytes rather than being
 * omitted or invented.
 */
import { useEffect, useMemo } from "react";
import type { MetadataKind } from "../../bindings/capability";
import type { MetadataBlock } from "../../bindings/inspect";
import { formatBytes, formatDimensions, FORMAT_LABELS, UNKNOWN } from "../../lib/format";
import { METADATA_COPY, METADATA_POLICY_INFO } from "../../settings/section-docs";
import { isEncodeFormat } from "../../settings/defaults";
import { useAppStore } from "../../store/app-store";
import { useQueueStore } from "../../store/queue-store";
import { useSettingsStore } from "../../store/settings-store";
import { Dialog } from "../ui/overlays";
import {
  Badge,
  Button,
  DataRow,
  Disclosure,
  Explanation,
  LoadingState,
  NoteList,
  Section,
} from "../ui/primitives";

const KIND_LABELS: Record<MetadataKind, string> = {
  exif: "EXIF",
  xmp: "XMP",
  iptc: "IPTC",
  icc: "ICC profile",
  cicp: "CICP signalling",
  native_text: "Native text chunks",
  thumbnail: "Embedded thumbnail",
  gain_map: "Gain map",
};

function BlockCard({ block }: { block: MetadataBlock }): React.ReactNode {
  const preview = block.preview ?? [];
  return (
    <div className="space-y-1 rounded border border-border p-2">
      <div className="flex items-baseline justify-between gap-2">
        <span className="text-xs font-semibold text-fg">{KIND_LABELS[block.kind]}</span>
        <span className="font-mono text-2xs text-fg-muted">{formatBytes(block.bytes)}</span>
      </div>
      {preview.length === 0 ? (
        <p
          className="do-hint"
          title="Its bytes are still present and are what the policy acts on; write a sidecar to keep a full record."
        >
          No key/value preview was parsed.
        </p>
      ) : (
        <dl>
          {preview.map(([key, value]) => (
            <DataRow key={key} label={key} mono>
              {value}
            </DataRow>
          ))}
        </dl>
      )}
    </div>
  );
}

export function MetadataDialog(): React.ReactNode {
  const open = useAppStore((s) => s.dialog === "metadata");
  const openDialog = useAppStore((s) => s.openDialog);
  const registry = useAppStore((s) => s.registry);
  const selection = useQueueStore((s) => s.selection);
  const items = useQueueStore((s) => s.items);
  const runtime = useQueueStore((s) => s.runtime);
  const settings = useSettingsStore();

  const itemId = selection[0] ?? null;
  const item = useMemo(() => items.find((i) => i.id === itemId) ?? null, [items, itemId]);
  const info = item?.info ?? null;
  const inspecting = itemId !== null && (runtime[itemId]?.inspecting ?? false);

  // Inspecting is what produces the metadata blocks, so open with one in flight rather
  // than showing an empty inspector for a file that has simply never been read.
  useEffect(() => {
    if (open && itemId !== null && !info && !inspecting) {
      void useQueueStore.getState().inspect(itemId);
    }
  }, [open, itemId, info, inspecting]);

  const effective = settings.effective(itemId);
  const policy = effective.metadata.policy;
  const policyInfo = METADATA_POLICY_INFO[policy.policy];
  const destination = effective.encode.format;
  const carriable: MetadataKind[] = useMemo(() => {
    const capability = registry?.formats.find((f) => f.format === destination);
    return capability?.encode?.metadata ?? [];
  }, [registry, destination]);

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        openDialog(next ? "metadata" : null);
      }}
      title="Metadata inspector"
      description="What the source carries, and what these settings will do with it."
      width="66rem"
    >
      {itemId === null ? (
        <Explanation className="p-4" tone="warn">
          Select a queued item to inspect its metadata.
        </Explanation>
      ) : inspecting ? (
        <LoadingState label="Inspecting the source…" />
      ) : !info ? (
        <div className="p-4">
          <Explanation tone="warn">This file has not been inspected yet.</Explanation>
          <Button
            className="mt-2"
            onClick={() => {
              void useQueueStore.getState().inspect(itemId);
            }}
          >
            Inspect now
          </Button>
        </div>
      ) : (
        <div className="grid gap-0 lg:grid-cols-2">
          <div className="border-border lg:border-r">
            <Section title="Source">
              <dl>
                <DataRow label="File">{item?.display_name ?? itemId}</DataRow>
                <DataRow label="Format" mono>
                  {FORMAT_LABELS[info.format]} — {info.variant}
                </DataRow>
                <DataRow label="Inspected by" mono>
                  {info.inspected_by}
                </DataRow>
                <DataRow label="Stored size" mono>
                  {formatDimensions(info.width, info.height)}
                </DataRow>
                <DataRow label="Orientation" mono>
                  {info.orientation ?? "not tagged"}
                </DataRow>
                <DataRow label="Density" mono>
                  {info.density
                    ? `${String(info.density.x)} × ${String(info.density.y)} per ${info.density.unit}`
                    : "not recorded"}
                </DataRow>
                <DataRow label="Pixel model" mono>
                  {info.pixel_model} · {info.channels} channels · {info.precision}
                </DataRow>
                <DataRow label="Alpha" mono>
                  {info.alpha}
                </DataRow>
                <DataRow label="Frames or pages" mono>
                  {info.frames.length} {info.is_animation ? "(animation)" : "(pages/stills)"}
                </DataRow>
                <DataRow label="File digest" mono>
                  {info.file_digest}
                </DataRow>
              </dl>
              {info.warnings.length > 0 ? (
                <ul className="do-hint list-disc space-y-0.5 pl-4 text-warn">
                  {info.warnings.map((w) => (
                    <li key={w}>{w}</li>
                  ))}
                </ul>
              ) : null}
            </Section>

            <Section title="Embedded ICC profile">
              {info.icc ? (
                <dl>
                  <DataRow label="Description">{info.icc.description ?? "no description tag"}</DataRow>
                  <DataRow label="Colour space" mono>
                    {info.icc.color_space ?? UNKNOWN}
                  </DataRow>
                  <DataRow label="Class" mono>
                    {info.icc.class ?? UNKNOWN}
                  </DataRow>
                  <DataRow label="Version" mono>
                    {info.icc.version ?? UNKNOWN}
                  </DataRow>
                  <DataRow label="Size" mono>
                    {formatBytes(info.icc.bytes)}
                  </DataRow>
                  <DataRow label="Digest" mono>
                    {info.icc.digest}
                  </DataRow>
                  <DataRow label="Parseable">
                    <Badge tone={info.icc.parseable ? "ok" : "err"}>
                      {info.icc.parseable ? "LittleCMS opened it" : "LittleCMS could not open it"}
                    </Badge>
                  </DataRow>
                </dl>
              ) : (
                <p className="do-hint" title="The colour section decides how untagged data is interpreted.">
                  No ICC profile is embedded.
                </p>
              )}
            </Section>

            <Section title={`Metadata blocks (${String(info.metadata.length)})`}>
              {info.metadata.length === 0 ? (
                <p className="do-hint">The inspector found no metadata blocks in this file.</p>
              ) : (
                <div className="space-y-2">
                  {info.metadata.map((block) => (
                    <BlockCard key={block.kind} block={block} />
                  ))}
                </div>
              )}
            </Section>
          </div>

          <div>
            <Section title="What these settings will do">
              <div className="flex flex-wrap items-center gap-2">
                <Badge tone="accent">{policyInfo.label}</Badge>
                {effective.locks.metadata ? <Badge tone="warn">metadata locked</Badge> : null}
              </div>
              <p className="do-hint">{policyInfo.note}</p>
              <Disclosure
                summary={`Keeps ${String(policyInfo.keeps.length)} · drops ${String(policyInfo.drops.length)}`}
              >
                <div className="grid gap-2 md:grid-cols-2">
                  <div>
                    <p className="do-label text-ok">Kept</p>
                    <NoteList notes={policyInfo.keeps} />
                  </div>
                  <div>
                    <p className="do-label text-warn">Dropped or rewritten</p>
                    <NoteList notes={policyInfo.drops} />
                  </div>
                </div>
              </Disclosure>
              {policy.policy === "privacy_safe" ? (
                <Explanation tone="info">
                  Capture timestamps are {policy.drop_timestamps ? "also dropped" : "kept"} under the current
                  option.
                </Explanation>
              ) : null}
              {policy.policy === "custom" ? (
                <Explanation tone="info">
                  Keeping {policy.keep.length} group(s): {policy.keep.join(", ") || "none"}.
                </Explanation>
              ) : null}
            </Section>

            <Section title="What the destination can carry">
              <p className="do-hint">
                {isEncodeFormat(destination) ? FORMAT_LABELS[destination] : destination}
                {carriable.length === 0
                  ? " — the registry lists no metadata kinds for this encoder, so anything the policy keeps would be dropped by the container."
                  : ":"}
              </p>
              {carriable.length > 0 ? (
                <div className="flex flex-wrap gap-1.5">
                  {carriable.map((kind) => (
                    <Badge key={kind} tone="ok">
                      {KIND_LABELS[kind]}
                    </Badge>
                  ))}
                </div>
              ) : null}
              {info.metadata.length > 0 && carriable.length > 0 ? (
                <div className="mt-2 space-y-1">
                  {info.metadata.map((block) => {
                    const carried = carriable.includes(block.kind);
                    return (
                      <div key={block.kind} className="flex items-center gap-2">
                        <Badge tone={carried ? "ok" : "warn"}>{carried ? "carried" : "cannot carry"}</Badge>
                        <span className="text-2xs text-fg">{KIND_LABELS[block.kind]}</span>
                      </div>
                    );
                  })}
                </div>
              ) : null}
            </Section>

            <Section
              title="Sidecar and reporting"
              info={
                <>
                  <Explanation>{METADATA_COPY.sidecarNote}</Explanation>
                  <Explanation>{METADATA_COPY.staleFieldsNote}</Explanation>
                  <Explanation>{METADATA_COPY.droppedReportNote}</Explanation>
                </>
              }
            >
              <Badge tone={effective.metadata.write_sidecar ? "ok" : "neutral"}>
                {effective.metadata.write_sidecar ? "Sidecar will be written" : "No sidecar"}
              </Badge>
            </Section>
          </div>
        </div>
      )}
    </Dialog>
  );
}
