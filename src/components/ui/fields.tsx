/**
 * Labelled form controls.
 *
 * Rules every control here follows:
 *  · a visible `<label>` bound to the input, so the accessible name is never invented;
 *  · units are shown next to the value and included in the control's accessible name;
 *  · a numeric field always accompanies a slider, because a slider cannot express an
 *    exact value (brief §9 "numeric fields alongside sliders");
 *  · a mixed-value indicator appears when a multi-item selection disagrees, and editing
 *    the control writes the new value to every selected item;
 *  · a disabled control states *why* it is inert instead of silently greying out.
 *
 * ## Anatomy (UI contract § 3.3 and § 10)
 *
 * **At rest a control is one row: label · value · unit, plus the compact "discards" glyph
 * where that is a known fact — and nothing else.** A numeric control adds its slider on a
 * second line. The `ⓘ` at the end of the row opens the full explanation (effect, mapping,
 * range provenance, default, interaction notes, and the reason an inert control is inert);
 * `explain` is the one-sentence effect shown under the control only while the persisted
 * Explain toggle is on. `inertReason` is surfaced as an "Inert" chip carrying the reason,
 * and repeated inside the ⓘ so it is keyboard-reachable.
 *
 * `FieldShell` reads the Explain preference from `app-store` directly rather than taking it
 * as a prop, so no call site has to thread it through; `sections.tsx` alone renders more than
 * fifty of these.
 */
import * as SliderPrimitive from "@radix-ui/react-slider";
import * as SwitchPrimitive from "@radix-ui/react-switch";
import * as SelectPrimitive from "@radix-ui/react-select";
import * as CheckboxPrimitive from "@radix-ui/react-checkbox";
import * as ToggleGroupPrimitive from "@radix-ui/react-toggle-group";
import { Check, ChevronDown, Minus } from "lucide-react";
import { useEffect, useId, useState, type ReactNode } from "react";
import { IconDiscards } from "../../icons";
import { cn } from "../../lib/cn";
import { useAppStore } from "../../store/app-store";
import { Explanation, InfoAffordance, Tooltip } from "./primitives";

export type FieldChrome = {
  label: string;
  /**
   * Unit or value space, e.g. "quality 1–100" or "px". The leading unit word is shown beside
   * the value at rest (see `shortUnit`); the whole string is in the accessible name and the ⓘ.
   */
  units?: string;
  /**
   * The full explanation, behind the ⓘ affordance: effect, engine mapping, range
   * provenance, default, interaction notes. Never rendered inline.
   */
  info?: ReactNode;
  /** One sentence, shown under the control only while Explain is on. */
  explain?: string;
  /** Why the control is inert. Rendered as a chip, and repeated inside `info`. */
  inertReason?: string;
  disabled?: boolean;
  /** True when a multi-item selection holds different values. */
  mixed?: boolean;
  /**
   * True when this setting discards information relative to the decoded source. Renders the
   * compact "discards" glyph § 3.3 requires — only set it where that is a known fact.
   */
  discards?: boolean;
  /** Trailing control (reset button, override marker). */
  action?: ReactNode;
};

/**
 * The short unit shown beside a value at rest.
 *
 * The documented `units` strings describe the value space ("quality 0–100", "px (each ≤
 * 256)", "level (0 = engine default)"). Beside the number only the unit word belongs — the
 * range is on the slider and in the ⓘ — so this keeps the text before the first digit or
 * parenthesis, maps "percent" to "%", and returns nothing when what is left merely repeats
 * the label ("Quality · 78 · quality") or is a value-kind word like "on/off" or "mode".
 */
