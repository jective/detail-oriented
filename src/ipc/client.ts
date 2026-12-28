/**
 * IpcClient — the single seam between the UI and the backend.
 *
 * The command surface type is derived from the real `ipc` object in `commands.ts`, so a
 * test double cannot drift from the production signatures: if Workstream C adds or
 * changes a command there, both `RealIpc` and `FakeIpc` fail to typecheck until updated.
 *
 * Every method of the command surface is a Tauri command; the only client-level members are
 * `listen`, `onDragDrop`, `artifacts` and `isReal`. (`pickSourceFolders` used to be a
 * client-level directory picker; it is `pick_source_folders` in Rust now.)
 *
 * The app uses `RealIpc` (Tauri `invoke` / `listen` / webview drag-drop). Vitest and the
 * `pnpm dev` browser session use `FakeIpc` (`src/ipc/fake/fake-ipc.ts`), which is a
 * labelled test double: it never claims to compress anything and every number it returns
 * is demo data. Nothing about native IPC correctness can be concluded from it.
 */
import type { UnlistenFn } from "@tauri-apps/api/event";
import type { EventName, EventPayloads, ipc } from "./commands";
import type { ArtifactResolver } from "./artifacts";

/** The command surface, taken from the real implementation so the two cannot diverge. */
export type IpcCommands = typeof ipc;

/** Event channel name → payload type, declared alongside the command list. */
export type IpcEventMap = EventPayloads;
export type IpcEventName = EventName;

/** Payload of a native file drag-drop over the window. */
export type DragDropPayload =
  | { type: "enter" | "over"; position: { x: number; y: number } }
  | { type: "drop"; paths: string[] }
  | { type: "leave" };

export interface IpcClient extends IpcCommands {
  /** Subscribe to a backend event. Resolves with the unsubscribe function. */
  listen<E extends IpcEventName>(event: E, handler: (payload: IpcEventMap[E]) => void): Promise<UnlistenFn>;
  /** Subscribe to native window drag-drop. Paths are handed straight to `addDroppedPaths`. */
  onDragDrop(handler: (payload: DragDropPayload) => void): Promise<UnlistenFn>;
  /** Resolves `do-artifact://` handles for canvas/image rendering. */
  readonly artifacts: ArtifactResolver;
  /** True when this client talks to the real backend. The UI labels demo mode. */
  readonly isReal: boolean;
}

/**
 * Whether we are running inside a Tauri webview. Tauri 2 injects `__TAURI_INTERNALS__`;
 * in a plain browser (`pnpm dev`, vitest) it is absent and the app uses `FakeIpc`.
 */
export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}
