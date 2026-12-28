/**
 * About › Codec Capabilities.
 *
 * Renders the live `CapabilityRegistry` this installation probed — engines with the
 * versions they reported at runtime, per-format decode/encode contracts, the parameters
 * each engine actually exposes with the field it maps to, and the resource limits in
 * force. Nothing here is a hard-coded table: if an engine is missing, the reason it gives
 * is shown verbatim rather than the format quietly disappearing.
 */
import { useMemo, useState } from "react";
import type {
  EngineInfo,
  FormatCapability,
  ParameterSpec,
  SideContract,
  SupportNote,
} from "../../bindings/capability";
import { FORMAT_LABELS, formatBytes, formatTimestamp } from "../../lib/format";
import { useAppStore } from "../../store/app-store";
import { Dialog, TabPanel, Tabs } from "../ui/overlays";
import { Badge, DataRow, Disclosure, ErrorState, Explanation, LoadingState, Section } from "../ui/primitives";
import { SearchInput } from "../ui/fields";

function SupportBadge({ note, label }: { note: SupportNote; label: string }): React.ReactNode {
  const tone = note.support === "supported" ? "ok" : note.support === "gated" ? "warn" : ("neutral" as const);
  return (
    <div className="flex flex-wrap items-baseline gap-1.5">
      <Badge tone={tone}>
        {label}: {note.support.replace(/_/g, " ")}
      </Badge>
      {note.note ? <span className="do-hint">{note.note}</span> : null}
    </div>
  );
}