export function shortUnit(units: string | undefined, label: string): string | null {
  if (!units) return null;
  const head =
    units
      .split(/[\d(]/)[0]
      ?.trim()
      .replace(/[:·,-]+$/, "")
      .trim() ?? "";
  if (head.length === 0) return null;
  const lower = head.toLowerCase();
  if (lower === "percent") return "%";
  if (
    ["on/off", "flag", "mode", "policy", "preset", "scheme", "table", "script", "backend", "codec"].includes(
      lower,
    )
  )
    return null;
  if (label.toLowerCase().includes(lower) || lower.includes(label.toLowerCase())) return null;
  if (head.length > 14) return null;
  return head;
}

/** The "—" state a control shows when the selection disagrees. */
export function MixedIndicator(): ReactNode {
  return (
    <span
      data-chip=""
      className="inline-flex h-5 items-center gap-1 text-2xs font-medium text-fg-muted"
      title="The selected items have different values for this parameter. Changing it writes the new value to all of them."
    >
      <Minus size={9} aria-hidden="true" />
      Mixed
    </span>
  );
}

/**
 * The "discards information" glyph (contract § 3.3): a compact warn-toned mark whose
 * accessible name and tooltip carry the fact. One glyph, not a boxed word, because a
 * settings panel can show a dozen of these at once.
 */
export function DiscardsMark({ title, compact }: { title?: string; compact?: boolean }): ReactNode {
  const text = title ?? "Discards information relative to the decoded source.";
  if (compact) {
    // Inside a chip that already carries the fact as its tooltip: the glyph alone.
    return (
      <span role="img" aria-label="Discards information" className="inline-flex shrink-0 text-warn">
        <IconDiscards size={11} />
      </span>
    );
  }
  return (
    <Tooltip content={text}>
      <span
        data-chip=""
        role="img"
        aria-label={`Discards information. ${text}`}
        tabIndex={0}
        className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-warn"
      >
        <IconDiscards size={13} />
      </span>
    </Tooltip>
  );
}

/** The inert marker. The reason travels in the tooltip and in the ⓘ, not in a sentence. */
export function InertMark({ reason }: { reason: string }): ReactNode {
  return (
    <span
      data-chip=""
      className="inline-flex h-5 items-center gap-1 text-2xs font-medium text-fg-muted"
      title={reason}
    >
      Inert
    </span>
  );
}

function FieldShell({
  chrome,
  htmlFor,
  children,
  valueSlot,
  unit,
}: {
  chrome: FieldChrome;
  htmlFor?: string;
  children?: ReactNode;
  /** The editable value, rendered on the label row. */
  valueSlot?: ReactNode;
  /** Short unit shown after the value. */
  unit?: string | null;
}): ReactNode {
  const explainMode = useAppStore((s) => s.explainMode);
  const inert = (chrome.disabled ?? false) && chrome.inertReason !== undefined;
  const info = fieldInfo(chrome);
  return (
    <div className={cn("space-y-1", chrome.disabled && "opacity-70")}>
      <div className="flex min-h-7 items-center gap-1.5">
        <label className="do-label min-w-0 flex-1 truncate" {...(htmlFor ? { htmlFor } : {})}>
          {chrome.label}
        </label>
        {chrome.mixed ? <MixedIndicator /> : null}
        {inert && chrome.inertReason ? <InertMark reason={chrome.inertReason} /> : null}
        {chrome.discards ? <DiscardsMark /> : null}
        {valueSlot}
        {unit ? <span className="min-w-3 text-xs text-fg-muted">{unit}</span> : null}
        {info ? (
          <InfoAffordance label={chrome.label} className="-mr-1">
            {info}
          </InfoAffordance>
        ) : null}
        {chrome.action}
      </div>
      {children}
      {explainMode && chrome.explain ? <p className="do-hint">{chrome.explain}</p> : null}
    </div>
  );
}

/**
 * The popover body for a control: whatever the caller supplied, plus the unit space and the
 * inert reason when the control is inert, so both are keyboard-reachable and not tooltip-only.
 */
function fieldInfo(chrome: FieldChrome): ReactNode {
  const inertNote =
    (chrome.disabled ?? false) && chrome.inertReason !== undefined ? (
      <Explanation tone="warn" title="Inert here.">
        {chrome.inertReason}
      </Explanation>
    ) : null;
  const unitNote =
    chrome.units && chrome.units !== shortUnit(chrome.units, chrome.label) ? (
      <p className="do-hint font-mono">{chrome.units}</p>
    ) : null;
  if (!chrome.info && !inertNote && !unitNote) return null;
  return (
    <>
      {inertNote}
      {chrome.info}
      {unitNote}
    </>
  );
}

/* --------------------------------------------------------------- number --- */

export function NumberInput({
  id,
  value,
  min,
  max,
  step,
  onCommit,
  disabled,
  ariaLabel,
  className,
  placeholder,
}: {
  id?: string;
  value: number | null;
  min?: number;
  max?: number;
  step?: number;
  onCommit: (value: number) => void;
  disabled?: boolean;
  ariaLabel: string;
  className?: string;
  placeholder?: string;
}): ReactNode {
  const [draft, setDraft] = useState<string>(value === null ? "" : String(value));
  useEffect(() => {
    setDraft(value === null ? "" : String(value));
  }, [value]);

  const commit = (): void => {
    const parsed = Number.parseFloat(draft);
    if (!Number.isFinite(parsed)) {
      setDraft(value === null ? "" : String(value));
      return;
    }
    let next = parsed;
    if (min !== undefined) next = Math.max(min, next);
    if (max !== undefined) next = Math.min(max, next);
    if (step !== undefined && step >= 1) next = Math.round(next / step) * step;
    onCommit(next);
    setDraft(String(next));
  };

  return (
    <input
      {...(id ? { id } : {})}
      type="number"
      inputMode="decimal"
      className={cn("do-input w-[4.25rem] text-right font-mono text-xs", className)}
      value={draft}
      {...(min === undefined ? {} : { min })}
      {...(max === undefined ? {} : { max })}
      {...(step === undefined ? {} : { step })}
      {...(placeholder ? { placeholder } : {})}
      disabled={disabled ?? false}
      aria-label={ariaLabel}
      onChange={(e) => {
        setDraft(e.target.value);
      }}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          commit();
        }
      }}
    />
  );
}

