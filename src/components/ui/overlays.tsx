/**
 * Dialogs, popovers, context menus and the notice stack.
 *
 * Radix supplies focus trapping, escape handling and `aria-modal`; the wrappers add the
 * project's chrome and make the title/description mandatory so no dialog opens without an
 * accessible name.
 */
import * as DialogPrimitive from "@radix-ui/react-dialog";
import * as PopoverPrimitive from "@radix-ui/react-popover";
import * as ContextMenuPrimitive from "@radix-ui/react-context-menu";
import * as AccordionPrimitive from "@radix-ui/react-accordion";
import * as TabsPrimitive from "@radix-ui/react-tabs";
import { ChevronRight, X } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "../../lib/cn";
import { useAppStore, type Notice } from "../../store/app-store";
import { IconButton } from "./primitives";

/* --------------------------------------------------------------- dialog --- */

export function Dialog({
  open,
  onOpenChange,
  title,
  description,
  children,
  footer,
  width = "48rem",
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  description: string;
  children: ReactNode;
  footer?: ReactNode;
  width?: string;
}): ReactNode {
  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="fixed inset-0 z-40 bg-[var(--do-scrim)]" />
        <DialogPrimitive.Content
          className="do-anim-in fixed top-1/2 left-1/2 z-50 flex max-h-[88vh] w-[92vw] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-md border border-border bg-panel shadow-[var(--do-shadow)]"
          style={{ maxWidth: width }}
        >
          <div className="flex items-start justify-between gap-4 border-b border-border px-4 py-3">
            <div className="min-w-0">
              <DialogPrimitive.Title className="do-display text-xl text-fg">{title}</DialogPrimitive.Title>
              <DialogPrimitive.Description className="do-hint mt-0.5 text-xs">
                {description}
              </DialogPrimitive.Description>
            </div>
            <DialogPrimitive.Close asChild>
              <IconButton label="Close dialog" icon={<X size={14} />} />
            </DialogPrimitive.Close>
          </div>
          <div className="min-h-0 flex-1 overflow-auto">{children}</div>
          {footer ? (
            <div className="flex items-center justify-end gap-2 border-t border-border px-4 py-2.5">
              {footer}
            </div>
          ) : null}
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}

/* -------------------------------------------------------------- popover --- */

export function Popover({
  trigger,
  children,
  label,
  align = "start",
  className,
}: {
  trigger: ReactNode;
  children: ReactNode;
  label: string;
  align?: "start" | "center" | "end";
  className?: string;
}): ReactNode {
  return (
    <PopoverPrimitive.Root>
      <PopoverPrimitive.Trigger asChild>{trigger}</PopoverPrimitive.Trigger>
      <PopoverPrimitive.Portal>
        <PopoverPrimitive.Content
          align={align}
          sideOffset={6}
          aria-label={label}
          className={cn(
            "do-anim-in z-50 w-72 rounded border border-border bg-panel p-3 shadow-[var(--do-shadow)]",
            className,
          )}
        >
          {children}
        </PopoverPrimitive.Content>
      </PopoverPrimitive.Portal>
    </PopoverPrimitive.Root>
  );
}

/* --------------------------------------------------------- context menu --- */

export type MenuAction = {
  id: string;
  label: string;
  onSelect: () => void;
  disabled?: boolean;
  destructive?: boolean;
  /** Shown right-aligned, e.g. a shortcut hint. */
  shortcut?: string;
};

export function ContextMenu({
  children,
  actions,
  label,
}: {
  children: ReactNode;
  actions: MenuAction[];
  label: string;
}): ReactNode {
  return (
    <ContextMenuPrimitive.Root>
      <ContextMenuPrimitive.Trigger asChild>{children}</ContextMenuPrimitive.Trigger>
      <ContextMenuPrimitive.Portal>
        <ContextMenuPrimitive.Content
          aria-label={label}
          className="do-anim-in z-50 min-w-56 rounded border border-border bg-panel p-1 shadow-[var(--do-shadow)]"
        >
          {actions.map((action) => (
            <ContextMenuPrimitive.Item
              key={action.id}
              disabled={action.disabled ?? false}
              onSelect={action.onSelect}
              className={cn(
                "flex min-h-7 cursor-pointer items-center justify-between gap-4 rounded px-2 py-1 text-xs outline-none data-[disabled]:cursor-not-allowed data-[disabled]:text-fg-muted data-[highlighted]:bg-selection",
                action.destructive ? "text-err" : "text-fg",
              )}
            >
              {action.label}
              {action.shortcut ? (
                <span className="font-mono text-2xs text-fg-muted">{action.shortcut}</span>
              ) : null}
            </ContextMenuPrimitive.Item>
          ))}
        </ContextMenuPrimitive.Content>
      </ContextMenuPrimitive.Portal>
    </ContextMenuPrimitive.Root>
  );
}

/* ------------------------------------------------------------ accordion --- */

