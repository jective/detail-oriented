/**
 * Read a file from the repository at test time.
 *
 * Two contract tests need the *source text* of files Vite does not hand back verbatim:
 * `index.css` (the Tailwind plugin consumes it, so `?raw` yields an empty string) and the
 * Rust command list, which is outside the Vite root. Reading from disk is the point —
 * these tests exist to catch drift between files that are edited independently.
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

/** Repository root, derived from this file's own location (`<root>/src/test/source.ts`). */
export const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");

/** Read a repository file as UTF-8 text. Paths are relative to the repository root. */
export function readRepoFile(relativePath: string): string {
  return readFileSync(resolve(REPO_ROOT, relativePath), "utf8");
}
