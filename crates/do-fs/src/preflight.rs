//! Preflight: everything that can be known about a planned batch before any pixel moves.
//!
//! Preflight is advisory *and* authoritative: the report is shown to the user, and every
//! `Error`-severity issue blocks its item. It does not, and cannot, replace the commit-time
//! re-check in [`crate::writer`] — the file system keeps changing while a batch runs.
//!
//! Stable issue codes (documented for the UI and for `docs/user/preflight.md`):
//!
//! | code | severity | meaning |
//! |---|---|---|
//! | `naming_invalid` | error | the template could not render a legal name for this item |
//! | `duplicate_planned_name` | error | two items plan the same output path |
//! | `case_insensitive_collision` | error | two planned names differ only by letter case |
//! | `unicode_normalization_collision` | warning | two planned names may be the same file on a normalising file system |
//! | `unicode_non_ascii_name` | info | the name contains non-ASCII characters |
//! | `source_is_destination` | error | the output would replace its own source |
//! | `path_too_long` | error/info | see [`crate::LEGACY_MAX_PATH`] |
//! | `collision_skip` | warning | destination exists; policy Skip → the item will be skipped |
//! | `collision_rename` | info | destination exists; policy Rename → a suffix will be added |
//! | `collision_overwrite` | warning | destination exists; policy Overwrite → listed in `overwrites` |
//! | `collision_backup` | info | destination exists; policy Backup → the existing file is renamed |
//! | `output_inside_scan_root` | error | outputs would be picked up by the recursive scan |
//! | `disk_space_low` | error | the estimate exceeds the free space on the destination volume |
//! | `disk_space_unknown` | info | free space could not be determined |

use crate::naming::{NameContext, Template};
use crate::{
    collision_key, display_path, has_normalization_hazard, has_trailing_dot_or_space,
    is_reserved_name, normalization_key, LEGACY_MAX_PATH, MAX_COMPONENT_LEN,
};
use do_types::output::{CollisionPolicy, PreflightIssue, PreflightReport, PreflightSeverity};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One item as the caller has already resolved it: which source, which destination
/// directory, and what to substitute into the naming template.
#[derive(Debug, Clone)]
pub struct PlannedItem {
    /// Queue item id.
    pub item_id: String,
    /// Canonical source path.
    pub source: PathBuf,
    /// Canonical destination directory (already authorised).
    pub dest_dir: PathBuf,
    /// Naming context (stem, extension, dimensions, counter, …).
    pub name: NameContext,
    /// Naming template source. Carried per item so a selection override can use a
    /// different template without a parallel structure.
    pub template: String,
    /// Bytes this item is expected to produce. Used only for the disk-space estimate.
    pub estimated_bytes: u64,
}

/// Preflight inputs that are the same for every item.
#[derive(Debug, Clone, Default)]
pub struct PreflightOptions {
    /// Collision policy.
    pub collision: CollisionPolicy,
    /// Scan roots to check against for output recursion (empty = no check).
    pub scan_roots: Vec<PathBuf>,
    /// Whether the scan that produced these items is recursive.
    pub recursive_scan: bool,
    /// Free space to compare the estimate against. `None` asks preflight to probe the
    /// destination volume itself; tests inject a value.
    pub available_bytes_override: Option<u64>,
}

/// Disk-space estimate for the whole batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskSpaceEstimate {
    /// Sum of the per-item estimates.
    pub required_bytes: u64,
    /// Free bytes on the destination volume, if it could be determined.
    pub available_bytes: Option<u64>,
    /// Mount point / volume the figure refers to.
    pub volume: Option<String>,
    /// How `required_bytes` was arrived at, shown verbatim in the UI so the number is
    /// never mistaken for a measurement.
    pub basis: String,
}

/// Preflight result.
#[derive(Debug, Clone)]
pub struct PreflightOutcome {
    /// The report handed to the frontend.
    pub report: PreflightReport,
    /// Planned destination path per item (only items without an `Error` issue).
    pub planned: Vec<(String, PathBuf)>,
    /// Item ids that carry at least one `Error` issue and must not be processed.
    pub blocked: Vec<String>,
    /// Disk-space estimate.
    pub disk: DiskSpaceEstimate,
}