export function Accordion({
  children,
  value,
  onValueChange,
  className,
}: {
  children: ReactNode;
  value: string[];
  onValueChange: (value: string[]) => void;
  className?: string;
}): ReactNode {
  return (
    <AccordionPrimitive.Root
      type="multiple"
      value={value}
      onValueChange={onValueChange}
      className={className}
    >
      {children}
    </AccordionPrimitive.Root>
  );
}

/**
 * One accordion section. The header is a hairline-separated row: chevron, title, an
 * optional short readout (the hidden-parameter count) and an optional trailing action.
 */
export function AccordionSection({
  value,
  title,
  badge,
  action,
  children,
}: {
  value: string;
  title: string;
  badge?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
}): ReactNode {
  return (
    <AccordionPrimitive.Item value={value} className="border-t border-border">
      <div className="flex items-center gap-1 pr-2">
        <AccordionPrimitive.Header className="min-w-0 flex-1">
          <AccordionPrimitive.Trigger className="group flex min-h-9 w-full items-center gap-1.5 px-3 py-1.5 text-left hover:bg-elev">
            <ChevronRight
              size={13}
              className="shrink-0 text-fg-subtle transition-transform group-data-[state=open]:rotate-90"
              style={{ transitionDuration: "var(--do-dur)" }}
              aria-hidden="true"
            />
            <span className="do-section-title min-w-0 flex-1 truncate">{title}</span>
            {badge}
          </AccordionPrimitive.Trigger>
        </AccordionPrimitive.Header>
        {action}
      </div>
      <AccordionPrimitive.Content className="overflow-hidden">
        <div className="space-y-2.5 px-3 pt-0.5 pb-3">{children}</div>
      </AccordionPrimitive.Content>
    </AccordionPrimitive.Item>
  );
}

/* ----------------------------------------------------------------- tabs --- */

export function Tabs({
  value,
  onValueChange,
  label,
  tabs,
  className,
  children,
}: {
  value: string;
  onValueChange: (value: string) => void;
  label: string;
  tabs: ReadonlyArray<{ value: string; label: string; badge?: ReactNode }>;
  className?: string;
  children: ReactNode;
}): ReactNode {
  return (
    <TabsPrimitive.Root
      value={value}
      onValueChange={onValueChange}
      className={cn("flex min-h-0 flex-col", className)}
    >
      <TabsPrimitive.List
        aria-label={label}
        className="flex shrink-0 gap-1 border-b border-border bg-panel px-2"
      >
        {tabs.map((tab) => (
          <TabsPrimitive.Trigger
            key={tab.value}
            value={tab.value}
            className="-mb-px flex min-h-8 items-center gap-1.5 border-b-2 border-transparent px-2.5 py-1.5 text-xs font-medium text-fg-muted hover:text-fg data-[state=active]:border-accent data-[state=active]:text-fg"
          >
            {tab.label}
            {tab.badge}
          </TabsPrimitive.Trigger>
        ))}
      </TabsPrimitive.List>
      {children}
    </TabsPrimitive.Root>
  );
}

export function TabPanel({
  value,
  children,
  className,
}: {
  value: string;
  children: ReactNode;
  className?: string;
}): ReactNode {
  return (
    <TabsPrimitive.Content
      value={value}
      className={cn("min-h-0 flex-1 overflow-auto outline-none", className)}
    >
      {children}
    </TabsPrimitive.Content>
  );
}

/* -------------------------------------------------------------- notices --- */

const NOTICE_TONE: Record<Notice["kind"], string> = {
  info: "border-border",
  success: "border-ok/50",
  warning: "border-warn/50",
  error: "border-err/50",
};

/**
 * Notice stack. Notices are polite live-region announcements and are dismissed by the
 * user, never on a timer — an error that vanishes before it is read is not a report.
 */
export function NoticeStack(): ReactNode {
  const notices = useAppStore((s) => s.notices);
  const dismiss = useAppStore((s) => s.dismissNotice);
  if (notices.length === 0) return null;
  return (
    <div
      aria-live="polite"
      aria-label="Notifications"
      className="pointer-events-none fixed right-3 bottom-14 z-50 flex w-80 flex-col gap-2"
    >
      {notices.map((notice) => (
        <div
          key={notice.id}
          className={cn(
            "pointer-events-auto rounded border bg-panel p-2.5 shadow-[var(--do-shadow)]",
            NOTICE_TONE[notice.kind],
          )}
        >
          <div className="flex items-start justify-between gap-2">
            <p className="text-xs font-semibold text-fg">{notice.title}</p>
            <IconButton
              label={`Dismiss: ${notice.title}`}
              icon={<X size={12} />}
              onClick={() => {
                dismiss(notice.id);
              }}
            />
          </div>
          {notice.body ? <p className="do-hint mt-0.5">{notice.body}</p> : null}
          {notice.detail ? (
            <details className="do-hint mt-1">
              <summary className="cursor-pointer select-none">Diagnostic detail</summary>
              <pre className="mt-1 max-h-32 overflow-auto rounded bg-elev p-1.5 font-mono text-2xs whitespace-pre-wrap">
                {notice.detail}
              </pre>
            </details>
          ) : null}
        </div>
      ))}
    </div>
  );
}
