/**
 * Minimal ambient declarations for the two Node builtins the test helpers need.
 *
 * `@types/node` is deliberately not in the dependency set (see the note in
 * `vite.config.ts`): the app never runs in Node, and pulling the whole Node typing surface
 * into an app that targets a webview invites code that only compiles there. These few
 * signatures are all the tests use, and they are declared exactly as used so a mistake is
 * still a type error.
 */
declare module "node:fs" {
  export function readFileSync(path: string, encoding: "utf8"): string;
  export function existsSync(path: string): boolean;
}

declare module "node:path" {
  export function dirname(path: string): string;
  export function resolve(...segments: string[]): string;
}

declare module "node:url" {
  export function fileURLToPath(url: string): string;
}
