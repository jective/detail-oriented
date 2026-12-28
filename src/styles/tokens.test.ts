/**
 * The colour contract.
 *
 * Two things are asserted here, and both would otherwise rot silently:
 *  1. `tokens.ts` really is a mirror of `index.css` — the CSS is parsed, not trusted;
 *  2. every foreground/background pair the UI actually uses reaches its WCAG threshold in
 *     both themes (4.5:1 for text, 3:1 for UI boundaries).
 *
 * The measured table in docs/dev/frontend.md is produced by `contrastTable()` below.
 */
import { describe, expect, it } from "vitest";
import { readRepoFile } from "../test/source";
const cssText = readRepoFile("src/styles/index.css");

import { CONTRAST_PAIRS, MIN_RATIO, TOKENS, contrastRatio, type ThemeName, type TokenName } from "./tokens";

/** Pull one `--do-*` block out of the stylesheet by the selector that opens it. */
function parseBlock(selector: string): Record<string, string> {
  const start = cssText.indexOf(selector);
  expect(start, `selector ${selector} is missing from index.css`).toBeGreaterThanOrEqual(0);
  const open = cssText.indexOf("{", start);
  const close = cssText.indexOf("}", open);
  const body = cssText.slice(open + 1, close);
  const out: Record<string, string> = {};
  for (const line of body.split(";")) {
    const match = /--do-([a-z-]+)\s*:\s*(#[0-9a-fA-F]{6})/.exec(line);
    if (match?.[1] && match[2]) out[match[1]] = match[2].toLowerCase();
  }
  return out;
}

const PARSED: Record<ThemeName, Record<string, string>> = {
  // The bare `:root` block at the top of the file is the light theme.
  light: parseBlock(":root {"),
  dark: parseBlock(':root[data-theme="dark"] {'),
};

/** The table pasted into docs/dev/frontend.md. */
export function contrastTable(): string {
  const rows: string[] = ["| Pair | Usage | Required | Light | Dark |", "| --- | --- | --- | --- | --- |"];
  for (const pair of CONTRAST_PAIRS) {
    const light = contrastRatio(TOKENS.light[pair.fg], TOKENS.light[pair.bg]);
    const dark = contrastRatio(TOKENS.dark[pair.fg], TOKENS.dark[pair.bg]);
    rows.push(
      `| \`${pair.fg}\` on \`${pair.bg}\` | ${pair.usage} | ${String(MIN_RATIO[pair.role])}:1 | ${light.toFixed(2)}:1 | ${dark.toFixed(2)}:1 |`,
    );
  }
  return rows.join("\n");
}

describe("design tokens", () => {
  it("parses both themes out of index.css", () => {
    expect(Object.keys(PARSED.light).length).toBeGreaterThan(10);
    expect(Object.keys(PARSED.dark).length).toBeGreaterThan(10);
  });

  for (const theme of ["light", "dark"] as ThemeName[]) {
    it(`the ${theme} mirror in tokens.ts matches index.css`, () => {
      for (const [name, value] of Object.entries(TOKENS[theme])) {
        expect(PARSED[theme][name], `--do-${name} in the ${theme} theme`).toBe(value.toLowerCase());
      }
    });
  }

  it("declares the dark palette identically in the media query and the explicit selector", () => {
    // A user who picks dark explicitly must get the same colours as a user whose OS asks
    // for dark; two divergent blocks would be invisible until someone toggled.
    const media = parseBlock(':root:not([data-theme="light"]) {');
    for (const [name, value] of Object.entries(TOKENS.dark)) {
      expect(media[name], `--do-${name} in the prefers-color-scheme block`).toBe(value.toLowerCase());
    }
  });

  it("keeps every documented colour pair above its WCAG threshold in both themes", () => {
    const failures: string[] = [];
    for (const pair of CONTRAST_PAIRS) {
      for (const theme of ["light", "dark"] as ThemeName[]) {
        const ratio = contrastRatio(TOKENS[theme][pair.fg], TOKENS[theme][pair.bg]);
        if (ratio < MIN_RATIO[pair.role]) {
          failures.push(
            `${theme}: ${pair.fg} on ${pair.bg} (${pair.usage}) is ${ratio.toFixed(2)}:1, needs ${String(MIN_RATIO[pair.role])}:1`,
          );
        }
      }
    }
    expect(failures).toEqual([]);
  });

  it("names only tokens that exist", () => {
    const names = new Set<TokenName>(Object.keys(TOKENS.light) as TokenName[]);
    for (const pair of CONTRAST_PAIRS) {
      expect(names.has(pair.fg)).toBe(true);
      expect(names.has(pair.bg)).toBe(true);
    }
  });
});
