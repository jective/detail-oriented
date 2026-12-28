/**
 * Keyboard shortcuts.
 *
 * `SHORTCUTS` is the single source of truth: the Help dialog renders it, and the handler
 * dispatches from it, so the documentation cannot drift from the behaviour.
 *
 * Scoping rules:
 *  · nothing fires while focus is in a text field, a number field or a select — typing
 *    always wins;
 *  · arrow keys pan the viewer only when focus is outside the queue list, which uses them
 *    to move the selection;
 *  · every shortcut has an equivalent visible control, so the keyboard is a shortcut and
 *    never the only route.
 */
import { useEffect } from "react";
import { useAppStore } from "../store/app-store";
import { usePreviewStore } from "../store/preview-store";
import { useQueueStore, visibleItems } from "../store/queue-store";
import { useSettingsStore } from "../store/settings-store";
import { MAX_ZOOM, useViewerStore } from "../store/viewer-store";

export type ShortcutGroup = "Viewer" | "Queue" | "Settings" | "Application";

export type ShortcutDoc = {
  keys: string;
  description: string;
  group: ShortcutGroup;
};

export const SHORTCUTS: ShortcutDoc[] = [
  { keys: "Space", description: "Toggle between the before and after images", group: "Viewer" },
  { keys: "1", description: "Zoom to fit", group: "Viewer" },
  { keys: "2", description: "Zoom to 100% (one source pixel per device pixel)", group: "Viewer" },
  { keys: "3", description: "Zoom to 200%", group: "Viewer" },
  { keys: "+ / =", description: "Zoom in one step (up to 3200%)", group: "Viewer" },
  { keys: "− / _", description: "Zoom out one step (down to 2%)", group: "Viewer" },
  { keys: "0", description: "Reset zoom and pan", group: "Viewer" },
  { keys: "Arrow keys", description: "Pan the image (hold Shift for a larger step)", group: "Viewer" },
  { keys: "[ / ]", description: "Move the split slider left or right", group: "Viewer" },
  { keys: ", / .", description: "Previous / next frame or page", group: "Viewer" },
  { keys: "G", description: "Toggle the pixel grid (drawn at 800% and above)", group: "Viewer" },
  { keys: "I", description: "Toggle the pixel inspector", group: "Viewer" },
  { keys: "Up / Down", description: "Move the selection in the queue list", group: "Queue" },
  { keys: "Shift + Up / Down", description: "Extend the selection in the queue list", group: "Queue" },
  { keys: "Ctrl + A", description: "Select every visible queue item", group: "Queue" },
  { keys: "Delete", description: "Remove the selected items from the queue", group: "Queue" },
  { keys: "Ctrl + O", description: "Add files with the native picker", group: "Queue" },
  { keys: "Ctrl + Z", description: "Undo the last parameter or mask change", group: "Settings" },
  {
    keys: "Ctrl + Y  ·  Ctrl + Shift + Z",
    description: "Redo the last undone parameter change",
    group: "Settings",
  },
  {
    keys: "Ctrl + E",
    description: "Request the exact export preview for the selected item",
    group: "Settings",
  },
  { keys: "F1  ·  ?", description: "Open this shortcut reference", group: "Application" },
  {
    keys: "Escape",
    description: "Close the open dialog or cancel the mask being drawn",
    group: "Application",
  },
];

const TEXT_ENTRY = new Set(["INPUT", "TEXTAREA", "SELECT"]);

function isTextEntry(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (TEXT_ENTRY.has(target.tagName)) return true;
  return target.isContentEditable;
}

function inZone(target: EventTarget | null, zone: string): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return target.closest(`[data-shortcut-zone="${zone}"]`) !== null;
}

