/**
 * Shared UI primitives.
 *
 * Every control here carries an accessible name (either visible text or an explicit
 * `label`), a visible focus ring inherited from `:focus-visible`, and transitions that
 * go through the `--do-dur` custom property so reduced motion disables them globally.
 *
 * ## Visual vocabulary (docs/design/IDENTITY.md, as corrected by the owner)
 *
 *  · Structure is carried by spacing and alignment first, hairline rules second, and boxes
 *    almost never. Chips have no outline: a tone is a text colour on a faint tint.
 *  · Selected and pressed states are a pale paper fill plus a 1 px ring or a 2 px ink rule —
 *    never a dark fill. The only filled control on screen is the primary action.
 *  · Every pointer target is at least 24 × 24 CSS px (contract § 7); icon buttons are 28.
 */
import * as TooltipPrimitive from "@radix-ui/react-tooltip";
import * as SeparatorPrimitive from "@radix-ui/react-separator";
import * as PopoverPrimitive from "@radix-ui/react-popover";
import { AlertTriangle, ChevronRight, Info, Loader2, CircleCheck, CircleX } from "lucide-react";
import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type ButtonHTMLAttributes,
  type ReactNode,
} from "react";
import type { DoError } from "../../bindings/error";
import { cn } from "../../lib/cn";

/* ------------------------------------------------------------- tooltip --- */

export function TooltipRoot({ children }: { children: ReactNode }): ReactNode {
  return (
    <TooltipPrimitive.Provider delayDuration={350} skipDelayDuration={200}>
      {children}
    </TooltipPrimitive.Provider>
  );
}

/**
 * A tooltip is only ever supplementary: the trigger must already have an accessible
 * name, so the tooltip content is `aria-hidden` and reached visually or by focus.
 */
export function Tooltip({ content, children }: { content: ReactNode; children: ReactNode }): ReactNode {
  return (
    <TooltipPrimitive.Root>
      <TooltipPrimitive.Trigger asChild>{children}</TooltipPrimitive.Trigger>
      <TooltipPrimitive.Portal>
        <TooltipPrimitive.Content
          side="bottom"
          sideOffset={6}
          className="do-anim-in z-50 max-w-72 rounded border border-border bg-panel px-2 py-1.5 text-2xs leading-snug text-fg shadow-[var(--do-shadow)]"
        >
          {content}
        </TooltipPrimitive.Content>
      </TooltipPrimitive.Portal>
    </TooltipPrimitive.Root>
  );
}

/* -------------------------------------------------------------- buttons --- */

export type ButtonVariant = "default" | "primary" | "ghost" | "danger";

export type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: ButtonVariant;
  /** Rendered before the label. */
  icon?: ReactNode;
  /** Set when the button is a toggle; renders `aria-pressed`. */
  pressed?: boolean;
};

export function Button({
  variant = "default",
  icon,
  pressed,
  className,
  children,
  ...rest
}: ButtonProps): ReactNode {
  return (
    <button
      type="button"
      {...(pressed === undefined ? {} : { "aria-pressed": pressed })}
      className={cn(
        "do-btn",
        variant === "primary" && "do-btn-primary",
        variant === "ghost" && "do-btn-ghost",
        variant === "danger" && "border-err text-err",
        pressed && variant !== "primary" && "border-border-strong bg-selection font-semibold",
        className,
      )}
      {...rest}
    >
      {icon}
      {children}
    </button>
  );
}

/** Icon-only button. `label` becomes the accessible name and the tooltip. */
export function IconButton({
  label,
  icon,
  pressed,
  className,
  ...rest
}: Omit<ButtonProps, "children" | "icon"> & { label: string; icon: ReactNode }): ReactNode {
  return (
    <Tooltip content={label}>
      <button
        type="button"
        aria-label={label}
        {...(pressed === undefined ? {} : { "aria-pressed": pressed })}
        className={cn(
          "do-btn do-btn-ghost h-7 w-7 shrink-0 p-0 text-fg-muted hover:text-fg",
          pressed && "bg-selection text-fg shadow-[inset_0_0_0_1px_var(--do-border-strong)]",
          className,
        )}
        {...rest}
      >
        {icon}
      </button>
    </Tooltip>
  );
}

/* --------------------------------------------------------------- badges --- */

export type BadgeTone = "neutral" | "ok" | "warn" | "err" | "accent";

