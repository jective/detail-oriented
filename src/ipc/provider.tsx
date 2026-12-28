/**
 * React plumbing for the IPC client.
 *
 * `App` is rendered inside `IpcProvider`, which chooses `RealIpc` inside a Tauri webview
 * and `FakeIpc` otherwise (browser `pnpm dev`, vitest). Tests pass an explicit client.
 */
import { createContext, useContext, useMemo, type ReactNode } from "react";
import type { IpcClient } from "./client";
import { isTauriRuntime } from "./client";
import { createRealIpc } from "./real-ipc";
import { FakeIpc } from "./fake/fake-ipc";

const IpcContext = createContext<IpcClient | null>(null);

export function createDefaultIpc(): IpcClient {
  if (isTauriRuntime()) return createRealIpc();
  return new FakeIpc({ persistSettings: true });
}

export function IpcProvider({ client, children }: { client?: IpcClient; children: ReactNode }): ReactNode {
  const value = useMemo(() => client ?? createDefaultIpc(), [client]);
  return <IpcContext.Provider value={value}>{children}</IpcContext.Provider>;
}

export function useIpc(): IpcClient {
  const client = useContext(IpcContext);
  if (!client) throw new Error("useIpc must be used inside <IpcProvider>.");
  return client;
}
