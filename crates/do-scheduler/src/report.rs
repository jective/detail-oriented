//! Batch reports in JSON and CSV.
//!
//! ## CSV safety
//!
//! Almost every text column in this report is user-controlled: file names, error messages,
//! engine strings that quote a codec's own output. A cell beginning with `=`, `+`, `-`,
//! `@`, a tab or a carriage return is interpreted as a formula by Excel, LibreOffice and
//! Google Sheets, which turns a file called `=cmd|'/c calc'!A1.png` into remote code
//! execution on the machine of whoever opens the report. Every **text** cell is therefore
//! prefixed with a single quote when it starts with one of those characters, and quoted per
//! RFC 4180 when it contains a quote, a comma or a newline.
//!
//! Numeric cells are written by this code, not by the user, and are **not** prefixed:
//! savings are legitimately negative and `-0.42` must stay a number a spreadsheet can sum.
//! That distinction is the whole reason [`csv_text`] and [`csv_number`] are separate
//! functions rather than one "escape everything" helper.

use do_types::error::{DoError, DoResult};
use do_types::job::{ItemResult, JobStatus, Stage, Verification};
use do_types::queue::ReportFormat;

/// Characters that make a spreadsheet treat a cell as a formula.
pub const FORMULA_LEADERS: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// Escape a **user-controlled text** cell: formula guard, then RFC 4180 quoting.
pub fn csv_text(s: &str) -> String {
    let guarded = match s.chars().next() {
        Some(c) if FORMULA_LEADERS.contains(&c) => format!("'{s}"),
        _ => s.to_string(),
    };
    quote_if_needed(&guarded)
}

/// Write a number this code produced. No formula guard: a leading `-` is a minus sign.
pub fn csv_number<T: std::fmt::Display>(v: T) -> String {
    quote_if_needed(&v.to_string())
}

fn quote_if_needed(s: &str) -> String {
    if s.contains('"') || s.contains(',') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Column headers, in order.
pub const CSV_HEADERS: [&str; 15] = [
    "item_id",
    "stage",
    "source_path",
    "output_path",
    "source_bytes",
    "output_bytes",
    "savings_ratio",
    "output_format",
    "contract",
    "verification",
    "engines",
    "changes",
    "skipped_not_smaller",
    "elapsed_ms",
    "error",
];

fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Queued => "queued",
        Stage::Inspecting => "inspecting",
        Stage::Decoding => "decoding",
        Stage::Processing => "processing",
        Stage::Encoding => "encoding",
        Stage::Verifying => "verifying",
        Stage::Writing => "writing",
        Stage::Complete => "complete",
        Stage::Canceled => "canceled",
        Stage::Failed => "failed",
        Stage::Skipped => "skipped",
    }
}

fn verification_summary(v: &Verification) -> String {
    match v {
        Verification::Reopened { decoder } => format!("reopened by {decoder:?}"),
        Verification::ByteIdentity { digest } => format!("byte identity {digest}"),
        Verification::JpegReconstruction {
            matched,
            source_digest,
            ..
        } => format!(
            "JPEG reconstruction {} (source {source_digest})",
            if *matched { "matched" } else { "DID NOT match" }
        ),
        Verification::SampleExact {
            decoder,
            samples_compared,
            mismatches,
            max_abs_diff,
        } => format!(
            "sample-exact via {decoder:?}: {samples_compared} samples, {mismatches} mismatches, max diff {max_abs_diff}"
        ),
        Verification::NotVerified { reason } => format!("not verified: {reason}"),
    }
}