/** Slider plus an exact numeric field, sharing one label. */
export function SliderField({
  chrome,
  value,
  min,
  max,
  step,
  onChange,
  /** True when the bounds came from the probed capability registry. */
  rangeSource,
}: {
  chrome: FieldChrome;
  value: number;
  min: number;
  max: number;
  step: number;
  onChange: (value: number) => void;
  rangeSource?: "registry" | "documented";
}): ReactNode {
  const id = useId();
  const decimals = step < 1 ? Math.min(3, String(step).split(".")[1]?.length ?? 1) : 0;
  // Range provenance is a fact the user must be able to reach, but § 10 puts it behind the
  // ⓘ rather than in the unit line beside the slider. Nothing is dropped: the bounds and
  // where they came from are both stated inside the popover.
  const rangeNote =
    rangeSource === "registry"
      ? `Range ${String(min)}–${String(max)}, step ${String(step)}, probed from this build.`
      : rangeSource === "documented"
        ? `Range ${String(min)}–${String(max)}, step ${String(step)} — the documented range; this build's registry reports none.`
        : `Range ${String(min)}–${String(max)}, step ${String(step)}.`;
  const shellChrome: FieldChrome = {
    ...chrome,
    info: (
      <>
        {chrome.info}
        <Explanation>{rangeNote}</Explanation>
      </>
    ),
  };
  return (
    <FieldShell
      chrome={shellChrome}
      htmlFor={id}
      unit={shortUnit(chrome.units, chrome.label)}
      valueSlot={
        <NumberInput
          id={id}
          value={value}
          min={min}
          max={max}
          step={step}
          disabled={chrome.disabled ?? false}
          onCommit={onChange}
          ariaLabel={`${chrome.label} exact value${chrome.units ? ` in ${chrome.units}` : ""}`}
        />
      }
    >
      <SliderPrimitive.Root
        className="relative flex h-5 w-full touch-none items-center select-none"
        value={[value]}
        min={min}
        max={max}
        step={step}
        disabled={chrome.disabled ?? false}
        onValueChange={(next) => {
          const v = next[0];
          if (v !== undefined) onChange(Number(v.toFixed(decimals)));
        }}
      >
        <SliderPrimitive.Track className="relative h-0.5 w-full grow rounded-full bg-track">
          <SliderPrimitive.Range className="absolute h-full rounded-full bg-accent" />
        </SliderPrimitive.Track>
        {/*
          The name goes on the **Thumb**: Radix puts `role="slider"` there, not on `Root`,
          so the `aria-label` that used to sit on `Root` named a plain `<span>` wrapper and
          the slider itself had no accessible name at all. Measured in the running window
          with the DevTools Accessibility domain before the change: `role=slider name=""`.
        */}
        <SliderPrimitive.Thumb
          aria-label={`${chrome.label} slider${chrome.units ? ` (${chrome.units})` : ""}`}
          className="block h-3.5 w-3.5 rounded-full border-2 border-panel bg-accent shadow-[0_0_0_1px_var(--do-border-strong)]"
        />
      </SliderPrimitive.Root>
    </FieldShell>
  );
}