fn issue(
    item_id: &str,
    severity: PreflightSeverity,
    code: &str,
    message: impl Into<String>,
    output_path: Option<String>,
) -> PreflightIssue {
    PreflightIssue {
        item_id: item_id.to_string(),
        severity,
        code: code.to_string(),
        message: message.into(),
        output_path,
    }
}

/// Free bytes on the volume holding `path`, plus the mount point the answer refers to.
///
/// Uses `sysinfo`'s disk list and picks the mount point that is the longest prefix of
/// `path`. Returns `None` when no mount point matches, which happens for network paths
/// that the platform does not enumerate — the caller then reports
/// `disk_space_unknown` rather than guessing.
pub fn available_space(path: &Path) -> Option<(u64, String)> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut best: Option<(&Path, u64)> = None;
    for d in disks.list() {
        let mp = d.mount_point();
        if path.starts_with(mp)
            && best
                .map(|(b, _)| mp.as_os_str().len() > b.as_os_str().len())
                .unwrap_or(true)
        {
            best = Some((mp, d.available_space()));
        }
    }
    best.map(|(mp, free)| (free, display_path(mp)))
}

/// Run preflight over a planned batch.
pub fn preflight(items: &[PlannedItem], opts: &PreflightOptions) -> PreflightOutcome {
    let mut issues: Vec<PreflightIssue> = Vec::new();
    let mut overwrites: Vec<String> = Vec::new();
    let mut planned: Vec<(String, PathBuf)> = Vec::new();
    let mut blocked: Vec<String> = Vec::new();
    let mut planned_outputs: Vec<(String, String)> = Vec::new();

    // Output-recursion check is per destination directory, reported once per directory.
    let mut recursion_reported: Vec<PathBuf> = Vec::new();

    // Collision maps: exact path, case-folded path, normalisation-folded path.
    let mut by_exact: HashMap<PathBuf, String> = HashMap::new();
    let mut by_case: HashMap<String, (String, PathBuf)> = HashMap::new();
    let mut by_norm: HashMap<String, (String, PathBuf)> = HashMap::new();

    let mut required_bytes: u64 = 0;

    for item in items {
        let mut item_blocked = false;

        // ---- naming ------------------------------------------------------------------
        let template_result = Template::parse(&item.template);
        let rendered = match &template_result {
            Ok(t) => t.render_checked(&item.name),
            Err(e) => Err(e.clone()),
        };
        let file_name = match rendered {
            Ok(n) => n,
            Err(e) => {
                issues.push(issue(
                    &item.item_id,
                    PreflightSeverity::Error,
                    "naming_invalid",
                    e.to_string(),
                    None,
                ));
                blocked.push(item.item_id.clone());
                continue;
            }
        };
        let dest = item.dest_dir.join(&file_name);
        let dest_display = display_path(&dest);
        planned_outputs.push((item.item_id.clone(), dest_display.clone()));

        // ---- name-shape checks (belt and braces: render_checked already covers these,
        //      but a caller may hand us a name it built itself) --------------------------
        if is_reserved_name(&file_name) {
            issues.push(issue(
                &item.item_id,
                PreflightSeverity::Error,
                "reserved_name",
                format!("\"{file_name}\" is a reserved Windows device name"),
                Some(dest_display.clone()),
            ));
            item_blocked = true;
        }
        if has_trailing_dot_or_space(&file_name) {
            issues.push(issue(
                &item.item_id,
                PreflightSeverity::Error,
                "trailing_dot_or_space",
                "A file name may not end with a dot or a space".to_string(),
                Some(dest_display.clone()),
            ));
            item_blocked = true;
        }
        if file_name.chars().count() > MAX_COMPONENT_LEN {
            issues.push(issue(
                &item.item_id,
                PreflightSeverity::Error,
                "name_too_long",
                format!(
                    "The file name is {} characters; the limit is {MAX_COMPONENT_LEN}",
                    file_name.chars().count()
                ),
                Some(dest_display.clone()),
            ));
            item_blocked = true;
        }

        // ---- long paths ---------------------------------------------------------------
        let raw_len = display_path(&dest).chars().count();
        if raw_len > LEGACY_MAX_PATH {
            if cfg!(windows) {
                issues.push(issue(
                    &item.item_id,
                    PreflightSeverity::Info,
                    "path_too_long",
                    format!(
                        "The path is {raw_len} characters. It will be written through the \
                         extended-length (\\\\?\\) form; some other programs cannot open it."
                    ),
                    Some(dest_display.clone()),
                ));
            } else {
                issues.push(issue(
                    &item.item_id,
                    PreflightSeverity::Info,
                    "path_too_long",
                    format!("The path is {raw_len} characters and may not be portable to Windows."),
                    Some(dest_display.clone()),
                ));
            }
        }

        // ---- Unicode ------------------------------------------------------------------
        if has_normalization_hazard(&file_name) {
            issues.push(issue(
                &item.item_id,
                PreflightSeverity::Info,
                "unicode_non_ascii_name",
                format!(
                    "\"{file_name}\" contains non-ASCII characters; macOS stores names in a \
                     normalised form, so the name may come back looking different."
                ),
                Some(dest_display.clone()),
            ));
        }

        // ---- source == destination ----------------------------------------------------
        if paths_equal(&item.source, &dest) {
            issues.push(issue(
                &item.item_id,
                PreflightSeverity::Error,
                "source_is_destination",
                format!(
                    "The output would replace its own source \"{}\"",
                    display_path(&item.source)
                ),
                Some(dest_display.clone()),
            ));
            item_blocked = true;
        }

        // ---- output recursion ---------------------------------------------------------
        if opts.recursive_scan {
            if let Some(root) = opts
                .scan_roots
                .iter()
                .find(|r| item.dest_dir.starts_with(r))
            {
                // Every affected item is blocked, but the explanation is only reported
                // once per output directory so the report stays readable.
                if !recursion_reported.contains(&item.dest_dir) {
                    recursion_reported.push(item.dest_dir.clone());
                    issues.push(issue(
                        &item.item_id,
                        PreflightSeverity::Error,
                        "output_inside_scan_root",
                        format!(
                            "The output folder \"{}\" is inside the scanned folder \"{}\", so a \
                             recursive scan would pick up its own output.",
                            display_path(&item.dest_dir),
                            display_path(root)
                        ),
                        Some(dest_display.clone()),
                    ));
                }
                item_blocked = true;
            }
        }

        // ---- duplicate planned names --------------------------------------------------
        if let Some(other) = by_exact.get(&dest) {
            issues.push(issue(
                &item.item_id,
                PreflightSeverity::Error,
                "duplicate_planned_name",
                format!(
                    "This item and item {other} both plan to write \"{dest_display}\". Add \
                     {{counter:4}} or {{index}} to the naming template."
                ),
                Some(dest_display.clone()),
            ));
            item_blocked = true;
        } else {
            by_exact.insert(dest.clone(), item.item_id.clone());
        }

        let ck = format!(
            "{}\u{0}{}",
            collision_key(&display_path(&item.dest_dir)),
            collision_key(&file_name)
        );
        match by_case.get(&ck) {
            Some((other, other_path)) if *other_path != dest => {
                issues.push(issue(
                    &item.item_id,
                    PreflightSeverity::Error,
                    "case_insensitive_collision",
                    format!(
                        "\"{dest_display}\" differs only by letter case from the output planned \
                         for item {other}; on this file system they are the same file."
                    ),
                    Some(dest_display.clone()),
                ));
                item_blocked = true;
            }
            _ => {
                by_case.insert(ck, (item.item_id.clone(), dest.clone()));
            }
        }

        let nk = format!(
            "{}\u{0}{}",
            normalization_key(&display_path(&item.dest_dir)),
            normalization_key(&file_name)
        );
        match by_norm.get(&nk) {
            Some((other, other_path)) if *other_path != dest => {
                issues.push(issue(
                    &item.item_id,
                    PreflightSeverity::Warning,
                    "unicode_normalization_collision",
                    format!(
                        "\"{dest_display}\" may be the same file as the output planned for item \
                         {other} on a file system that normalises Unicode names."
                    ),
                    Some(dest_display.clone()),
                ));
            }
            _ => {
                by_norm.insert(nk, (item.item_id.clone(), dest.clone()));
            }
        }

        // ---- existing-file collisions -------------------------------------------------
        if dest.exists() {
            match opts.collision {
                CollisionPolicy::Skip => issues.push(issue(
                    &item.item_id,
                    PreflightSeverity::Warning,
                    "collision_skip",
                    format!("\"{dest_display}\" already exists; this item will be skipped."),
                    Some(dest_display.clone()),
                )),
                CollisionPolicy::Rename => issues.push(issue(
                    &item.item_id,
                    PreflightSeverity::Info,
                    "collision_rename",
                    format!(
                        "\"{dest_display}\" already exists; the output will be written as \"{}\".",
                        display_path(&crate::next_free_rename(&dest))
                    ),
                    Some(dest_display.clone()),
                )),
                CollisionPolicy::Overwrite => {
                    overwrites.push(dest_display.clone());
                    issues.push(issue(
                        &item.item_id,
                        PreflightSeverity::Warning,
                        "collision_overwrite",
                        format!("\"{dest_display}\" already exists and will be replaced."),
                        Some(dest_display.clone()),
                    ));
                }
                CollisionPolicy::Backup => issues.push(issue(
                    &item.item_id,
                    PreflightSeverity::Info,
                    "collision_backup",
                    format!(
                        "\"{dest_display}\" already exists; it will be moved to \"{}\" first.",
                        display_path(&crate::next_free_backup(&dest))
                    ),
                    Some(dest_display.clone()),
                )),
            }
        }

        required_bytes = required_bytes.saturating_add(item.estimated_bytes);

        if item_blocked {
            blocked.push(item.item_id.clone());
        } else {
            planned.push((item.item_id.clone(), dest));
        }
    }

    // ---- disk space -------------------------------------------------------------------
    let dest_volume_probe = items.first().map(|i| i.dest_dir.clone());
    let (available_bytes, volume) = match opts.available_bytes_override {
        Some(v) => (Some(v), Some("(supplied by caller)".to_string())),
        None => match dest_volume_probe.as_deref().and_then(available_space) {
            Some((free, vol)) => (Some(free), Some(vol)),
            None => (None, None),
        },
    };
    let disk = DiskSpaceEstimate {
        required_bytes,
        available_bytes,
        volume,
        basis: "sum of per-item estimates supplied by the caller (source sizes unless a \
                preview measured the real output); the true total is only known after encoding"
            .to_string(),
    };
    match available_bytes {
        Some(free) if required_bytes > free => {
            let id = items.first().map(|i| i.item_id.clone()).unwrap_or_default();
            issues.push(issue(
                &id,
                PreflightSeverity::Error,
                "disk_space_low",
                format!(
                    "The batch is estimated at {} but only {} is free on {}.",
                    human_bytes(required_bytes),
                    human_bytes(free),
                    disk.volume.as_deref().unwrap_or("the destination volume")
                ),
                None,
            ));
        }
        None if !items.is_empty() => {
            let id = items[0].item_id.clone();
            issues.push(issue(
                &id,
                PreflightSeverity::Info,
                "disk_space_unknown",
                "Free space on the destination could not be determined.".to_string(),
                None,
            ));
        }
        _ => {}
    }

    overwrites.sort();
    overwrites.dedup();

    PreflightOutcome {
        report: PreflightReport {
            issues,
            overwrites,
            planned_outputs,
        },
        planned,
        blocked,
        disk,
    }
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if crate::case_insensitive_filesystem() {
        return a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase();
    }
    false
}

