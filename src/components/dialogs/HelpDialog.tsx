/**
 * Keyboard reference. Rendered from the same `SHORTCUTS` table the handler dispatches
 * from, so the documentation cannot drift from the behaviour.
 */
import { useMemo } from "react";
import { SHORTCUTS, type ShortcutGroup } from "../../hooks/useShortcuts";
import { useAppStore } from "../../store/app-store";
import { Dialog } from "../ui/overlays";
import { Disclosure, Explanation } from "../ui/primitives";

const GROUP_ORDER: ShortcutGroup[] = ["Viewer", "Queue", "Settings", "Application"];

export function HelpDialog(): React.ReactNode {
  const open = useAppStore((s) => s.dialog === "help");
  const openDialog = useAppStore((s) => s.openDialog);

  const grouped = useMemo(
    () =>
      GROUP_ORDER.map((group) => ({
        group,
        items: SHORTCUTS.filter((s) => s.group === group),
      })).filter((g) => g.items.length > 0),
    [],
  );

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        openDialog(next ? "help" : null);
      }}
      title="Keyboard shortcuts"
      description="Every shortcut also has a visible control; the keyboard is never the only way to reach a function."
      width="42rem"
    >
      <div className="space-y-5 p-4">
        <Disclosure summary="Two rules about focus">
          <Explanation tone="info">
            Shortcuts do not fire while the focus is in a text field, a number field or a select, so typing
            always wins. Arrow keys move the queue selection when the focus is inside the queue list and pan
            the image otherwise.
          </Explanation>
        </Disclosure>
        {grouped.map(({ group, items }) => (
          <section key={group} className="space-y-1">
            <h3 className="do-section-title">{group}</h3>
            <dl className="divide-y divide-border">
              {items.map((item) => (
                <div key={item.keys} className="grid grid-cols-[11rem_1fr] gap-3 py-1">
                  <dt className="font-mono text-2xs text-fg">{item.keys}</dt>
                  <dd className="text-2xs text-fg-muted">{item.description}</dd>
                </div>
              ))}
            </dl>
          </section>
        ))}
      </div>
    </Dialog>
  );
}
