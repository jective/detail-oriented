/**
 * Application root.
 *
 * `IpcProvider` picks the client: the real Tauri IPC inside the webview, and the labelled
 * `FakeIpc` test double in a plain browser (`pnpm dev`) or under vitest. Which one is in
 * use is visible in the header and the status bar — the fake never pretends to encode
 * anything.
 *
 * Tests render `<App client={new FakeIpc({ latencyMs: 0 })} />` to pin the double.
 */
import { IpcProvider } from "./ipc/provider";
import type { IpcClient } from "./ipc/client";
import { AppShell } from "./components/layout/AppShell";

export function App({ client }: { client?: IpcClient } = {}): React.ReactNode {
  return (
    <IpcProvider {...(client ? { client } : {})}>
      <AppShell />
    </IpcProvider>
  );
}