/// Round bytes to a short human string. Binary units, matching Windows Explorer.
pub fn human_bytes(b: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i + 1 < UNITS.len() {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Local;

    fn ctx(stem: &str, ext: &str) -> NameContext {
        NameContext {
            source_stem: stem.into(),
            source_parent: "src".into(),
            ext: ext.into(),
            format: "jpeg".into(),
            index: 0,
            width: 100,
            height: 100,
            quality: "82".into(),
            counter: 1,
            now: Local::now(),
        }
    }

    struct Env {
        _dir: tempfile::TempDir,
        src_dir: PathBuf,
        out_dir: PathBuf,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        let out_dir = dir.path().join("out");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&out_dir).unwrap();
        Env {
            _dir: dir,
            src_dir,
            out_dir,
        }
    }

    fn item(e: &Env, id: &str, stem: &str, template: &str) -> PlannedItem {
        let source = e.src_dir.join(format!("{stem}.png"));
        std::fs::write(&source, b"src").unwrap();
        PlannedItem {
            item_id: id.into(),
            source,
            dest_dir: e.out_dir.clone(),
            name: ctx(stem, "jpg"),
            template: template.into(),
            estimated_bytes: 1000,
        }
    }

    /// An item whose output is named `stem`. Older Windows versions cannot create a source file
    /// with a reserved name, so only the name being planned carries it.
    fn item_planned_as(e: &Env, stem: &str) -> PlannedItem {
        let mut planned = item(e, "1", "source", "{name}.{ext}");
        planned.name.source_stem = stem.into();
        planned
    }

    fn codes(o: &PreflightOutcome) -> Vec<&str> {
        o.report.issues.iter().map(|i| i.code.as_str()).collect()
    }

    fn opts() -> PreflightOptions {
        PreflightOptions {
            available_bytes_override: Some(u64::MAX / 2),
            ..Default::default()
        }
    }

    #[test]
    fn clean_batch_has_no_blocking_issues() {
        let e = env();
        let items = vec![
            item(&e, "1", "a", "{name}.{ext}"),
            item(&e, "2", "b", "{name}.{ext}"),
        ];
        let o = preflight(&items, &opts());
        assert!(o.blocked.is_empty(), "{:?}", o.report.issues);
        assert_eq!(o.planned.len(), 2);
        assert_eq!(o.report.planned_outputs.len(), 2);
        assert_eq!(o.disk.required_bytes, 2000);
    }

    #[test]
    fn duplicate_planned_names_block() {
        let e = env();
        let items = vec![
            item(&e, "1", "a", "out.{ext}"),
            item(&e, "2", "b", "out.{ext}"),
        ];
        let o = preflight(&items, &opts());
        assert!(codes(&o).contains(&"duplicate_planned_name"));
        assert_eq!(o.blocked, vec!["2"]);
        assert_eq!(o.planned.len(), 1);
    }

    #[test]
    fn case_insensitive_collision_detected_on_case_folding_filesystems() {
        let e = env();
        let mut a = item(&e, "1", "a", "{name}.{ext}");
        a.name.source_stem = "Photo".into();
        let mut b = item(&e, "2", "b", "{name}.{ext}");
        b.name.source_stem = "photo".into();
        let o = preflight(&[a, b], &opts());
        if crate::case_insensitive_filesystem() {
            assert!(codes(&o).contains(&"case_insensitive_collision"));
            assert_eq!(o.blocked, vec!["2"]);
        } else {
            assert!(o.blocked.is_empty());
        }
    }

    #[test]
    fn reserved_name_blocks() {
        let e = env();
        let items = vec![item_planned_as(&e, "nul")];
        let o = preflight(&items, &opts());
        assert!(codes(&o).contains(&"naming_invalid"));
        assert_eq!(o.blocked, vec!["1"]);
        assert!(o.planned.is_empty());
    }

    #[test]
    fn all_reserved_device_names_block() {
        let e = env();
        for name in crate::RESERVED_DEVICE_NAMES {
            let items = vec![item_planned_as(&e, &name.to_lowercase())];
            let o = preflight(&items, &opts());
            assert_eq!(o.blocked, vec!["1"], "{name} was not blocked");
        }
    }

    #[test]
    fn source_equal_to_destination_blocks() {
        let e = env();
        let mut it = item(&e, "1", "a", "{name}.png");
        it.dest_dir = e.src_dir.clone();
        let o = preflight(&[it], &opts());
        assert!(codes(&o).contains(&"source_is_destination"));
        assert_eq!(o.blocked, vec!["1"]);
    }

    #[test]
    fn collision_policies_produce_the_right_issue_and_overwrite_list() {
        let e = env();
        std::fs::write(e.out_dir.join("a.jpg"), b"existing").unwrap();

        for (policy, code, blocks) in [
            (CollisionPolicy::Skip, "collision_skip", false),
            (CollisionPolicy::Rename, "collision_rename", false),
            (CollisionPolicy::Overwrite, "collision_overwrite", false),
            (CollisionPolicy::Backup, "collision_backup", false),
        ] {
            let o = preflight(
                &[item(&e, "1", "a", "{name}.{ext}")],
                &PreflightOptions {
                    collision: policy,
                    ..opts()
                },
            );
            assert!(codes(&o).contains(&code), "{policy:?} -> {:?}", codes(&o));
            assert_eq!(o.blocked.is_empty(), !blocks);
            if policy == CollisionPolicy::Overwrite {
                assert_eq!(o.report.overwrites.len(), 1);
            } else {
                assert!(o.report.overwrites.is_empty());
            }
        }
    }

    #[test]
    fn output_inside_a_recursive_scan_root_blocks() {
        let e = env();
        let nested = e.src_dir.join("compressed");
        std::fs::create_dir_all(&nested).unwrap();
        let mut it = item(&e, "1", "a", "{name}.{ext}");
        it.dest_dir = nested;
        let o = preflight(
            &[it],
            &PreflightOptions {
                scan_roots: vec![e.src_dir.clone()],
                recursive_scan: true,
                ..opts()
            },
        );
        assert!(codes(&o).contains(&"output_inside_scan_root"));
        assert_eq!(o.blocked, vec!["1"]);
    }

    #[test]
    fn output_inside_a_non_recursive_scan_root_is_allowed() {
        let e = env();
        let nested = e.src_dir.join("compressed");
        std::fs::create_dir_all(&nested).unwrap();
        let mut it = item(&e, "1", "a", "{name}.{ext}");
        it.dest_dir = nested;
        let o = preflight(
            &[it],
            &PreflightOptions {
                scan_roots: vec![e.src_dir.clone()],
                recursive_scan: false,
                ..opts()
            },
        );
        assert!(o.blocked.is_empty(), "{:?}", o.report.issues);
    }

    #[test]
    fn unicode_normalization_collision_warns_but_does_not_block() {
        let e = env();
        let mut a = item(&e, "1", "a", "{name}.{ext}");
        a.name.source_stem = "cafe\u{0301}".into(); // e + combining acute
        let mut b = item(&e, "2", "b", "{name}.{ext}");
        b.name.source_stem = "cafe".into();
        let o = preflight(&[a, b], &opts());
        assert!(codes(&o).contains(&"unicode_normalization_collision"));
        assert!(codes(&o).contains(&"unicode_non_ascii_name"));
        assert!(o.blocked.is_empty());
    }

    #[test]
    fn disk_space_shortfall_is_an_error() {
        let e = env();
        let o = preflight(
            &[item(&e, "1", "a", "{name}.{ext}")],
            &PreflightOptions {
                available_bytes_override: Some(10),
                ..Default::default()
            },
        );
        assert!(codes(&o).contains(&"disk_space_low"));
        assert_eq!(o.disk.available_bytes, Some(10));
        assert_eq!(o.disk.required_bytes, 1000);
    }

    #[test]
    fn real_volume_probe_answers_for_a_temp_directory() {
        let e = env();
        let probed = available_space(&e.out_dir);
        // On the supported platforms the temp directory is on an enumerated volume; if a
        // CI image hides it, preflight must say so rather than invent a number.
        let o = preflight(&[item(&e, "1", "a", "{name}.{ext}")], &Default::default());
        match probed {
            Some((free, _)) => {
                // Two probes a few microseconds apart on a live volume legitimately differ
                // (other processes write between them); require agreement within 1 GiB, not
                // byte equality.
                let reported = o
                    .disk
                    .available_bytes
                    .expect("probe answered, preflight must too");
                let delta = reported.abs_diff(free);
                assert!(delta < 1 << 30, "probes disagree by {delta} bytes");
                assert!(!codes(&o).contains(&"disk_space_unknown"));
            }
            None => {
                assert_eq!(o.disk.available_bytes, None);
                assert!(codes(&o).contains(&"disk_space_unknown"));
            }
        }
    }

    #[test]
    fn human_bytes_formats() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.0 KiB");
        assert_eq!(human_bytes(1024 * 1024 * 3 / 2), "1.5 MiB");
    }
}
