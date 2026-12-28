/**
 * RealIpc — the production `IpcClient`.
 *
 * Every command call goes through the typed `ipc` object in `commands.ts` (which invokes
 * the Rust command of the same name); events go through Tauri's `listen`; native
 * drag-drop comes from `getCurrentWebview().onDragDropEvent`, whose paths are handed
 * straight to `add_dropped_paths` so the backend — not the webview — authorises them.
 *
 * `pickSourceFolders` used to be implemented here with `@tauri-apps/plugin-dialog`, because
 * there was no Rust command for it. There is one now (`pick_source_folders`), it registers
 * each folder as a scan root and returns **handles** rather than paths, so the spread of
 * `ipc` below is the whole implementation and no filesystem path reaches the page at all.
 */
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { ipc } from "./commands";
import { tauriArtifactResolver } from "./artifacts";
import type { DragDropPayload, IpcClient, IpcEventMap, IpcEventName } from "./client";

export function createRealIpc(): IpcClient {
  return {
    ...ipc,
    isReal: true,
    artifacts: tauriArtifactResolver,
    async listen<E extends IpcEventName>(
      event: E,
      handler: (payload: IpcEventMap[E]) => void,
    ): Promise<UnlistenFn> {
      return listen<IpcEventMap[E]>(event, (e) => {
        handler(e.payload);
      });
    },
    async onDragDrop(handler: (payload: DragDropPayload) => void): Promise<UnlistenFn> {
      return getCurrentWebview().onDragDropEvent((event) => {
        const payload = event.payload;
        switch (payload.type) {
          case "drop":
            handler({ type: "drop", paths: payload.paths });
            return;
          case "enter":
          case "over":
            handler({ type: payload.type, position: { x: payload.position.x, y: payload.position.y } });
            return;
          case "leave":
            handler({ type: "leave" });
            return;
        }
      });
    },
  };
}