fn engines_summary(engines: &[(do_types::EngineId, String)]) -> String {
    engines
        .iter()
        .map(|(id, v)| format!("{id:?} {v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn changes_summary(c: &do_types::settings::ChangeSummary) -> String {
    c.entries
        .iter()
        .map(|e| format!("{:?}: {}", e.category, e.summary))
        .collect::<Vec<_>>()
        .join("; ")
}

/// One CSV row for an item result.
pub fn csv_row(r: &ItemResult) -> String {
    let cells = [
        csv_text(&r.item_id),
        csv_text(stage_name(r.stage)),
        csv_text(&r.source_path),
        csv_text(r.output_path.as_deref().unwrap_or("")),
        csv_number(r.source_bytes),
        r.output_bytes.map(csv_number).unwrap_or_default(),
        r.savings
            .map(|s| csv_number(format!("{s:.6}")))
            .unwrap_or_default(),
        csv_text(r.output_format.display_name()),
        csv_text(&format!("{:?}", r.contract)),
        csv_text(&verification_summary(&r.verification)),
        csv_text(&engines_summary(&r.engines)),
        csv_text(&changes_summary(&r.changes)),
        csv_number(r.skipped_not_smaller),
        csv_number(r.elapsed_ms),
        csv_text(
            &r.error
                .as_ref()
                .map(|e| format!("{:?}: {}", e.code, e.message))
                .unwrap_or_default(),
        ),
    ];
    cells.join(",")
}

/// The complete CSV document, CRLF-terminated per RFC 4180.
pub fn to_csv(status: &JobStatus) -> String {
    let mut out = String::new();
    out.push_str(&CSV_HEADERS.join(","));
    out.push_str("\r\n");
    for r in &status.results {
        out.push_str(&csv_row(r));
        out.push_str("\r\n");
    }
    out
}

/// Totals block shared by both formats. Savings may legitimately be negative.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Totals {
    /// Items in the job.
    pub total: u32,
    /// Completed items.
    pub complete: u32,
    /// Failed items.
    pub failed: u32,
    /// Skipped items.
    pub skipped: u32,
    /// Cancelled items.
    pub canceled: u32,
    /// Sum of source bytes for items that produced an output.
    pub source_bytes: u64,
    /// Sum of output bytes actually written.
    pub output_bytes: u64,
    /// `1 - output/source` over the written items. Negative when outputs grew.
    pub savings_ratio: f64,
}

/// Compute the totals for a job.
pub fn totals(status: &JobStatus) -> Totals {
    let mut source_bytes = 0u64;
    let mut output_bytes = 0u64;
    for r in &status.results {
        if let Some(ob) = r.output_bytes {
            if r.stage == Stage::Complete {
                source_bytes = source_bytes.saturating_add(r.source_bytes);
                output_bytes = output_bytes.saturating_add(ob);
            }
        }
    }
    let savings_ratio = if source_bytes == 0 {
        0.0
    } else {
        1.0 - (output_bytes as f64 / source_bytes as f64)
    };
    Totals {
        total: status.total,
        complete: status.complete,
        failed: status.failed,
        skipped: status.skipped,
        canceled: status.canceled,
        source_bytes,
        output_bytes,
        savings_ratio,
    }
}

/// The JSON report document.
#[derive(Debug, Clone, serde::Serialize)]
pub struct JsonReport<'a> {
    /// Report format version.
    pub report_version: u32,
    /// Job id.
    pub job_id: &'a str,
    /// ISO-8601 time the report was written.
    pub generated_at: String,
    /// Application version.
    pub app_version: &'a str,
    /// Concurrency plan the job ran under, verbatim.
    pub scheduler: &'a str,
    /// Whether the job had finished when the report was written.
    pub finished: bool,
    /// Totals.
    pub totals: Totals,
    /// Per-item results.
    pub items: &'a [ItemResult],
}

/// Render the JSON report.
pub fn to_json(status: &JobStatus, app_version: &str, scheduler: &str) -> DoResult<String> {
    let doc = JsonReport {
        report_version: 1,
        job_id: &status.job_id,
        generated_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        app_version,
        scheduler,
        finished: status.finished,
        totals: totals(status),
        items: &status.results,
    };
    serde_json::to_string_pretty(&doc).map_err(DoError::from)
}

/// Render a report in the requested format.
pub fn render(
    status: &JobStatus,
    format: ReportFormat,
    app_version: &str,
    scheduler: &str,
) -> DoResult<String> {
    match format {
        ReportFormat::Json => to_json(status, app_version, scheduler),
        ReportFormat::Csv => Ok(to_csv(status)),
    }
}

