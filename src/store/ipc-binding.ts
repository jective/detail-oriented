/**
 * Module-level binding of the active `IpcClient` for the Zustand stores.
 *
 * React components use `useIpc()`; stores (which are outside the tree) use `getIpc()`.
 * `App` binds the client on mount and tests bind their own `FakeIpc` in `beforeEach`.
 */
import type { IpcClient } from "../ipc/client";

let client: IpcClient | null = null;

export function bindIpc(next: IpcClient | null): void {
  client = next;
}

export function getIpc(): IpcClient {
  if (!client)
    throw new Error("No IpcClient is bound. Call bindIpc() before using store actions that talk to IPC.");
  return client;
}

export function hasIpc(): boolean {
  return client !== null;
}
