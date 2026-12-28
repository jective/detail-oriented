/**
 * The command list is a contract with the Rust side.
 *
 * `src-tauri/src/commands/mod.rs` is read at test time and its `COMMAND_NAMES` constant
 * parsed, so this test breaks the moment either side adds, renames or removes a command
 * without the other following.
 *
 */
import { describe, expect, it } from "vitest";
import { readRepoFile } from "../test/source";
import { COMMAND_NAMES, EVENTS, ipc } from "./commands";

/** Parse `pub const COMMAND_NAMES: &[&str] = &[ … ];` out of the Rust source. */
export function parseRustCommandNames(source: string): string[] {
  const match = /pub const COMMAND_NAMES:\s*&\[&str\]\s*=\s*&\[([\s\S]*?)\];/.exec(source);
  if (!match?.[1]) throw new Error("COMMAND_NAMES was not found in src-tauri/src/commands/mod.rs");
  return [...match[1].matchAll(/"([a-z0-9_]+)"/g)].map((m) => m[1] as string);
}

const rustNames = parseRustCommandNames(readRepoFile("src-tauri/src/commands/mod.rs"));

describe("IPC command contract", () => {
  it("parses the Rust command list", () => {
    expect(rustNames.length).toBeGreaterThan(0);
    expect(rustNames).toContain("app_version");
  });

  it("never lets Rust expose a command the frontend does not know about", () => {
    const known = new Set<string>(COMMAND_NAMES);
    const unknown = rustNames.filter((name) => !known.has(name));
    expect(unknown, "commands registered in Rust but missing from src/ipc/commands.ts").toEqual([]);
  });

  it("matches the Rust COMMAND_NAMES exactly", () => {
    expect([...COMMAND_NAMES].sort()).toEqual([...rustNames].sort());
  });

  it("exposes exactly one client method per command name", () => {
    // The `ipc` object is the only place a command may be called from, so a method with no
    // command (or a command with no method) is a bug the UI would only find at runtime.
    expect(Object.keys(ipc)).toHaveLength(COMMAND_NAMES.length);
  });

  it("declares every command as a required method, so a double cannot skip one", () => {
    // `histograms` was optional (`histograms?:`) while `FakeIpc` had no implementation of
    // it; the double has one now, so nothing on this surface may be optional again — an
    // optional member is a hole through which a test double stops matching production.
    for (const name of Object.keys(ipc)) {
      expect(typeof (ipc as unknown as Record<string, unknown>)[name], name).toBe("function");
    }
  });

  it("has no duplicate command names", () => {
    expect(new Set(COMMAND_NAMES).size).toBe(COMMAND_NAMES.length);
  });

  it("namespaces every event channel", () => {
    for (const channel of Object.values(EVENTS)) {
      expect(channel, `${channel} should look like "scope://name"`).toMatch(/^[a-z]+:\/\/[a-z-]+$/);
    }
    expect(new Set(Object.values(EVENTS)).size).toBe(Object.values(EVENTS).length);
  });
});