/**
 * A chip: 1–3 words of plain text, no fill and no outline (the owner asked for the tinted
 * "warning" chips to go). Tone is colour *and* wording — the text always says what the
 * colour means, so nothing is conveyed by hue alone — and only ok and err carry a hue;
 * warn-toned chips are set in the muted colour, because their word already qualifies.
 */
export function Badge({
  tone = "neutral",
  children,
  className,
  title,
}: {
  tone?: BadgeTone;
  children: ReactNode;
  className?: string;
  title?: string;
}): ReactNode {
  return (
    <span
      {...(title ? { title } : {})}
      // `data-chip` marks the honesty markers § 10 explicitly allows ("chips or glyphs
      // with 1-3 words"), so `src/copy-budget.test.tsx` can hold them out of its prose
      // count instead of charging a chip against the copy budget it is exempt from.
      data-chip=""
      className={cn(
        "inline-flex h-5 items-center gap-1 rounded-[3px] text-2xs font-medium whitespace-nowrap",
        tone === "neutral" && "text-fg-muted",
        tone === "ok" && "text-ok",
        tone === "warn" && "text-fg-muted",
        tone === "err" && "text-err",
        tone === "accent" && "bg-selection px-1.5 text-fg",
        className,
      )}
    >
      {children}
    </span>
  );
}

/* ------------------------------------------------- info affordance (ⓘ) --- */

/** How long the popover stays up after the pointer leaves, so a diagonal exit forgives. */
const INFO_CLOSE_DELAY_MS = 140;

/**
 * The `ⓘ` progressive-disclosure affordance required by UI contract § 10.
 *
 * At rest a control shows label · value · unit and this button; everything else — effect,
 * engine mapping, range provenance, default, interaction notes — lives inside. It opens on
 * **hover, focus and click**, which needs a controlled Radix popover rather than the default
 * trigger: Radix's own `Trigger` toggles on click, so a click that lands after the pointer
 * has already opened the popover by hovering would *close* it. `Anchor` positions the
 * content and this component owns the state.
 *
 * The state is two flags rather than one, for the same reason:
 *
 *  · `hovering` — the pointer or the keyboard focus is on the trigger. Opens and closes with
 *    it, after a short grace period so moving the pointer diagonally into the content does
 *    not dismiss it;
 *  · `pinned` — a click. A click while hovering therefore *keeps* the popover up instead of
 *    closing it, which is what makes hover and click coexist; clicking again unpins.
 *
 * Escape and an outside click are Radix's `DismissableLayer`, which clears both.
 *
 * Accessibility:
 *  · the button's accessible name is "About <label>", so a screen-reader user knows which
 *    control the explanation belongs to before opening it;
 *  · `aria-describedby` points at the content **only while it is open**, so the paragraph is
 *    announced on demand and never appended to every control's name at rest;
 *  · the content carries `aria-label` too, because Radix gives it `role="dialog"` and axe
 *    requires a named dialog;
 *  · focus is not moved into the content (`onOpenAutoFocus` is prevented), so Tab continues
 *    through the form instead of being captured by a hint;
 *  · the button is 24 × 24 CSS px — the contract's minimum target — around a 13 px glyph.
 */
