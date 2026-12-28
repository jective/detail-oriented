import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

/**
 * Node globals are read through `globalThis` so this config typechecks under the app's
 * `tsconfig.json` without adding `@types/node` to the pinned dependency set.
 */
const nodeEnv: Record<string, string | undefined> =
  (globalThis as { process?: { env?: Record<string, string | undefined> } }).process?.env ?? {};

const host = nodeEnv.TAURI_DEV_HOST;

// https://vite.dev/config/
export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host ?? false,
    ...(host ? { hmr: { protocol: "ws" as const, host, port: 1421 } } : {}),
    watch: { ignored: ["**/src-tauri/**", "**/target/**", "**/native/**", "**/vendor/**"] },
  },
  envPrefix: ["VITE_", "TAURI_ENV_*"],
  build: {
    target: nodeEnv.TAURI_ENV_PLATFORM === "windows" ? "chrome105" : "safari13",
    minify: nodeEnv.TAURI_ENV_DEBUG ? false : "esbuild",
    sourcemap: Boolean(nodeEnv.TAURI_ENV_DEBUG),
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}"],
    setupFiles: ["src/test/setup.ts"],
    // The 10k virtualization test measures a render budget; give it room on a cold JIT.
    testTimeout: 20000,
  },
});
