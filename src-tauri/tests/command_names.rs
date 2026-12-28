//! The IPC contract test.
//!
//! `src/ipc/commands.ts` is the frontend's only list of things it may call, and
//! `commands::COMMAND_NAMES` is the backend's only list of things it answers. If they drift,
//! the failure mode is a button that throws "command not found" at a user — at runtime,
//! after a release, in whichever feature nobody clicked during review.
//!
//! So this test reads the TypeScript file and compares the two lists, plus the `EVENTS` map
//! against the channel names the backend emits on. Both directions are checked and both
//! report *which* names are missing, because "the lists differ" is not a useful failure.
//!
//! The parse is deliberately dumb — a regex over the array literal — rather than a
//! TypeScript parse: this must run in `cargo test` with no Node toolchain present.

use detail_oriented_lib::{commands::COMMAND_NAMES, events::EVENT_NAMES};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is `<repo>/src-tauri`.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri has a parent")
        .to_path_buf()
}

fn commands_ts() -> String {
    let path = repo_root().join("src").join("ipc").join("commands.ts");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// Extract the string literals of a `export const NAME = [ … ] as const;` array.
fn parse_const_array(source: &str, name: &str) -> Vec<String> {
    let needle = format!("export const {name} = [");
    let start = source
        .find(&needle)
        .unwrap_or_else(|| panic!("`{needle}` not found in commands.ts"))
        + needle.len();
    let rest = &source[start..];
    let end = rest
        .find(']')
        .unwrap_or_else(|| panic!("`export const {name}` array is not closed"));
    string_literals(&rest[..end])
}

/// Extract the string values of a `export const NAME = { key: "value", … } as const;` map.
fn parse_const_map_values(source: &str, name: &str) -> Vec<String> {
    let needle = format!("export const {name} = {{");
    let start = source
        .find(&needle)
        .unwrap_or_else(|| panic!("`{needle}` not found in commands.ts"))
        + needle.len();
    let rest = &source[start..];
    let end = rest
        .find('}')
        .unwrap_or_else(|| panic!("`export const {name}` object is not closed"));
    string_literals(&rest[..end])
}

/// Every double-quoted literal in a fragment, ignoring `//` line comments.
///
/// The comment strip has to be *inside* the scanner rather than a `split("//")` on the
/// line, because the event names are themselves URLs: `"scan://event"` contains `//` and
/// splitting on it would silently truncate every channel name to `scan:`.
fn string_literals(fragment: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in fragment.lines() {
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                // A `//` outside a string starts a comment: the rest of the line is prose.
                '/' if chars.peek() == Some(&'/') => break,
                '"' => {
                    let mut lit = String::new();
                    for c in chars.by_ref() {
                        if c == '"' {
                            break;
                        }
                        lit.push(c);
                    }
                    if !lit.is_empty() {
                        out.push(lit);
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn diff_report(label_a: &str, a: &BTreeSet<String>, label_b: &str, b: &BTreeSet<String>) -> String {
    let only_a: Vec<&String> = a.difference(b).collect();
    let only_b: Vec<&String> = b.difference(a).collect();
    format!(
        "only in {label_a}: {only_a:?}\nonly in {label_b}: {only_b:?}\n\
         Add the missing entries to BOTH src/ipc/commands.ts and \
         src-tauri/src/commands/mod.rs."
    )
}

#[test]
fn the_rust_and_typescript_command_lists_are_identical() {
    let ts: BTreeSet<String> = parse_const_array(&commands_ts(), "COMMAND_NAMES")
        .into_iter()
        .collect();
    let rust: BTreeSet<String> = COMMAND_NAMES.iter().map(|s| s.to_string()).collect();

    assert!(
        !ts.is_empty(),
        "no command names were parsed out of commands.ts"
    );
    assert_eq!(
        ts,
        rust,
        "the IPC command lists have drifted.\n{}",
        diff_report("commands.ts", &ts, "commands/mod.rs", &rust)
    );
}

#[test]
fn the_lists_are_in_the_same_order_so_reviews_line_up() {
    let ts = parse_const_array(&commands_ts(), "COMMAND_NAMES");
    let rust: Vec<String> = COMMAND_NAMES.iter().map(|s| s.to_string()).collect();
    assert_eq!(
        ts, rust,
        "the command lists contain the same names in a different order; keep them in the \
         same order so a diff of one is readable next to the other"
    );
}

#[test]
fn every_event_channel_the_backend_emits_on_is_declared_in_the_frontend() {
    let ts: BTreeSet<String> = parse_const_map_values(&commands_ts(), "EVENTS")
        .into_iter()
        .collect();
    let rust: BTreeSet<String> = EVENT_NAMES.iter().map(|s| s.to_string()).collect();
    assert!(
        !ts.is_empty(),
        "no event names were parsed out of commands.ts"
    );
    assert_eq!(
        ts,
        rust,
        "the event channel lists have drifted.\n{}",
        diff_report("commands.ts EVENTS", &ts, "events.rs", &rust)
    );
}

#[test]
fn the_parser_handles_the_shapes_that_actually_appear_in_the_file() {
    // A comment containing a quoted word must not become a name…
    let src = r#"
export const COMMAND_NAMES = [
  "alpha",
  // this mentions "beta" but it is only prose
  "gamma",
] as const;
export const EVENTS = {
  scan: "scan://event",
  batchProgress: "batch://progress",
} as const;
"#;
    assert_eq!(
        parse_const_array(src, "COMMAND_NAMES"),
        vec!["alpha", "gamma"]
    );
    assert_eq!(
        parse_const_map_values(src, "EVENTS"),
        vec!["scan://event", "batch://progress"]
    );
}
