/**
 * One queue row.
 *
 * Kept deliberately small: the virtualized list renders only the visible window, and a
 * 10,000-item queue must not multiply this markup. The thumbnail is requested when the
 * row mounts — which, because of virtualization, means "when it becomes visible" — and
 * cached in the store by item id and requested size.
 *
 * Anatomy (owner's correction to the identity proposal's 28 px rows): a 56 px row with a
 * 36 px thumbnail; the file name above its muted path; the source size and a compact status
 * badge aligned right; the measured saving on the second line once a result exists. Format,
 * dimensions and the output size are not on the row — they are in the queue panel's details
 * surface for the selected item — so the row never carries more than two lines of type.
 */
import { memo, useEffect } from "react";
import { AlertTriangle, FileWarning, Image as ImageIcon } from "lucide-react";
import type { QueueItem } from "../../ipc/commands";
import { formatBytes, formatSavings, savingsDirection } from "../../lib/format";
import { cn } from "../../lib/cn";
import { itemStatus, STATUS_LABELS, type ItemRuntime, type ItemStatus } from "../../store/queue-store";
import { ProgressBar } from "../ui/primitives";

export const THUMBNAIL_EDGE = 48;
export const ROW_HEIGHT = 56;

type StatusKind = "idle" | "run" | "ok" | "err" | "warn";

const STATUS_KIND: Record<ItemStatus, StatusKind> = {
  pending: "idle",
  inspecting: "run",
  ready: "idle",
  working: "run",
  complete: "ok",
  failed: "err",
  skipped: "warn",
  canceled: "warn",
};

/**
 * Status as text plus a small glyph whose fill carries the tone. The word is always there,
 * so nothing rides on the colour alone; the glyph is what lets twelve rows be scanned.
 */
export function StatusBadge({ status }: { status: ItemStatus }): React.ReactNode {
  const kind = STATUS_KIND[status];
  return (
    <span
      data-chip=""
      data-status={status}
      className={cn(
        "inline-flex h-5 shrink-0 items-center gap-1.5 text-2xs font-medium whitespace-nowrap",
        kind === "ok" && "text-ok",
        kind === "err" && "text-err",
        kind === "warn" && "text-fg-muted",
        kind === "run" && "text-fg",
        kind === "idle" && "text-fg-muted",
      )}
    >
      <span
        aria-hidden="true"
        className={cn(
          "h-1.5 w-1.5 shrink-0",
          kind === "ok" && "bg-ok",
          kind === "err" && "bg-err",
          kind === "warn" && "bg-warn",
          kind === "run" && "border border-fg",
          kind === "idle" && "border border-fg-subtle",
        )}
      />
      {STATUS_LABELS[status]}
    </span>
  );
}

export type QueueRowProps = {
  item: QueueItem;
  runtime: ItemRuntime | undefined;
  selected: boolean;
  thumbnail: { url: string; width: number; height: number } | undefined;
  thumbnailError: string | undefined;
  onSelect: (id: string, mode: "replace" | "toggle" | "range") => void;
  onRequestThumbnail: (id: string) => void;
};

function QueueRowImpl({
  item,
  runtime,
  selected,
  thumbnail,
  thumbnailError,
  onSelect,
  onRequestThumbnail,
}: QueueRowProps): React.ReactNode {
  useEffect(() => {
    onRequestThumbnail(item.id);
  }, [item.id, onRequestThumbnail]);

  const status = itemStatus(item, runtime);
  const result = runtime?.result;
  const outputBytes = result?.output_bytes ?? null;
  const direction = savingsDirection(item.size, outputBytes);
  const working = status === "working" || status === "inspecting";
  const fraction = runtime?.progress?.kind === "fraction" ? runtime.progress.value : null;

  return (
    <div
      role="option"
      aria-selected={selected}
      tabIndex={-1}
      data-testid="queue-row"
      data-item-id={item.id}
      onClick={(event) => {
        onSelect(item.id, event.shiftKey ? "range" : event.ctrlKey || event.metaKey ? "toggle" : "replace");
      }}
      className={cn(
        "relative flex h-14 w-full cursor-default items-center gap-2.5 border-b border-border pr-3 pl-3 text-left",
        selected ? "bg-selection shadow-[inset_2px_0_0_var(--do-accent)]" : "hover:bg-elev",
      )}
    >
      <div className="do-checker relative flex h-9 w-9 shrink-0 items-center justify-center overflow-hidden rounded-sm border border-border">
        {thumbnail ? (
          <img
            src={thumbnail.url}
            alt=""
            width={thumbnail.width}
            height={thumbnail.height}
            className="max-h-full max-w-full object-contain"
          />
        ) : thumbnailError ? (
          <FileWarning size={14} className="text-warn" aria-hidden="true" />
        ) : (
          <ImageIcon size={14} className="text-fg-subtle" aria-hidden="true" />
        )}
      </div>

      <div className="min-w-0 flex-1">
        <div className="flex items-baseline gap-2">
          <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-fg" title={item.display_path}>
            {item.display_name}
          </span>
          <span className="shrink-0 font-mono text-xs tabular-nums text-fg-muted">
            {formatBytes(item.size)}
          </span>
        </div>
        <div className="mt-0.5 flex items-center gap-2 text-2xs text-fg-muted">
          <span className="min-w-0 flex-1 truncate">{item.display_path}</span>
          {outputBytes !== null ? (
            <span
              className={cn(
                "shrink-0 font-mono tabular-nums",
                direction === "smaller" && "text-ok",
                direction === "larger" && "text-err",
              )}
              title={
                direction === "larger"
                  ? `The output (${formatBytes(outputBytes)}) is larger than the source.`
                  : `Output ${formatBytes(outputBytes)}`
              }
            >
              {formatSavings(item.size, outputBytes)}
            </span>
          ) : null}
          {runtime?.error ? (
            <span
              data-chip=""
              className="inline-flex h-5 shrink-0 items-center gap-1 font-mono text-2xs text-err"
              title={runtime.error.message}
            >
              <AlertTriangle size={9} aria-hidden="true" />
              {runtime.error.code}
            </span>
          ) : result?.skipped_not_smaller ? (
            <span
              data-chip=""
              className="shrink-0 text-2xs text-fg-muted"
              title="The output was not smaller than the source."
            >
              Not smaller
            </span>
          ) : null}
          <StatusBadge status={status} />
        </div>
        {working ? (
          <ProgressBar
            value={fraction}
            label={`${item.display_name}: ${STATUS_LABELS[status]}`}
            className="absolute inset-x-3 bottom-0"
          />
        ) : null}
      </div>
    </div>
  );
}

export const QueueRow = memo(QueueRowImpl);