/** Bare numeric field (no slider), for counts and byte budgets. */
export function NumberField({
  chrome,
  value,
  min,
  max,
  step,
  onChange,
  placeholder,
}: {
  chrome: FieldChrome;
  value: number | null;
  min?: number;
  max?: number;
  step?: number;
  onChange: (value: number) => void;
  placeholder?: string;
}): ReactNode {
  const id = useId();
  return (
    <FieldShell
      chrome={chrome}
      htmlFor={id}
      unit={shortUnit(chrome.units, chrome.label)}
      valueSlot={
        <NumberInput
          id={id}
          value={value}
          {...(min === undefined ? {} : { min })}
          {...(max === undefined ? {} : { max })}
          {...(step === undefined ? {} : { step })}
          {...(placeholder ? { placeholder } : {})}
          disabled={chrome.disabled ?? false}
          onCommit={onChange}
          ariaLabel={`${chrome.label}${chrome.units ? ` in ${chrome.units}` : ""}`}
          className="w-24"
        />
      }
    />
  );
}

/** Numeric field that can be unset, with the unset meaning spelled out. */
export function OptionalNumberField({
  chrome,
  value,
  min,
  max,
  step,
  unsetLabel,
  onChange,
}: {
  chrome: FieldChrome;
  value: number | null;
  min: number;
  max: number;
  step: number;
  unsetLabel: string;
  onChange: (value: number | null) => void;
}): ReactNode {
  const id = useId();
  const enabledId = `${id}-set`;
  return (
    <FieldShell
      chrome={chrome}
      htmlFor={id}
      unit={shortUnit(chrome.units, chrome.label)}
      valueSlot={
        <>
          <CheckboxBox
            id={enabledId}
            ariaLabel={`Set ${chrome.label} explicitly`}
            checked={value !== null}
            disabled={chrome.disabled ?? false}
            onChange={(checked) => {
              onChange(checked ? (value ?? min) : null);
            }}
          />
          <NumberInput
            id={id}
            value={value}
            min={min}
            max={max}
            step={step}
            disabled={(chrome.disabled ?? false) || value === null}
            onCommit={onChange}
            ariaLabel={`${chrome.label}${chrome.units ? ` in ${chrome.units}` : ""}`}
            placeholder={unsetLabel}
            className="w-24"
          />
        </>
      }
    />
  );
}

/* --------------------------------------------------------------- toggle --- */