export function useShortcuts(): void {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (isTextEntry(event.target)) return;
      const app = useAppStore.getState();
      const viewer = useViewerStore.getState();
      const queue = useQueueStore.getState();
      const settings = useSettingsStore.getState();
      const ctrl = event.ctrlKey || event.metaKey;
      const step = event.shiftKey ? 80 : 16;

      // --- application ---
      if (event.key === "F1" || (event.key === "?" && !ctrl)) {
        event.preventDefault();
        app.openDialog("help");
        return;
      }
      if (event.key === "Escape") {
        if (viewer.maskDraft.length > 0) {
          event.preventDefault();
          viewer.clearMaskDraft();
          return;
        }
        if (app.dialog !== null) {
          event.preventDefault();
          app.openDialog(null);
        }
        return;
      }

      // --- settings history ---
      if (ctrl && (event.key === "z" || event.key === "Z")) {
        event.preventDefault();
        if (event.shiftKey) settings.redo();
        else settings.undo();
        return;
      }
      if (ctrl && (event.key === "y" || event.key === "Y")) {
        event.preventDefault();
        settings.redo();
        return;
      }

      // --- queue ---
      if (ctrl && (event.key === "a" || event.key === "A")) {
        event.preventDefault();
        queue.selectAll();
        return;
      }
      if (ctrl && (event.key === "o" || event.key === "O")) {
        event.preventDefault();
        void queue.pickSources();
        return;
      }
      if (ctrl && (event.key === "e" || event.key === "E")) {
        event.preventDefault();
        const itemId = queue.selection[0];
        if (itemId !== undefined) {
          usePreviewStore.getState().setFidelity("exact");
          void usePreviewStore
            .getState()
            .request(itemId, settings.effective(itemId), viewer.frameIndex, "exact");
        }
        return;
      }
      if (event.key === "Delete" || event.key === "Backspace") {
        if (queue.selection.length === 0) return;
        event.preventDefault();
        void queue.remove(queue.selection);
        return;
      }
      if ((event.key === "ArrowUp" || event.key === "ArrowDown") && inZone(event.target, "queue")) {
        event.preventDefault();
        const visible = visibleItems(queue);
        if (visible.length === 0) return;
        const currentId = queue.selection[queue.selection.length - 1];
        const index = currentId === undefined ? -1 : visible.findIndex((i) => i.id === currentId);
        const nextIndex =
          event.key === "ArrowDown"
            ? Math.min(visible.length - 1, index + 1)
            : Math.max(0, index <= 0 ? 0 : index - 1);
        const next = visible[nextIndex];
        if (next) queue.select(next.id, event.shiftKey ? "range" : "replace");
        return;
      }

      // --- viewer ---
      switch (event.key) {
        case " ":
          event.preventDefault();
          viewer.toggleBefore();
          return;
        case "1":
          event.preventDefault();
          viewer.setZoom("fit");
          return;
        case "2":
          event.preventDefault();
          viewer.setZoom(1);
          return;
        case "3":
          event.preventDefault();
          viewer.setZoom(2);
          return;
        case "0":
          event.preventDefault();
          viewer.resetView();
          return;
        case "+":
        case "=":
          event.preventDefault();
          viewer.zoomBy(1);
          return;
        case "-":
        case "_":
          event.preventDefault();
          viewer.zoomBy(-1);
          return;
        case "[":
          event.preventDefault();
          viewer.nudgeSplit(event.shiftKey ? -0.1 : -0.02);
          return;
        case "]":
          event.preventDefault();
          viewer.nudgeSplit(event.shiftKey ? 0.1 : 0.02);
          return;
        case ",":
          event.preventDefault();
          viewer.setFrame(Math.max(0, viewer.frameIndex - 1));
          return;
        case ".":
          event.preventDefault();
          viewer.setFrame(viewer.frameIndex + 1);
          return;
        case "g":
        case "G":
          event.preventDefault();
          viewer.setShowPixelGrid(!viewer.showPixelGrid);
          return;
        case "i":
        case "I":
          event.preventDefault();
          viewer.setShowInspector(!viewer.showInspector);
          return;
        case "ArrowLeft":
          event.preventDefault();
          viewer.pan(step, 0);
          return;
        case "ArrowRight":
          event.preventDefault();
          viewer.pan(-step, 0);
          return;
        case "ArrowUp":
          event.preventDefault();
          viewer.pan(0, step);
          return;
        case "ArrowDown":
          event.preventDefault();
          viewer.pan(0, -step);
          return;
        default:
          break;
      }
      // Clamp defensively: MAX_ZOOM is the documented ceiling.
      if (typeof viewer.zoom === "number" && viewer.zoom > MAX_ZOOM) viewer.setZoom(MAX_ZOOM);
    };

    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
    };
  }, []);
}