/// Default file name for a report.
pub fn default_file_name(job_id: &str, format: ReportFormat) -> String {
    let ext = match format {
        ReportFormat::Json => "json",
        ReportFormat::Csv => "csv",
    };
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    format!("detailoriented-report-{stamp}-{job_id}.{ext}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::settings::{ChangeCategory, ChangeEntry, ChangeSummary, LossContract};
    use do_types::{EngineId, ErrorCode, Format};

    fn result(item_id: &str, source_path: &str) -> ItemResult {
        ItemResult {
            item_id: item_id.into(),
            stage: Stage::Complete,
            source_path: source_path.into(),
            output_path: Some("/out/a.jpg".into()),
            source_bytes: 1000,
            output_bytes: Some(600),
            savings: Some(0.4),
            output_format: Format::Jpeg,
            engines: vec![(EngineId::Mozjpeg, "4.1.5".into())],
            contract: LossContract::VisuallySimilarLossy,
            verification: Verification::Reopened {
                decoder: EngineId::Libvips,
            },
            changes: ChangeSummary {
                entries: vec![ChangeEntry {
                    category: ChangeCategory::Chroma,
                    summary: "4:2:0 chroma subsampling".into(),
                    lossy: true,
                }],
                effective_contract: LossContract::VisuallySimilarLossy,
                contract_notes: vec![],
            },
            error: None,
            elapsed_ms: 42,
            skipped_not_smaller: false,
            metadata_changes: Vec::new(),
        }
    }

    fn status(results: Vec<ItemResult>) -> JobStatus {
        let total = results.len() as u32;
        let complete = results
            .iter()
            .filter(|r| r.stage == Stage::Complete)
            .count() as u32;
        JobStatus {
            job_id: "job-1".into(),
            total,
            complete,
            failed: 0,
            skipped: 0,
            canceled: 0,
            active: vec![],
            last_seq: 7,
            paused: false,
            finished: true,
            results,
        }
    }

    #[test]
    fn formula_leaders_in_user_text_are_neutralised() {
        for leader in FORMULA_LEADERS {
            let name = format!("{leader}cmd|'/c calc'!A1.png");
            let cell = csv_text(&name);
            assert!(cell.starts_with('\'') || cell.starts_with("\"'"), "{cell}");
        }
        assert_eq!(csv_text("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(csv_text("@import"), "'@import");
        assert_eq!(csv_text("-1+1"), "'-1+1");
        assert_eq!(csv_text("normal.png"), "normal.png");
    }

    #[test]
    fn numbers_we_produce_are_not_prefixed_so_negative_savings_stay_numeric() {
        assert_eq!(csv_number(-0.42), "-0.42");
        assert_eq!(csv_number(0u64), "0");
        assert_eq!(csv_number(true), "true");
    }

    #[test]
    fn rfc4180_quoting_of_commas_quotes_and_newlines() {
        assert_eq!(csv_text("a,b"), "\"a,b\"");
        assert_eq!(csv_text("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_text("line1\nline2"), "\"line1\nline2\"");
        // A formula leader *and* a comma: guarded first, then quoted.
        assert_eq!(csv_text("=a,b"), "\"'=a,b\"");
    }

    #[test]
    fn csv_has_a_header_and_one_crlf_row_per_item() {
        let s = status(vec![result("i1", "/src/a.png"), result("i2", "/src/b.png")]);
        let csv = to_csv(&s);
        let lines: Vec<&str> = csv.split("\r\n").collect();
        assert_eq!(lines[0], CSV_HEADERS.join(","));
        assert_eq!(lines.len(), 4); // header + 2 rows + trailing empty
        assert_eq!(lines[3], "");
        for line in &lines[1..3] {
            assert!(line.split(',').count() >= CSV_HEADERS.len(), "{line}");
        }
    }

    #[test]
    fn a_malicious_file_name_survives_the_whole_pipeline_as_text() {
        let s = status(vec![result("i1", "=cmd|'/c calc'!A1")]);
        let csv = to_csv(&s);
        // The guard is the leading apostrophe, not the RFC 4180 quoting: this cell contains
        // no comma, double quote or newline, so it is written bare *after* the guard.
        // What matters is that no cell in the document ever *starts* with a formula leader.
        assert!(csv.contains(",'=cmd|'/c calc'!A1,"), "{csv}");
        assert!(!csv.contains(",=cmd"), "{csv}");
        for line in csv.split("\r\n").skip(1).filter(|l| !l.is_empty()) {
            for cell in line.split(',') {
                let bare = cell.trim_start_matches('"');
                if let Some(c) = bare.chars().next() {
                    assert!(!FORMULA_LEADERS.contains(&c), "unguarded cell {cell:?}");
                }
            }
        }
    }

    #[test]
    fn negative_savings_are_reported_as_negative() {
        let mut r = result("i1", "/src/a.png");
        r.output_bytes = Some(2000);
        r.savings = Some(-1.0);
        let s = status(vec![r]);
        let t = totals(&s);
        assert_eq!(t.source_bytes, 1000);
        assert_eq!(t.output_bytes, 2000);
        assert!(t.savings_ratio < 0.0, "{}", t.savings_ratio);
        assert!(to_csv(&s).contains("-1.000000"));
    }

    #[test]
    fn skipped_and_failed_items_do_not_count_towards_byte_totals() {
        let mut skipped = result("i2", "/src/b.png");
        skipped.stage = Stage::Skipped;
        skipped.skipped_not_smaller = true;
        skipped.output_bytes = Some(9_999);
        let mut failed = result("i3", "/src/c.png");
        failed.stage = Stage::Failed;
        failed.output_bytes = None;
        failed.error = Some(DoError::new(ErrorCode::MalformedInput, "truncated file"));
        let s = status(vec![result("i1", "/src/a.png"), skipped, failed]);
        let t = totals(&s);
        assert_eq!(t.source_bytes, 1000);
        assert_eq!(t.output_bytes, 600);
    }

    #[test]
    fn json_report_is_valid_and_carries_the_totals_and_provenance() {
        let s = status(vec![result("i1", "/src/a.png")]);
        let json = to_json(&s, "0.1.0", "4 workers × 3 codec threads").unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["report_version"], 1);
        assert_eq!(v["job_id"], "job-1");
        assert_eq!(v["app_version"], "0.1.0");
        assert_eq!(v["scheduler"], "4 workers × 3 codec threads");
        assert_eq!(v["totals"]["complete"], 1);
        assert_eq!(v["items"][0]["item_id"], "i1");
        assert!(v["generated_at"].as_str().unwrap().ends_with('Z'));
    }

    #[test]
    fn render_dispatches_on_the_requested_format() {
        let s = status(vec![result("i1", "/src/a.png")]);
        assert!(render(&s, ReportFormat::Csv, "0.1.0", "x")
            .unwrap()
            .starts_with("item_id,"));
        assert!(render(&s, ReportFormat::Json, "0.1.0", "x")
            .unwrap()
            .starts_with('{'));
        assert!(default_file_name("job-1", ReportFormat::Csv).ends_with("-job-1.csv"));
        assert!(default_file_name("job-1", ReportFormat::Json).ends_with("-job-1.json"));
    }

    #[test]
    fn verification_outcomes_are_described_not_dropped() {
        let cases = [
            Verification::ByteIdentity {
                digest: "abc".into(),
            },
            Verification::JpegReconstruction {
                source_digest: "s".into(),
                reconstructed_digest: "r".into(),
                matched: false,
            },
            Verification::SampleExact {
                decoder: EngineId::JxlOxide,
                samples_compared: 10,
                mismatches: 0,
                max_abs_diff: 0.0,
            },
            Verification::NotVerified {
                reason: "lossy contract".into(),
            },
        ];
        for v in cases {
            let text = verification_summary(&v);
            assert!(!text.is_empty(), "{v:?}");
        }
        assert!(verification_summary(&Verification::JpegReconstruction {
            source_digest: "s".into(),
            reconstructed_digest: "r".into(),
            matched: false,
        })
        .contains("DID NOT match"));
    }
}