export function ToggleField({
  chrome,
  checked,
  onChange,
}: {
  chrome: FieldChrome;
  checked: boolean;
  onChange: (checked: boolean) => void;
}): ReactNode {
  const id = useId();
  const labelId = `${id}-label`;
  const explainMode = useAppStore((s) => s.explainMode);
  const inert = (chrome.disabled ?? false) && chrome.inertReason !== undefined;
  const info = fieldInfo(chrome);
  return (
    <div className={cn("space-y-1", chrome.disabled && "opacity-70")}>
      <div className="flex min-h-7 items-center gap-1.5">
        <label id={labelId} htmlFor={id} className="do-label min-w-0 flex-1 cursor-pointer truncate">
          {chrome.label}
        </label>
        {chrome.mixed ? <MixedIndicator /> : null}
        {inert && chrome.inertReason ? <InertMark reason={chrome.inertReason} /> : null}
        {chrome.discards ? <DiscardsMark /> : null}
        {/*
          `aria-labelledby` as well as `<label htmlFor>`. Radix renders these controls as
          `<button>`; a `<label for>` on a button *is* valid HTML and Chromium does compute
          the name from it (measured: `role=switch name="Advanced parameters"` with the
          label alone). But HTML-AAM's name computation for `button` lists only
          aria-labelledby, aria-label, subtree and title — the label is a browser courtesy,
          not a guarantee — so the association is stated explicitly here.
        */}
        <SwitchPrimitive.Root
          id={id}
          aria-labelledby={labelId}
          checked={checked}
          disabled={chrome.disabled ?? false}
          onCheckedChange={onChange}
          className="relative h-5 w-9 shrink-0 rounded-full border border-border-strong bg-track transition-colors data-[state=checked]:border-accent data-[state=checked]:bg-accent"
          style={{ transitionDuration: "var(--do-dur)" }}
        >
          <SwitchPrimitive.Thumb className="block h-3.5 w-3.5 translate-x-0.5 rounded-full bg-panel shadow-sm transition-transform data-[state=checked]:translate-x-[1.125rem] data-[state=checked]:bg-accent-fg" />
        </SwitchPrimitive.Root>
        {info ? (
          <InfoAffordance label={chrome.label} className="-mr-1">
            {info}
          </InfoAffordance>
        ) : null}
        {chrome.action}
      </div>
      {explainMode && chrome.explain ? <p className="do-hint">{chrome.explain}</p> : null}
    </div>
  );
}

/**
 * A checkbox with a 24 × 24 hit area around a 16 px box. Radix puts the button role on
 * `Root`, so the hit area is the root and the drawn box is a child.
 */
function CheckboxBox({
  id,
  ariaLabel,
  ariaLabelledBy,
  checked,
  disabled,
  onChange,
  className,
}: {
  id: string;
  ariaLabel?: string;
  ariaLabelledBy?: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
  className?: string;
}): ReactNode {
  return (
    <CheckboxPrimitive.Root
      id={id}
      {...(ariaLabel ? { "aria-label": ariaLabel } : {})}
      {...(ariaLabelledBy ? { "aria-labelledby": ariaLabelledBy } : {})}
      checked={checked}
      disabled={disabled ?? false}
      onCheckedChange={(next) => {
        onChange(next === true);
      }}
      className={cn("group flex h-6 w-6 shrink-0 items-center justify-center rounded", className)}
    >
      <span
        aria-hidden="true"
        className="flex h-4 w-4 items-center justify-center rounded-sm border border-border-strong bg-panel group-data-[state=checked]:border-accent group-data-[state=checked]:bg-accent"
      >
        <CheckboxPrimitive.Indicator>
          <Check size={11} className="text-accent-fg" aria-hidden="true" />
        </CheckboxPrimitive.Indicator>
      </span>
    </CheckboxPrimitive.Root>
  );
}

export function CheckboxField({
  label,
  checked,
  onChange,
  info,
  infoLabel,
  disabled,
}: {
  label: ReactNode;
  checked: boolean;
  onChange: (checked: boolean) => void;
  /** Explanation behind the ⓘ. § 10: never a paragraph under the box. */
  info?: ReactNode;
  /** Name for the ⓘ ("About <infoLabel>") when `label` is not a plain string. */
  infoLabel?: string;
  disabled?: boolean;
}): ReactNode {
  const id = useId();
  const labelId = `${id}-label`;
  const name = infoLabel ?? (typeof label === "string" ? label : "this option");
  return (
    <div className="flex min-h-6 items-center gap-1.5">
      <CheckboxBox
        id={id}
        ariaLabelledBy={labelId}
        checked={checked}
        disabled={disabled ?? false}
        onChange={onChange}
        className="-ml-1"
      />
      <label id={labelId} htmlFor={id} className="cursor-pointer text-xs leading-snug text-fg">
        {label}
      </label>
      {info ? <InfoAffordance label={name}>{info}</InfoAffordance> : null}
    </div>
  );
}

