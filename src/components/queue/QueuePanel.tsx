/**
 * Queue panel: toolbar, filters, virtualized list, drop target, context menu and the
 * details surface for the selected item.
 *
 * The list is virtualized with @tanstack/react-virtual, so the DOM holds only the visible
 * window plus a small overscan regardless of queue length. `QueuePanel.test.tsx` proves
 * that with 10,000 synthetic items.
 *
 * ## Information load (owner's correction to the identity proposal)
 *
 * The row carries name, path, size, saving and status and nothing more. Format, dimensions
 * and the output size — the supplementary properties — live in the **details surface** at
 * the foot of the panel, a disclosure that follows the primary selected item. Sorting is one
 * compact menu (key and direction) instead of four chips and an arrow; filtering keeps its
 * own popover and its count.
 *
 * ## Copy budget (UI contract § 10)
 *
 * The footer paragraph about thumbnail laziness is gone: it described an implementation
 * property the user can neither change nor verify from here. The property is still stated —
 * it is the tooltip on the "Queue" heading, which is where a reader would ask the question —
 * and it is measured in `docs/dev/frontend.md` § "Measured queue performance". The two empty
 * states are one line plus one action, and the scan-options popover's paragraph is behind
 * an ⓘ.
 */
import { useCallback, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import * as DropdownMenuPrimitive from "@radix-ui/react-dropdown-menu";
import {
  ArrowDown,
  ArrowUp,
  Check,
  ChevronDown,
  FilePlus2,
  FolderPlus,
  ListFilter,
  ListX,
  Loader2,
  RotateCcw,
  Trash2,
  X,
} from "lucide-react";
import type { Format } from "../../bindings/format";
import { formatBytes, formatDimensions, FORMAT_LABELS, formatSavings, UNKNOWN } from "../../lib/format";
import { cn } from "../../lib/cn";
import { useWindowDragDrop } from "../../hooks/useIpcEvents";
import {
  itemStatus,
  STATUS_LABELS,
  useQueueStore,
  visibleItems,
  type ItemStatus,
  type QueueSortKey,
} from "../../store/queue-store";
import { useSettingsStore } from "../../store/settings-store";
import {
  Button,
  DataRow,
  EmptyState,
  ErrorState,
  Explanation,
  IconButton,
  InfoAffordance,
  LoadingState,
} from "../ui/primitives";
import { CheckboxField, MultiToggle, SearchInput } from "../ui/fields";
import { ContextMenu, Popover, type MenuAction } from "../ui/overlays";
import { QueueRow, ROW_HEIGHT, StatusBadge, THUMBNAIL_EDGE } from "./QueueRow";

const SORT_OPTIONS: ReadonlyArray<{ value: QueueSortKey; label: string; title: string }> = [
  { value: "name", label: "Name", title: "Sort by file name" },
  { value: "size", label: "Size", title: "Sort by source file size" },
  { value: "status", label: "Status", title: "Sort by processing status" },
  {
    value: "savings",
    label: "Savings",
    title: "Sort by measured savings; items without a measured result sort last",
  },
];

const STATUS_FILTERS: ItemStatus[] = [
  "pending",
  "inspecting",
  "ready",
  "working",
  "complete",
  "failed",
  "skipped",
  "canceled",
];

/**
 * One compact control for sorting: the current key and direction on the button, the four
 * keys as a radio group and the direction as a checkbox in the menu.
 */
function SortMenu(): React.ReactNode {
  const sortKey = useQueueStore((s) => s.sortKey);
  const sortDirection = useQueueStore((s) => s.sortDirection);
  const current = SORT_OPTIONS.find((o) => o.value === sortKey) ?? SORT_OPTIONS[0];
  const directionLabel = sortDirection === "asc" ? "ascending" : "descending";
  const Arrow = sortDirection === "asc" ? ArrowUp : ArrowDown;
  return (
    <DropdownMenuPrimitive.Root>
      <DropdownMenuPrimitive.Trigger asChild>
        <button
          type="button"
          className="do-btn h-7 gap-1 px-2 text-xs font-normal"
          aria-label={`Sort: ${current?.label ?? "Name"}, ${directionLabel}`}
        >
          <Arrow size={12} aria-hidden="true" className="text-fg-muted" />
          {current?.label}
          <ChevronDown size={12} aria-hidden="true" className="text-fg-muted" />
        </button>
      </DropdownMenuPrimitive.Trigger>
      <DropdownMenuPrimitive.Portal>
        <DropdownMenuPrimitive.Content
          align="start"
          sideOffset={4}
          aria-label="Sort the queue"
          className="do-anim-in z-50 min-w-44 rounded border border-border bg-panel p-1 shadow-[var(--do-shadow)]"
        >
          <DropdownMenuPrimitive.RadioGroup
            value={sortKey}
            onValueChange={(value) => {
              // `setSort` on the current key flips the direction; choosing the same key
              // from the menu should not, so it is a no-op here.
              if (value !== sortKey) useQueueStore.getState().setSort(value as QueueSortKey);
            }}
          >
            {SORT_OPTIONS.map((option) => (
              <DropdownMenuPrimitive.RadioItem
                key={option.value}
                value={option.value}
                title={option.title}
                className="relative flex min-h-7 cursor-pointer items-center rounded px-2 pl-6 text-xs text-fg outline-none data-[highlighted]:bg-selection"
              >
                <DropdownMenuPrimitive.ItemIndicator className="absolute left-1.5">
                  <Check size={11} aria-hidden="true" />
                </DropdownMenuPrimitive.ItemIndicator>
                {option.label}
              </DropdownMenuPrimitive.RadioItem>
            ))}
          </DropdownMenuPrimitive.RadioGroup>
          <DropdownMenuPrimitive.Separator className="my-1 h-px bg-border" />
          <DropdownMenuPrimitive.CheckboxItem
            checked={sortDirection === "desc"}
            onCheckedChange={() => {
              useQueueStore.getState().setSort(sortKey);
            }}
            className="relative flex min-h-7 cursor-pointer items-center rounded px-2 pl-6 text-xs text-fg outline-none data-[highlighted]:bg-selection"
          >
            <DropdownMenuPrimitive.ItemIndicator className="absolute left-1.5">
              <Check size={11} aria-hidden="true" />
            </DropdownMenuPrimitive.ItemIndicator>
            Descending
          </DropdownMenuPrimitive.CheckboxItem>
        </DropdownMenuPrimitive.Content>
      </DropdownMenuPrimitive.Portal>
    </DropdownMenuPrimitive.Root>
  );
}

/**
 * The details surface: the supplementary properties of the primary selected item, behind
 * a disclosure so the list stays two lines per row. Unknown values are the em dash.
 */
function SelectionDetails(): React.ReactNode {
  const selection = useQueueStore((s) => s.selection);
  const items = useQueueStore((s) => s.items);
  const runtime = useQueueStore((s) => s.runtime);
  const id = selection[0];
  const item = id === undefined ? undefined : items.find((i) => i.id === id);
  if (!item) return null;
  const rt = runtime[item.id];
  const result = rt?.result;
  const outputBytes = result?.output_bytes ?? null;
  const status = itemStatus(item, rt);
  return (
    <details className="group shrink-0 border-t border-border" data-testid="selection-details">
      <summary className="flex min-h-8 cursor-pointer list-none items-center gap-2 px-3 text-xs text-fg-muted select-none">
        <ChevronDown
          size={13}
          className="shrink-0 -rotate-90 transition-transform group-open:rotate-0"
          style={{ transitionDuration: "var(--do-dur)" }}
          aria-hidden="true"
        />
        <span className="min-w-0 flex-1 truncate">
          Details{selection.length > 1 ? ` · first of ${String(selection.length)}` : ""}
        </span>
        <StatusBadge status={status} />
      </summary>
      <dl className="px-3 pb-2">
        <DataRow label="File">
          <span className="break-all">{item.display_path}</span>
        </DataRow>
        <DataRow label="Format">{item.info ? FORMAT_LABELS[item.info.format] : UNKNOWN}</DataRow>
        <DataRow label="Dimensions" mono>
          {item.info ? formatDimensions(item.info.width, item.info.height) : UNKNOWN}
        </DataRow>
        <DataRow label="Source size" mono>
          {formatBytes(item.size)}
        </DataRow>
        <DataRow label="Output size" mono>
          {outputBytes === null ? UNKNOWN : formatBytes(outputBytes)}
        </DataRow>
        <DataRow label="Saving" mono>
          {formatSavings(item.size, outputBytes)}
        </DataRow>
        {rt?.error ? (
          <DataRow label="Error">
            <span className="text-err">
              <span className="font-mono">{rt.error.code}</span> · {rt.error.message}
            </span>
          </DataRow>
        ) : null}
      </dl>
    </details>
  );
}

export function QueuePanel(): React.ReactNode {
  const state = useQueueStore();
  const overrides = useSettingsStore((s) => s.overrides);
  const clearOverrides = useSettingsStore((s) => s.clearOverrides);
  const [dropState, setDropState] = useState<"idle" | "over">("idle");
  const [recursive, setRecursive] = useState(true);
  const [followSymlinks, setFollowSymlinks] = useState(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);

  useWindowDragDrop(setDropState);

  const items = useMemo(
    () => visibleItems(state),
    // Only the inputs the pure functions read.
    [state],
  );

  const virtualizer = useVirtualizer({
    count: items.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 6,
    getItemKey: (index) => items[index]?.id ?? index,
  });

  const requestThumbnail = useCallback((id: string) => {
    void useQueueStore.getState().requestThumbnail(id, THUMBNAIL_EDGE);
  }, []);

  const select = useCallback((id: string, mode: "replace" | "toggle" | "range") => {
    useQueueStore.getState().select(id, mode);
  }, []);

  const formatsPresent = useMemo(() => {
    const seen = new Set<Format>();
    for (const item of state.items) if (item.info) seen.add(item.info.format);
    return [...seen];
  }, [state.items]);

  const contextActions: MenuAction[] = useMemo(() => {
    const selection = state.selection;
    const single = selection.length === 1 ? selection[0] : undefined;
    const failedSelected = selection.some((id) => state.runtime[id]?.stage === "failed");
    const overridden = selection.some((id) => id in overrides);
    return [
      {
        id: "remove",
        label:
          selection.length > 1
            ? `Remove ${String(selection.length)} items from the queue`
            : "Remove from the queue",
        onSelect: () => {
          void useQueueStore.getState().remove(selection);
        },
        disabled: selection.length === 0,
        destructive: true,
        shortcut: "Delete",
      },
      {
        id: "reveal",
        label: "Reveal in file manager",
        onSelect: () => {
          if (single) void useQueueStore.getState().revealInFileManager(single);
        },
        disabled: single === undefined,
      },
      {
        id: "reset-overrides",
        label: "Reset per-item setting overrides",
        onSelect: () => {
          clearOverrides(selection);
        },
        disabled: !overridden,
      },
      {
        id: "retry",
        label: "Retry the failed items",
        onSelect: () => {
          for (const id of selection) useQueueStore.getState().setRuntime(id, { stage: "queued" });
        },
        disabled: !failedSelected,
      },
      {
        id: "reinspect",
        label: "Inspect again",
        onSelect: () => {
          for (const id of selection) void useQueueStore.getState().inspect(id);
        },
        disabled: selection.length === 0,
      },
    ];
  }, [state.selection, state.runtime, overrides, clearOverrides]);

  const filterCount =
    state.filter.statuses.length +
    state.filter.formats.length +
    (state.filter.text.trim().length > 0 ? 1 : 0);

  return (
    <section
      aria-label="Queue"
      data-shortcut-zone="queue"
      className={cn(
        "flex h-full min-h-0 flex-col bg-panel",
        dropState === "over" && "outline-2 -outline-offset-2 outline-accent",
      )}
    >
      <header className="shrink-0 space-y-2 px-3 pt-2.5 pb-2">
        <div className="flex items-center gap-1">
          <h2
            className="do-section-title flex-1"
            title="Thumbnails are requested only for rows on screen and cached by item; the queue is never decoded in bulk just to display it."
          >
            Queue
            <span className="ml-1.5 font-normal tabular-nums text-fg-subtle">
              {items.length === state.items.length
                ? state.items.length
                : `${String(items.length)} of ${String(state.items.length)}`}
            </span>
          </h2>
          <IconButton
            label="Add files (Ctrl+O)"
            icon={<FilePlus2 size={15} strokeWidth={1.6} />}
            onClick={() => {
              void useQueueStore.getState().pickSources();
            }}
          />
          <Popover
            label="Folder scan options"
            align="end"
            trigger={
              <button
                type="button"
                className="do-btn do-btn-ghost h-7 w-7 shrink-0 p-0 text-fg-muted hover:text-fg"
                aria-label="Add folders and scan them"
              >
                <FolderPlus size={15} strokeWidth={1.6} aria-hidden="true" />
              </button>
            }
          >
            <div className="space-y-3">
              <div className="flex items-center gap-1">
                <p className="do-label font-semibold">Folder scan</p>
                <InfoAffordance label="Folder scan">
                  <Explanation>
                    Choose one or more folders. The picker returns paths; the backend authorises and registers
                    them through <span className="font-mono">scan_start</span>, reports progress as it goes,
                    and the scan can be canceled at any point.
                  </Explanation>
                </InfoAffordance>
              </div>
              <CheckboxField
                label="Scan sub-folders"
                checked={recursive}
                onChange={setRecursive}
                info={<Explanation>Off scans only the files directly inside each folder.</Explanation>}
              />
              <CheckboxField
                label="Follow symbolic links"
                checked={followSymlinks}
                onChange={setFollowSymlinks}
                info={
                  <Explanation>
                    Off by default: a link loop would otherwise make the scan run forever, and links can point
                    outside the folder you chose.
                  </Explanation>
                }
              />
              <Button
                variant="primary"
                icon={<FolderPlus size={12} />}
                onClick={() => {
                  void useQueueStore.getState().scanPickedFolders(recursive, followSymlinks);
                }}
              >
                Choose folders…
              </Button>
            </div>
          </Popover>
          <IconButton
            label="Clear the queue"
            icon={<ListX size={15} strokeWidth={1.6} />}
            disabled={state.items.length === 0}
            onClick={() => {
              void useQueueStore.getState().clear();
            }}
          />
        </div>

        <SearchInput
          label="Filter the queue by file name or path"
          value={state.filter.text}
          placeholder="Filter by name or path"
          onChange={(text) => {
            useQueueStore.getState().setFilter({ text });
          }}
        />

        <div className="flex items-center gap-1.5">
          <SortMenu />
          <Popover
            label="Queue filters"
            trigger={
              <button
                type="button"
                className={cn("do-btn h-7 gap-1 px-2 text-xs font-normal", filterCount > 0 && "bg-selection")}
                aria-label={`Filters (${String(filterCount)} active)`}
              >
                <ListFilter size={12} aria-hidden="true" className="text-fg-muted" />
                Filters
                {filterCount > 0 ? <span className="font-mono text-fg">{filterCount}</span> : null}
              </button>
            }
          >
            <div className="space-y-3">
              <div className="space-y-1">
                <p className="do-label font-semibold">Status</p>
                <MultiToggle
                  label="Filter by status"
                  values={state.filter.statuses}
                  options={STATUS_FILTERS.map((s) => ({ value: s, label: STATUS_LABELS[s] }))}
                  onChange={(statuses) => {
                    useQueueStore.getState().setFilter({ statuses });
                  }}
                />
              </div>
              <div className="space-y-1">
                <p className="do-label font-semibold">Source format</p>
                {formatsPresent.length === 0 ? (
                  <p className="do-hint">No formats known yet.</p>
                ) : (
                  <MultiToggle
                    label="Filter by source format"
                    values={state.filter.formats}
                    options={formatsPresent.map((f) => ({ value: f, label: FORMAT_LABELS[f] }))}
                    onChange={(formats) => {
                      useQueueStore.getState().setFilter({ formats });
                    }}
                  />
                )}
              </div>
              <Button
                icon={<RotateCcw size={12} />}
                onClick={() => {
                  useQueueStore.getState().setFilter({ text: "", statuses: [], formats: [] });
                }}
              >
                Clear filters
              </Button>
            </div>
          </Popover>
          <div className="flex-1" />
          {state.selection.length > 0 ? (
            <div className="flex items-center gap-1 text-2xs text-fg-muted">
              <span
                className="tabular-nums"
                title={
                  state.selection.some((id) => id in overrides)
                    ? "Some selected items have per-item overrides."
                    : undefined
                }
              >
                {state.selection.length} selected
                {state.selection.some((id) => id in overrides) ? " · overrides" : ""}
              </span>
              <button
                type="button"
                className="do-btn do-btn-ghost h-6 min-h-6 px-1 text-2xs font-normal text-fg-muted hover:text-fg"
                onClick={() => {
                  useQueueStore.getState().selectNone();
                }}
              >
                <X size={11} aria-hidden="true" />
                Clear
              </button>
            </div>
          ) : null}
        </div>

        {!state.scan.finished ? (
          <div className="flex items-center gap-2.5 rounded bg-elev px-2.5 py-2 text-2xs">
            <Loader2 size={13} className="animate-spin text-fg-muted" aria-hidden="true" />
            <span className="flex-1 leading-snug" aria-live="polite">
              <span className="block font-medium text-fg">Scanning</span>
              <span className="text-fg-muted tabular-nums">
                {state.scan.scanned} examined · {state.scan.skippedDuplicates} duplicates skipped ·{" "}
                {state.scan.errors} errors
              </span>
            </span>
            <button
              type="button"
              className="do-btn h-6 min-h-6 px-2 text-2xs"
              onClick={() => {
                void useQueueStore.getState().cancelScan();
              }}
            >
              Cancel
            </button>
          </div>
        ) : state.scan.canceled ? (
          <p className="do-hint" title="The items found before you canceled are in the queue.">
            Scan canceled.
          </p>
        ) : null}
      </header>

      {state.listError ? (
        <ErrorState
          error={state.listError}
          onRetry={() => {
            void useQueueStore.getState().refresh();
          }}
        />
      ) : null}

      <div
        ref={scrollRef}
        className="min-h-0 flex-1 overflow-auto border-t border-border"
        data-testid="queue-scroll"
      >
        {state.loading ? (
          <LoadingState label="Reading the queue…" />
        ) : state.items.length === 0 ? (
          <EmptyState
            icon={<FolderPlus size={26} strokeWidth={1.2} />}
            title="No files queued"
            body="Drag files or folders here."
            action={
              <Button
                variant="primary"
                icon={<FilePlus2 size={13} />}
                onClick={() => {
                  void useQueueStore.getState().pickSources();
                }}
              >
                Add files
              </Button>
            }
          />
        ) : items.length === 0 ? (
          <EmptyState
            icon={<Trash2 size={24} strokeWidth={1.2} />}
            title="No items match these filters"
            body={`All ${String(state.items.length)} queued items are filtered out.`}
            action={
              <Button
                onClick={() => {
                  useQueueStore.getState().setFilter({ text: "", statuses: [], formats: [] });
                }}
              >
                Clear filters
              </Button>
            }
          />
        ) : (
          <ContextMenu label="Queue item actions" actions={contextActions}>
            <div
              role="listbox"
              aria-label="Queued files"
              aria-multiselectable="true"
              style={{ height: `${String(virtualizer.getTotalSize())}px`, position: "relative" }}
            >
              {virtualizer.getVirtualItems().map((virtualRow) => {
                const item = items[virtualRow.index];
                if (!item) return null;
                return (
                  <div
                    key={virtualRow.key}
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      width: "100%",
                      height: `${String(virtualRow.size)}px`,
                      transform: `translateY(${String(virtualRow.start)}px)`,
                    }}
                  >
                    <QueueRow
                      item={item}
                      runtime={state.runtime[item.id]}
                      selected={state.selection.includes(item.id)}
                      thumbnail={state.thumbnails[`${item.id}@${String(THUMBNAIL_EDGE)}`]}
                      thumbnailError={state.thumbnailErrors[`${item.id}@${String(THUMBNAIL_EDGE)}`]}
                      onSelect={select}
                      onRequestThumbnail={requestThumbnail}
                    />
                  </div>
                );
              })}
            </div>
          </ContextMenu>
        )}
      </div>

      <SelectionDetails />
    </section>
  );
}