function SideBlock({ side, title }: { side: SideContract; title: string }): React.ReactNode {
  return (
    <div className="space-y-1.5 rounded border border-border p-2">
      <p className="do-label">{title}</p>
      <dl>
        <DataRow label="Engines" mono>
          {side.engines.join(", ")}
        </DataRow>
        <DataRow label="Pixel models">{side.pixel_models.join(", ")}</DataRow>
        <DataRow label="Precisions" mono>
          {side.precisions.join(", ")}
        </DataRow>
        <DataRow label="Metadata carried">
          {side.metadata.length === 0 ? "none" : side.metadata.join(", ")}
        </DataRow>
        <DataRow label="Maximum dimension" mono>
          {side.max_dimension.toLocaleString()} px
        </DataRow>
      </dl>
      <div className="space-y-1">
        <SupportBadge note={side.alpha} label="Alpha" />
        <SupportBadge note={side.premultiplied_alpha} label="Premultiplied alpha" />
        <SupportBadge note={side.animation} label="Animation" />
        <SupportBadge note={side.pages} label="Pages" />
        <SupportBadge note={side.layers} label="Layers" />
        <SupportBadge note={side.icc} label="ICC" />
        <SupportBadge note={side.hdr} label="HDR signalling" />
        <SupportBadge note={side.lossless} label="Verified lossless" />
      </div>
      {side.limitations.length > 0 ? (
        <ul className="do-hint list-disc space-y-0.5 pl-4">
          {side.limitations.map((l) => (
            <li key={l}>{l}</li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

function EngineCard({ engine }: { engine: EngineInfo }): React.ReactNode {
  return (
    <div className="space-y-1 rounded border border-border p-2">
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-xs font-semibold text-fg">{engine.name}</span>
        <Badge tone={engine.available ? "ok" : "err"}>{engine.available ? "available" : "unavailable"}</Badge>
        <Badge tone="neutral">{engine.kind === "in_process" ? "in-process" : "helper process"}</Badge>
      </div>
      <dl>
        <DataRow label="Reported version" mono>
          {engine.version}
        </DataRow>
        <DataRow label="Identifier" mono>
          {engine.id}
        </DataRow>
        <DataRow label="License" mono>
          {engine.license}
        </DataRow>
        {engine.path ? (
          <DataRow label="Loaded from" mono>
            {engine.path}
          </DataRow>
        ) : null}
      </dl>
      {engine.unavailable_reason ? (
        <Explanation tone="warn" title="Why it is unavailable:">
          {engine.unavailable_reason}
        </Explanation>
      ) : null}
    </div>
  );
}

function FormatCard({ capability }: { capability: FormatCapability }): React.ReactNode {
  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center gap-2">
        <h4 className="text-xs font-semibold text-fg">{FORMAT_LABELS[capability.format]}</h4>
        <Badge tone={capability.decode ? "ok" : "neutral"}>
          {capability.decode ? "decodes" : "no decoder in this build"}
        </Badge>
        <Badge tone={capability.encode ? (capability.encode_gate ? "warn" : "ok") : "neutral"}>
          {capability.encode ? "encodes" : "no encoder in this build"}
        </Badge>
      </div>
      {capability.encode_gate ? (
        <Explanation tone="warn" title="Encoder gate:">
          {capability.encode_gate}
        </Explanation>
      ) : null}
      {capability.unsupported_variants.length > 0 ? (
        <ul className="do-hint list-disc space-y-0.5 pl-4">
          {capability.unsupported_variants.map((v) => (
            <li key={v}>{v}</li>
          ))}
        </ul>
      ) : null}
      <div className="grid gap-2 lg:grid-cols-2">
        {capability.decode ? <SideBlock side={capability.decode} title="Decode" /> : null}
        {capability.encode ? <SideBlock side={capability.encode} title="Encode" /> : null}
      </div>
    </div>
  );
}

function ParameterTable({ format, specs }: { format: string; specs: ParameterSpec[] }): React.ReactNode {
  return (
    <section className="space-y-1">
      <h4 className="do-section-title">{format}</h4>
      <div className="overflow-x-auto">
        <table className="w-full min-w-[46rem] border-collapse text-2xs">
          <thead>
            <tr className="border-b border-border text-left text-fg-muted">
              <th className="py-1 pr-2 font-semibold">Parameter</th>
              <th className="py-1 pr-2 font-semibold">Units / range</th>
              <th className="py-1 pr-2 font-semibold">Maps to</th>
              <th className="py-1 font-semibold">Effect and interactions</th>
            </tr>
          </thead>
          <tbody>
            {specs.map((spec) => (
              <tr key={spec.key} className="border-b border-border/60 align-top">
                <td className="py-1 pr-2">
                  <span className="font-medium text-fg">{spec.label}</span>
                  <span className="block font-mono text-fg-subtle">{spec.key}</span>
                </td>
                <td className="py-1 pr-2 font-mono text-fg-muted">
                  {spec.units}
                  {spec.range
                    ? ` · ${String(spec.range.min)}–${String(spec.range.max)} step ${String(spec.range.step)} · default ${String(spec.range.default)}`
                    : ""}
                  {spec.choices ? ` · ${spec.choices.join(" | ")}` : ""}
                </td>
                <td className="py-1 pr-2 font-mono text-fg-muted">{spec.maps_to}</td>
                <td className="py-1 text-fg-muted">
                  {spec.effect}
                  {spec.interactions && spec.interactions.length > 0 ? (
                    <ul className="mt-0.5 list-disc pl-4">
                      {spec.interactions.map((i) => (
                        <li key={i}>{i}</li>
                      ))}
                    </ul>
                  ) : null}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

export function CapabilitiesDialog(): React.ReactNode {
  const open = useAppStore((s) => s.dialog === "capabilities");
  const openDialog = useAppStore((s) => s.openDialog);
  const registry = useAppStore((s) => s.registry);
  const registryError = useAppStore((s) => s.registryError);
  const appVersion = useAppStore((s) => s.appVersion);
  const demoMode = useAppStore((s) => s.demoMode);
  const [tab, setTab] = useState("engines");
  const [query, setQuery] = useState("");

  const filteredFormats = useMemo(() => {
    if (!registry) return [];
    const needle = query.trim().toLowerCase();
    if (needle.length === 0) return registry.formats;
    return registry.formats.filter((f) => f.format.toLowerCase().includes(needle));
  }, [registry, query]);

  const parameterGroups = useMemo(
    () => (registry ? Object.entries(registry.parameters).sort(([a], [b]) => a.localeCompare(b)) : []),
    [registry],
  );

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        openDialog(next ? "capabilities" : null);
      }}
      title="About · Codec capabilities"
      description="What this installation can actually do, as probed at startup from the engines it loaded."
      width="72rem"
    >
      {registryError ? (
        <ErrorState
          error={registryError}
          onRetry={() => {
            void useAppStore.getState().reloadCapabilities();
          }}
        />
      ) : !registry ? (
        <LoadingState label="Reading the capability registry…" />
      ) : (
        <Tabs
          value={tab}
          onValueChange={setTab}
          label="Capability registry sections"
          className="h-[70vh]"
          tabs={[
            { value: "engines", label: `Engines (${String(registry.engines.length)})` },
            { value: "formats", label: `Formats (${String(registry.formats.length)})` },
            { value: "parameters", label: `Parameters (${String(parameterGroups.length)})` },
            { value: "limits", label: "Limits" },
          ]}
        >
          <TabPanel value="engines" className="space-y-2 p-4">
            {demoMode ? (
              <Explanation tone="warn" title="Demo data.">
                No encoder is running. This registry is fabricated by the labelled test double so the
                interface can be exercised in a browser; it describes nothing about your machine.
              </Explanation>
            ) : null}
            <dl className="rounded border border-border p-2">
              <DataRow label="Application version" mono>
                {appVersion || registry.app_version}
              </DataRow>
              <DataRow label="Worker target" mono>
                {registry.target}
              </DataRow>
              <DataRow label="Probed at" mono>
                {registry.probed_at}
              </DataRow>
            </dl>
            {registry.engines.map((engine) => (
              <EngineCard key={engine.id} engine={engine} />
            ))}
          </TabPanel>

          <TabPanel value="formats" className="space-y-4 p-4">
            <SearchInput
              label="Filter formats"
              value={query}
              placeholder="Filter formats…"
              onChange={setQuery}
              className="max-w-xs"
            />
            {filteredFormats.length === 0 ? (
              <p className="do-hint">No format matches “{query}”.</p>
            ) : (
              filteredFormats.map((capability) => (
                <FormatCard key={capability.format} capability={capability} />
              ))
            )}
          </TabPanel>

          <TabPanel value="parameters" className="space-y-5 p-4">
            <Disclosure summary="What this table is">
              <Explanation tone="info">
                Every row is a parameter an engine in this build genuinely exposes, with the engine field or
                command-line flag it is written to. A control the app shows but the registry does not list
                here falls back to its documented range and says so on the control&rsquo;s ⓘ.
              </Explanation>
            </Disclosure>
            {parameterGroups.map(([format, specs]) => (
              <ParameterTable key={format} format={format} specs={specs} />
            ))}
          </TabPanel>

          <TabPanel value="limits" className="p-4">
            <Section title="Resource limits in force" className="border-b-0">
              <dl>
                <DataRow label="Maximum dimension" mono>
                  {registry.limits.max_dimension.toLocaleString()} px
                </DataRow>
                <DataRow label="Maximum decoded samples" mono>
                  {registry.limits.max_samples.toLocaleString()}
                </DataRow>
                <DataRow label="Maximum metadata accepted" mono>
                  {formatBytes(registry.limits.max_metadata_bytes)}
                </DataRow>
                <DataRow label="Maximum frames or pages" mono>
                  {registry.limits.max_frames.toLocaleString()}
                </DataRow>
                <DataRow label="Maximum SVG recursion depth" mono>
                  {registry.limits.max_svg_recursion.toLocaleString()}
                </DataRow>
                <DataRow label="Maximum decompressed bytes per stream" mono>
                  {formatBytes(registry.limits.max_decompressed_bytes)}
                </DataRow>
                <DataRow label="Maximum temporary disk per job" mono>
                  {formatBytes(registry.limits.max_temp_bytes)}
                </DataRow>
                <DataRow label="Maximum wall time per worker request" mono>
                  {registry.limits.max_worker_seconds.toLocaleString()} s
                </DataRow>
                <DataRow label="Worker memory budget (soft)" mono>
                  {formatBytes(registry.limits.worker_memory_budget)}
                </DataRow>
                <DataRow label="Snapshot taken" mono>
                  {formatTimestamp(Date.parse(registry.probed_at))}
                </DataRow>
              </dl>
            </Section>
          </TabPanel>
        </Tabs>
      )}
    </Dialog>
  );
}