/* --------------------------------------------------------------- select --- */

export type Option<T extends string = string> = {
  value: T;
  label: string;
  disabled?: boolean;
  note?: string;
};

export function SelectField<T extends string>({
  chrome,
  value,
  options,
  onChange,
  placeholder,
  inline,
}: {
  chrome: FieldChrome;
  value: T | null;
  options: ReadonlyArray<Option<T>>;
  onChange: (value: T) => void;
  placeholder?: string;
  /** Put the trigger on the label row (for short option labels) instead of beneath it. */
  inline?: boolean;
}): ReactNode {
  const id = useId();
  const selected = options.find((o) => o.value === value);
  // The selected option's note — an encoder gate, or "not accepted by the engine in this
  // installation" — is a fact, so it stays reachable; § 10 puts it behind the ⓘ and a
  // one-word chip rather than in a sentence under the control.
  const shellChrome: FieldChrome = selected?.note
    ? {
        ...chrome,
        info: (
          <>
            {chrome.info}
            <Explanation tone="warn">{selected.note}</Explanation>
          </>
        ),
        action: (
          <>
            <span
              data-chip=""
              className="inline-flex h-5 items-center text-2xs font-medium text-fg-muted"
              title={selected.note}
            >
              Note
            </span>
            {chrome.action}
          </>
        ),
      }
    : chrome;
  const trigger = (
    <SelectPrimitive.Root
      {...(value === null ? {} : { value })}
      disabled={chrome.disabled ?? false}
      onValueChange={(next) => {
        onChange(next as T);
      }}
    >
      <SelectPrimitive.Trigger
        id={id}
        className={cn(
          "do-input flex items-center justify-between gap-2 text-left text-xs",
          inline ? "min-w-28" : "w-full",
        )}
        aria-label={chrome.label}
      >
        <span className="min-w-0 truncate">
          <SelectPrimitive.Value placeholder={chrome.mixed ? "Mixed values" : (placeholder ?? "Select…")} />
        </span>
        <ChevronDown size={13} className="shrink-0 text-fg-muted" aria-hidden="true" />
      </SelectPrimitive.Trigger>
      <SelectPrimitive.Portal>
        <SelectPrimitive.Content
          position="popper"
          sideOffset={4}
          className="do-anim-in z-50 max-h-80 min-w-[var(--radix-select-trigger-width)] overflow-auto rounded border border-border bg-panel p-1 shadow-[var(--do-shadow)]"
        >
          <SelectPrimitive.Viewport>
            {options.map((option) => (
              <SelectPrimitive.Item
                key={option.value}
                value={option.value}
                disabled={option.disabled ?? false}
                className="relative flex min-h-7 cursor-pointer flex-col justify-center rounded px-2 py-1 pl-6 text-xs text-fg outline-none data-[disabled]:cursor-not-allowed data-[disabled]:text-fg-muted data-[highlighted]:bg-selection"
              >
                <SelectPrimitive.ItemIndicator className="absolute top-1/2 left-1.5 -translate-y-1/2">
                  <Check size={11} aria-hidden="true" />
                </SelectPrimitive.ItemIndicator>
                <SelectPrimitive.ItemText>{option.label}</SelectPrimitive.ItemText>
                {option.note ? <span className="block text-2xs text-fg-muted">{option.note}</span> : null}
              </SelectPrimitive.Item>
            ))}
          </SelectPrimitive.Viewport>
        </SelectPrimitive.Content>
      </SelectPrimitive.Portal>
    </SelectPrimitive.Root>
  );
  return inline ? (
    <FieldShell chrome={shellChrome} htmlFor={id} valueSlot={trigger} />
  ) : (
    <FieldShell chrome={shellChrome} htmlFor={id}>
      {trigger}
    </FieldShell>
  );
}

/* --------------------------------------------------- segmented control --- */

/**
 * Exclusive choice rendered as a button group. Used for view modes and small enums.
 *
 * The group has one hairline edge; the chosen segment is a pale fill, a semibold label and a
 * 1 px ring, so the state is readable without a dark block and without relying on the fill
 * alone (WCAG 1.4.11).
 */