export function InfoAffordance({
  label,
  children,
  side = "left",
  className,
}: {
  /** The control this explains. Becomes "About <label>". */
  label: string;
  children: ReactNode;
  side?: "top" | "right" | "bottom" | "left";
  className?: string;
}): ReactNode {
  const [hovering, setHovering] = useState(false);
  const [pinned, setPinned] = useState(false);
  const open = hovering || pinned;
  const contentId = useId();
  const closeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const cancelClose = useCallback(() => {
    if (closeTimer.current !== null) {
      clearTimeout(closeTimer.current);
      closeTimer.current = null;
    }
  }, []);

  const holdOpen = useCallback(() => {
    cancelClose();
    setHovering(true);
  }, [cancelClose]);

  const scheduleClose = useCallback(() => {
    cancelClose();
    closeTimer.current = setTimeout(() => {
      setHovering(false);
      closeTimer.current = null;
    }, INFO_CLOSE_DELAY_MS);
  }, [cancelClose]);

  useEffect(() => cancelClose, [cancelClose]);

  return (
    <PopoverPrimitive.Root
      open={open}
      onOpenChange={(next) => {
        // Radix only calls this to *dismiss* (Escape, outside pointer down); opening is
        // driven by the handlers below. Clear both flags so a dismissal really dismisses.
        if (!next) {
          cancelClose();
          setHovering(false);
          setPinned(false);
        }
      }}
    >
      <PopoverPrimitive.Anchor asChild>
        <button
          type="button"
          aria-label={`About ${label}`}
          aria-expanded={open}
          {...(open ? { "aria-describedby": contentId } : {})}
          className={cn(
            "inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-fg-subtle transition-colors hover:bg-elev hover:text-fg",
            open && "bg-elev text-fg",
            className,
          )}
          style={{ transitionDuration: "var(--do-dur)" }}
          onClick={() => {
            cancelClose();
            setPinned((v) => !v);
          }}
          onPointerEnter={holdOpen}
          onPointerLeave={scheduleClose}
          onFocus={holdOpen}
          onBlur={scheduleClose}
        >
          <Info size={13} strokeWidth={1.6} aria-hidden="true" />
        </button>
      </PopoverPrimitive.Anchor>
      <PopoverPrimitive.Portal>
        <PopoverPrimitive.Content
          id={contentId}
          aria-label={`About ${label}`}
          side={side}
          align="start"
          sideOffset={6}
          collisionPadding={8}
          onOpenAutoFocus={(event) => {
            event.preventDefault();
          }}
          onPointerEnter={holdOpen}
          onPointerLeave={scheduleClose}
          className="do-anim-in z-50 w-72 space-y-1.5 rounded border border-border bg-panel p-3 shadow-[var(--do-shadow)]"
        >
          <p className="do-label font-semibold">{label}</p>
          {children}
        </PopoverPrimitive.Content>
      </PopoverPrimitive.Portal>
    </PopoverPrimitive.Root>
  );
}

/* ---------------------------------------------------------- disclosure --- */

/**
 * A collapsed `<details>` whose summary is a count, not a sentence — UI contract § 10:
 * "Notes returned by the backend are shown as a count with a disclosure ('3 notes')".
 *
 * A plain `<details>` is used rather than a Radix collapsible so the notes stay in the
 * document at rest: they are one click (or one find-in-page) away, and a screen reader can
 * still reach them, while nothing is painted until asked for.
 */
export function Disclosure({
  summary,
  tone = "neutral",
  children,
  className,
}: {
  summary: ReactNode;
  tone?: "neutral" | "warn" | "err";
  children: ReactNode;
  className?: string;
}): ReactNode {
  return (
    <details className={cn("group", className)}>
      <summary
        className={cn(
          "flex min-h-6 cursor-pointer list-none items-center gap-1 text-xs select-none",
          tone === "neutral" && "text-fg-muted",
          tone === "warn" && "text-warn",
          tone === "err" && "text-err",
        )}
      >
        <ChevronRight
          size={12}
          className="shrink-0 transition-transform group-open:rotate-90"
          style={{ transitionDuration: "var(--do-dur)" }}
          aria-hidden="true"
        />
        {summary}
      </summary>
      <div className="mt-1 space-y-1 pl-4">{children}</div>
    </details>
  );
}

/** English-correct "1 note" / "3 notes" for a disclosure summary. */
export function countLabel(n: number, singular: string, plural = `${singular}s`): string {
  return `${String(n)} ${n === 1 ? singular : plural}`;
}

/**
 * Backend notes as a count chip with a disclosure. Renders nothing when there are none, so
 * a caller does not have to guard.
 */
export function NotesDisclosure({
  notes,
  noun = "note",
  tone = "neutral",
  className,
}: {
  notes: readonly string[];
  noun?: string;
  tone?: "neutral" | "warn" | "err";
  className?: string;
}): ReactNode {
  if (notes.length === 0) return null;
  return (
    <Disclosure
      summary={countLabel(notes.length, noun)}
      tone={tone}
      {...(className === undefined ? {} : { className })}
    >
      <NoteList notes={notes} />
    </Disclosure>
  );
}

/* ---------------------------------------------------------- explanation --- */

/**
 * Contextual explanation text. Since the § 10 pass this is almost always rendered *inside*
 * an `InfoAffordance`, a `Disclosure` or a dialog rather than under a control; the few
 * remaining inline uses are the one-line empty and error states § 10 allows.
 *
 * `title` is optional; when present it is rendered as an emphasised lead-in rather than a
 * heading, so the reading order stays flat.
 */