export function SegmentedControl<T extends string>({
  label,
  value,
  options,
  onChange,
  className,
  compact,
}: {
  label: string;
  value: T;
  options: ReadonlyArray<{ value: T; label: string; icon?: ReactNode; title?: string }>;
  onChange: (value: T) => void;
  className?: string;
  compact?: boolean;
}): ReactNode {
  return (
    <ToggleGroupPrimitive.Root
      type="single"
      value={value}
      aria-label={label}
      onValueChange={(next) => {
        if (next) onChange(next as T);
      }}
      className={cn(
        "inline-flex h-7 items-stretch gap-px rounded border border-border-strong bg-panel p-px",
        className,
      )}
    >
      {options.map((option) => (
        <ToggleGroupPrimitive.Item
          key={option.value}
          value={option.value}
          {...(option.title ? { title: option.title } : {})}
          aria-label={option.title ?? option.label}
          className={cn(
            "flex items-center gap-1.5 rounded-[3px] px-2.5 text-xs text-fg-muted transition-colors hover:text-fg data-[state=on]:bg-selection data-[state=on]:font-semibold data-[state=on]:text-fg data-[state=on]:shadow-[inset_0_0_0_1px_var(--do-border-strong)]",
            compact && "px-1.5",
          )}
          style={{ transitionDuration: "var(--do-dur)" }}
        >
          {option.icon}
          {compact ? <span className="sr-only">{option.label}</span> : option.label}
        </ToggleGroupPrimitive.Item>
      ))}
    </ToggleGroupPrimitive.Root>
  );
}

/** Multi-choice button group (PNG filters, metric selection, difference maps). */
export function MultiToggle<T extends string>({
  label,
  values,
  options,
  onChange,
  className,
}: {
  label: string;
  values: readonly T[];
  options: ReadonlyArray<{ value: T; label: string; title?: string }>;
  onChange: (values: T[]) => void;
  className?: string;
}): ReactNode {
  return (
    <ToggleGroupPrimitive.Root
      type="multiple"
      value={[...values]}
      aria-label={label}
      onValueChange={(next) => {
        onChange(next as T[]);
      }}
      className={cn("flex flex-wrap gap-1", className)}
    >
      {options.map((option) => (
        <ToggleGroupPrimitive.Item
          key={option.value}
          value={option.value}
          {...(option.title ? { title: option.title } : {})}
          className="min-h-6 rounded border border-border px-2 text-xs text-fg-muted hover:text-fg data-[state=on]:border-border-strong data-[state=on]:bg-selection data-[state=on]:font-semibold data-[state=on]:text-fg"
        >
          {option.label}
        </ToggleGroupPrimitive.Item>
      ))}
    </ToggleGroupPrimitive.Root>
  );
}

/** Plain text field with a label. */
export function TextField({
  chrome,
  value,
  onChange,
  placeholder,
  monospace,
}: {
  chrome: FieldChrome;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  monospace?: boolean;
}): ReactNode {
  const id = useId();
  return (
    <FieldShell chrome={chrome} htmlFor={id}>
      <input
        id={id}
        type="text"
        className={cn("do-input w-full", monospace && "font-mono")}
        value={value}
        disabled={chrome.disabled ?? false}
        {...(placeholder ? { placeholder } : {})}
        onChange={(e) => {
          onChange(e.target.value);
        }}
      />
    </FieldShell>
  );
}

/** Search input with a visible label rendered off-screen for compact toolbars. */
export function SearchInput({
  label,
  value,
  onChange,
  placeholder,
  className,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  className?: string;
}): ReactNode {
  const id = useId();
  return (
    <>
      <label htmlFor={id} className="sr-only">
        {label}
      </label>
      <input
        id={id}
        type="search"
        className={cn("do-input w-full", className)}
        value={value}
        {...(placeholder ? { placeholder } : {})}
        onChange={(e) => {
          onChange(e.target.value);
        }}
      />
    </>
  );
}