export function Explanation({
  children,
  title,
  tone = "neutral",
  className,
}: {
  children: ReactNode;
  title?: string;
  tone?: "neutral" | "warn" | "err" | "info";
  className?: string;
}): ReactNode {
  const Icon = tone === "warn" ? AlertTriangle : tone === "err" ? CircleX : tone === "info" ? Info : null;
  return (
    <p
      className={cn(
        "do-hint flex gap-1.5 text-xs leading-relaxed",
        tone === "warn" && "text-warn",
        tone === "err" && "text-err",
        className,
      )}
    >
      {Icon ? <Icon size={12} className="mt-0.5 shrink-0" aria-hidden="true" /> : null}
      <span>
        {title ? <strong className="font-semibold">{title} </strong> : null}
        {children}
      </span>
    </p>
  );
}

/** Bullet list of interaction notes under a control. */
export function NoteList({ notes, className }: { notes: readonly string[]; className?: string }): ReactNode {
  if (notes.length === 0) return null;
  return (
    <ul className={cn("do-hint list-disc space-y-0.5 pl-4 text-xs", className)}>
      {notes.map((note) => (
        <li key={note}>{note}</li>
      ))}
    </ul>
  );
}

/* -------------------------------------------------------------- states --- */

export function LoadingState({ label, className }: { label: string; className?: string }): ReactNode {
  return (
    <div className={cn("flex items-center justify-center gap-2 p-6 text-fg-muted", className)} role="status">
      <Loader2 size={14} className="animate-spin" aria-hidden="true" />
      <span className="text-xs">{label}</span>
    </div>
  );
}

/**
 * Empty state. UI contract § 10: **one short line plus one action** — no instructional
 * paragraph, which is why `body` is optional and is a line rather than a block.
 */
export function EmptyState({
  title,
  body,
  action,
  icon,
  className,
}: {
  title: string;
  /** One short line at most. Omit it when the title and the action already say everything. */
  body?: ReactNode;
  action?: ReactNode;
  icon?: ReactNode;
  className?: string;
}): ReactNode {
  return (
    <div className={cn("flex flex-col items-center gap-3 px-6 py-10 text-center", className)}>
      {icon ? <div className="text-fg-subtle">{icon}</div> : null}
      <p className="text-sm font-semibold text-fg">{title}</p>
      {body ? <p className="do-hint max-w-md text-xs">{body}</p> : null}
      {action}
    </div>
  );
}

/** Structured error display. Diagnostic detail is behind a disclosure, never auto-shown. */
export function ErrorState({
  error,
  className,
  onRetry,
}: {
  error: DoError;
  className?: string;
  onRetry?: () => void;
}): ReactNode {
  return (
    <div role="alert" className={cn("m-2 rounded border border-err/50 bg-panel p-3", className)}>
      <div className="flex items-start gap-2">
        <CircleX size={14} className="mt-0.5 shrink-0 text-err" aria-hidden="true" />
        <div className="min-w-0 flex-1 space-y-1.5">
          <p className="text-xs font-semibold text-fg">{error.message}</p>
          {error.suggestion ? <p className="do-hint">{error.suggestion}</p> : null}
          <p className="do-hint font-mono">Error code: {error.code}</p>
          {error.detail ? (
            <details className="do-hint">
              <summary className="cursor-pointer select-none">Diagnostic detail</summary>
              <pre className="mt-1 max-h-40 overflow-auto rounded bg-elev p-2 font-mono text-2xs whitespace-pre-wrap">
                {error.detail}
              </pre>
            </details>
          ) : null}
          {onRetry ? (
            <Button onClick={onRetry} className="mt-1">
              Try again
            </Button>
          ) : null}
        </div>
      </div>
    </div>
  );
}

/** Inline success/verification marker. */
export function VerifiedMark({ label }: { label: string }): ReactNode {
  return (
    <span className="inline-flex items-center gap-1 text-2xs text-ok">
      <CircleCheck size={12} aria-hidden="true" />
      {label}
    </span>
  );
}

/* ------------------------------------------------------------- progress --- */

/**
 * Progress bar. `value === null` means indeterminate — used where a codec offers no
 * meaningful percentage, and announced as such rather than shown as a guess.
 */
export function ProgressBar({
  value,
  label,
  className,
}: {
  value: number | null;
  label: string;
  className?: string;
}): ReactNode {
  const pct = value === null ? null : Math.max(0, Math.min(1, value)) * 100;
  return (
    <div
      role="progressbar"
      aria-label={label}
      {...(pct === null
        ? { "aria-valuetext": "Working — this codec reports no percentage" }
        : { "aria-valuenow": Math.round(pct), "aria-valuemin": 0, "aria-valuemax": 100 })}
      className={cn("h-0.5 w-full overflow-hidden rounded-full bg-track", className)}
    >
      {pct === null ? (
        <div className="h-full w-1/3 animate-[do-indeterminate_1.4s_ease-in-out_infinite] bg-accent" />
      ) : (
        <div
          className="h-full bg-accent transition-[width]"
          style={{ width: `${String(pct)}%`, transitionDuration: "var(--do-dur)" }}
        />
      )}
    </div>
  );
}

/* ------------------------------------------------------------ structure --- */

export function Separator({ className, vertical }: { className?: string; vertical?: boolean }): ReactNode {
  return (
    <SeparatorPrimitive.Root
      orientation={vertical ? "vertical" : "horizontal"}
      className={cn("bg-border", vertical ? "w-px self-stretch" : "h-px w-full", className)}
    />
  );
}

/**
 * Panel section with a heading, an optional info affordance and an optional trailing action.
 *
 * UI contract § 10: a section header carries **no descriptive sentence at rest**. What used
 * to be a `description` paragraph is now either `info` (behind the ⓘ) or `note` — and `note`
 * is reserved for the one line § 10 does allow, i.e. an empty or error state.
 *
 * `collapsible` sections open and close from their heading (a real button, so the keyboard
 * reaches it) and start closed unless `defaultOpen` says otherwise. The secondary sections
 * of the settings panel are collapsible so the panel at rest shows its primary controls and
 * nothing else; `summary` is the short readout that stays on the closed header — a hidden-
 * setting count, or the section's current value — so a closed section still says what it
 * holds. Nothing inside is dropped: closed content is not rendered, and reopens on demand.
 */
export function Section({
  title,
  action,
  children,
  className,
  info,
  note,
  collapsible = false,
  defaultOpen = true,
  summary,
}: {
  title: string;
  action?: ReactNode;
  children?: ReactNode;
  className?: string;
  /** Explanation of the whole section, reachable from the header's ⓘ. */
  info?: ReactNode;
  /** One short line. Only for an empty or an error state — never a description. */
  note?: ReactNode;
  collapsible?: boolean;
  defaultOpen?: boolean;
  /** Short readout shown on the header (a count, a current value). */
  summary?: ReactNode;
}): ReactNode {
  const [open, setOpen] = useState(defaultOpen);
  const bodyId = useId();
  const expanded = !collapsible || open;
  return (
    <section
      className={cn("space-y-2 px-3", collapsible ? "border-t border-border py-1" : "py-2.5", className)}
      data-section={title}
    >
      <div className="flex min-h-7 items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1">
          {collapsible ? (
            <h3 className="min-w-0">
              <button
                type="button"
                aria-expanded={open}
                aria-controls={bodyId}
                className="-ml-1 flex min-h-7 items-center gap-1 rounded px-1 text-left do-section-title hover:bg-elev"
                onClick={() => {
                  setOpen((v) => !v);
                }}
              >
                <ChevronRight
                  size={13}
                  className={cn("shrink-0 text-fg-subtle transition-transform", open && "rotate-90")}
                  style={{ transitionDuration: "var(--do-dur)" }}
                  aria-hidden="true"
                />
                {title}
              </button>
            </h3>
          ) : (
            <h3 className="do-section-title">{title}</h3>
          )}
          {info ? <InfoAffordance label={title}>{info}</InfoAffordance> : null}
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {!expanded && summary ? <span className="text-2xs text-fg-subtle">{summary}</span> : null}
          {action}
        </div>
      </div>
      {expanded ? (
        <div id={bodyId} className={cn("space-y-2.5", collapsible && "pb-2")}>
          {note ? <p className="do-hint text-xs">{note}</p> : null}
          {children}
        </div>
      ) : null}
    </section>
  );
}

/** Definition-style key/value row used by the inspector and reports. */
export function DataRow({
  label,
  children,
  mono,
}: {
  label: string;
  children: ReactNode;
  mono?: boolean;
}): ReactNode {
  return (
    <div className="grid grid-cols-[minmax(7rem,38%)_1fr] gap-2 py-0.5">
      <dt className="text-xs text-fg-muted">{label}</dt>
      <dd className={cn("min-w-0 text-xs break-words text-fg", mono && "font-mono tabular-nums")}>
        {children}
      </dd>
    </div>
  );
}
