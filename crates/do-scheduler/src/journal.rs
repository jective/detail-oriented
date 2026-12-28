//! The batch journal: a SQLite database recording every job, item and result.
//!
//! Why SQLite and not a JSON file: the journal is written while a batch runs, from a
//! process that may be killed at any moment, and it is read afterwards to offer a resume.
//! A single-file transactional store with `PRAGMA journal_mode = WAL` gives that for free.
//! `rusqlite`'s `bundled` feature compiles SQLite from source, so there is no system
//! dependency to find at runtime.
//!
//! Resuming is deliberately *not* automatic. [`Journal::resumable_items`] returns the items
//! of an unfinished job together with the recorded source size, modification time and
//! digest; the caller revalidates each one and only re-runs the ones that still match.
//! Anything that changed comes back as `SourceChanged` so the user is told rather than
//! silently re-encoding a file that is no longer the file they queued.
//!
//! Nothing image-shaped is stored: paths, sizes, digests, settings JSON and results, and
//! that is all. No pixels, no metadata values.

use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::job::{ItemResult, JobStatus, Stage};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};

/// Schema version of the journal database.
pub const JOURNAL_SCHEMA_VERSION: i64 = 1;

/// Lifecycle state of a journalled job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    /// Still running (or the app stopped while it was running).
    Running,
    /// Ran to completion.
    Finished,
    /// Cancelled by the user.
    Canceled,
}

impl JobState {
    fn as_str(self) -> &'static str {
        match self {
            JobState::Running => "running",
            JobState::Finished => "finished",
            JobState::Canceled => "canceled",
        }
    }
    fn parse(s: &str) -> JobState {
        match s {
            "finished" => JobState::Finished,
            "canceled" => JobState::Canceled,
            _ => JobState::Running,
        }
    }
}

/// One item as recorded when the job started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalItem {
    /// Item id.
    pub item_id: String,
    /// Absolute source path.
    pub source_path: PathBuf,
    /// Planned destination path.
    pub dest_path: PathBuf,
    /// Planned destinations for the extra outputs of a separate-files export.
    pub extra_dests: Vec<PathBuf>,
    /// Source size at queue time.
    pub source_bytes: u64,
    /// Source modification time at queue time (unix ms).
    pub source_mtime_ms: u64,
    /// Source BLAKE3 digest at queue time.
    pub source_digest: String,
    /// Serialised `ExportSettings` for this item.
    pub settings_json: String,
    /// Serialised `ProtectionMasks` for this item.
    pub masks_json: String,
}

fn sql_err(context: &str, e: rusqlite::Error) -> DoError {
    DoError::new(
        ErrorCode::InvalidPersistedData,
        "The batch history could not be read or written",
    )
    .with_detail(format!("{context}: {e}"))
}

/// The journal database.
pub struct Journal {
    conn: Connection,
    path: PathBuf,
}

impl Journal {
    /// Open (creating and migrating if needed) the journal at `path`.
    pub fn open(path: &Path) -> DoResult<Journal> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).map_err(|e| sql_err("open journal", e))?;
        let j = Journal {
            conn,
            path: path.to_path_buf(),
        };
        j.migrate()?;
        Ok(j)
    }

    /// Open an in-memory journal (tests, and the fallback when the app-data directory is
    /// not writable — the app then loses resume, and says so).
    pub fn open_in_memory() -> DoResult<Journal> {
        let conn = Connection::open_in_memory().map_err(|e| sql_err("open in-memory", e))?;
        let j = Journal {
            conn,
            path: PathBuf::from(":memory:"),
        };
        j.migrate()?;
        Ok(j)
    }

    /// Path of the database file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn migrate(&self) -> DoResult<()> {
        // WAL keeps readers (the "recent jobs" list) from blocking the writer (a running
        // batch). It is a no-op for :memory:.
        let _: String = self
            .conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .unwrap_or_else(|_| "memory".to_string());
        self.conn
            .execute_batch(
                r#"
                PRAGMA foreign_keys = ON;
                CREATE TABLE IF NOT EXISTS meta (
                    key   TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS jobs (
                    job_id       TEXT PRIMARY KEY,
                    created_at   TEXT NOT NULL,
                    finished_at  TEXT,
                    total        INTEGER NOT NULL,
                    state        TEXT NOT NULL,
                    settings_json TEXT NOT NULL,
                    output_json  TEXT NOT NULL,
                    plan_note    TEXT NOT NULL DEFAULT ''
                );
                CREATE TABLE IF NOT EXISTS items (
                    job_id          TEXT NOT NULL,
                    item_id         TEXT NOT NULL,
                    ordinal         INTEGER NOT NULL,
                    source_path     TEXT NOT NULL,
                    dest_path       TEXT NOT NULL,
                    extra_dests_json TEXT NOT NULL DEFAULT '[]',
                    source_bytes    INTEGER NOT NULL,
                    source_mtime_ms INTEGER NOT NULL,
                    source_digest   TEXT NOT NULL,
                    settings_json   TEXT NOT NULL,
                    masks_json      TEXT NOT NULL,
                    PRIMARY KEY (job_id, item_id)
                );
                CREATE TABLE IF NOT EXISTS results (
                    job_id      TEXT NOT NULL,
                    item_id     TEXT NOT NULL,
                    stage       TEXT NOT NULL,
                    recorded_at TEXT NOT NULL,
                    result_json TEXT NOT NULL,
                    PRIMARY KEY (job_id, item_id)
                );
                CREATE INDEX IF NOT EXISTS results_by_job ON results (job_id);
                "#,
            )
            .map_err(|e| sql_err("create schema", e))?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('schema_version', ?1)",
                params![JOURNAL_SCHEMA_VERSION.to_string()],
            )
            .map_err(|e| sql_err("stamp schema version", e))?;
        Ok(())
    }

    /// Record a new job and its items in one transaction.
    pub fn begin_job(
        &mut self,
        job_id: &str,
        items: &[JournalItem],
        settings_json: &str,
        output_json: &str,
        plan_note: &str,
    ) -> DoResult<()> {
        let now = now_iso();
        let tx = self
            .conn
            .transaction()
            .map_err(|e| sql_err("begin transaction", e))?;
        tx.execute(
            "INSERT OR REPLACE INTO jobs
               (job_id, created_at, finished_at, total, state, settings_json, output_json, plan_note)
             VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7)",
            params![
                job_id,
                now,
                items.len() as i64,
                JobState::Running.as_str(),
                settings_json,
                output_json,
                plan_note
            ],
        )
        .map_err(|e| sql_err("insert job", e))?;
        for (ordinal, it) in items.iter().enumerate() {
            tx.execute(
                "INSERT OR REPLACE INTO items
                   (job_id, item_id, ordinal, source_path, dest_path, extra_dests_json,
                    source_bytes, source_mtime_ms, source_digest, settings_json, masks_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    job_id,
                    it.item_id,
                    ordinal as i64,
                    it.source_path.to_string_lossy(),
                    it.dest_path.to_string_lossy(),
                    encode_paths(&it.extra_dests),
                    it.source_bytes as i64,
                    it.source_mtime_ms as i64,
                    it.source_digest,
                    it.settings_json,
                    it.masks_json
                ],
            )
            .map_err(|e| sql_err("insert item", e))?;
        }
        tx.commit().map_err(|e| sql_err("commit job", e))?;
        Ok(())
    }

    /// Record one item's terminal result.
    pub fn record_result(&self, job_id: &str, result: &ItemResult) -> DoResult<()> {
        let json = serde_json::to_string(result).map_err(DoError::from)?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO results (job_id, item_id, stage, recorded_at, result_json)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    job_id,
                    result.item_id,
                    format!("{:?}", result.stage),
                    now_iso(),
                    json
                ],
            )
            .map_err(|e| sql_err("insert result", e))?;
        Ok(())
    }

    /// Mark a job finished or cancelled.
    pub fn finish_job(&self, job_id: &str, state: JobState) -> DoResult<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = ?2, finished_at = ?3 WHERE job_id = ?1",
                params![job_id, state.as_str(), now_iso()],
            )
            .map_err(|e| sql_err("finish job", e))?;
        Ok(())
    }

    /// Job ids, newest first.
    pub fn job_ids(&self) -> DoResult<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT job_id FROM jobs ORDER BY created_at DESC, rowid DESC")
            .map_err(|e| sql_err("prepare job list", e))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| sql_err("query job list", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("read job id", e))?);
        }
        Ok(out)
    }

    /// The recorded state of a job.
    pub fn job_state(&self, job_id: &str) -> DoResult<Option<JobState>> {
        let s: Option<String> = self
            .conn
            .query_row(
                "SELECT state FROM jobs WHERE job_id = ?1",
                params![job_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| sql_err("query job state", e))?;
        Ok(s.as_deref().map(JobState::parse))
    }

    /// Settings and output JSON recorded for a job.
    pub fn job_settings(&self, job_id: &str) -> DoResult<Option<(String, String)>> {
        self.conn
            .query_row(
                "SELECT settings_json, output_json FROM jobs WHERE job_id = ?1",
                params![job_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|e| sql_err("query job settings", e))
    }

    /// Every item recorded for a job, in submission order.
    pub fn items(&self, job_id: &str) -> DoResult<Vec<JournalItem>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT item_id, source_path, dest_path, extra_dests_json, source_bytes,
                        source_mtime_ms, source_digest, settings_json, masks_json
                 FROM items WHERE job_id = ?1 ORDER BY ordinal",
            )
            .map_err(|e| sql_err("prepare items", e))?;
        let rows = stmt
            .query_map(params![job_id], |r| {
                Ok(JournalItem {
                    item_id: r.get(0)?,
                    source_path: PathBuf::from(r.get::<_, String>(1)?),
                    dest_path: PathBuf::from(r.get::<_, String>(2)?),
                    extra_dests: decode_paths(&r.get::<_, String>(3)?),
                    source_bytes: r.get::<_, i64>(4)? as u64,
                    source_mtime_ms: r.get::<_, i64>(5)? as u64,
                    source_digest: r.get(6)?,
                    settings_json: r.get(7)?,
                    masks_json: r.get(8)?,
                })
            })
            .map_err(|e| sql_err("query items", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("read item", e))?);
        }
        Ok(out)
    }

    /// Results recorded for a job, in the order they were recorded.
    pub fn results(&self, job_id: &str) -> DoResult<Vec<ItemResult>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT result_json FROM results WHERE job_id = ?1 ORDER BY recorded_at, rowid",
            )
            .map_err(|e| sql_err("prepare results", e))?;
        let rows = stmt
            .query_map(params![job_id], |r| r.get::<_, String>(0))
            .map_err(|e| sql_err("query results", e))?;
        let mut out = Vec::new();
        for r in rows {
            let json = r.map_err(|e| sql_err("read result", e))?;
            match serde_json::from_str::<ItemResult>(&json) {
                Ok(v) => out.push(v),
                Err(e) => tracing::warn!(error = %e, "skipping an unreadable journal result"),
            }
        }
        Ok(out)
    }

    /// Items of a job that have **no** terminal result yet — the candidates for a resume.
    pub fn resumable_items(&self, job_id: &str) -> DoResult<Vec<JournalItem>> {
        let done: std::collections::HashSet<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT item_id FROM results WHERE job_id = ?1")
                .map_err(|e| sql_err("prepare done set", e))?;
            let rows = stmt
                .query_map(params![job_id], |r| r.get::<_, String>(0))
                .map_err(|e| sql_err("query done set", e))?;
            let mut set = std::collections::HashSet::new();
            for r in rows {
                set.insert(r.map_err(|e| sql_err("read done id", e))?);
            }
            set
        };
        Ok(self
            .items(job_id)?
            .into_iter()
            .filter(|i| !done.contains(&i.item_id))
            .collect())
    }

    /// Rebuild a [`JobStatus`] snapshot from what was persisted.
    ///
    /// `last_seq` is 0: sequence numbers live for the lifetime of a running job and are not
    /// journalled, so a snapshot read back from disk says so rather than inventing one.
    pub fn job_status(&self, job_id: &str) -> DoResult<JobStatus> {
        let (total, state): (i64, String) = self
            .conn
            .query_row(
                "SELECT total, state FROM jobs WHERE job_id = ?1",
                params![job_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| sql_err("query job", e))?
            .ok_or_else(|| {
                DoError::new(
                    ErrorCode::InvalidPersistedData,
                    "That batch is not in the history",
                )
                .with_detail(format!("unknown job_id {job_id}"))
            })?;
        let results = self.results(job_id)?;
        let mut complete = 0;
        let mut failed = 0;
        let mut skipped = 0;
        let mut canceled = 0;
        for r in &results {
            match r.stage {
                Stage::Complete => complete += 1,
                Stage::Failed => failed += 1,
                Stage::Skipped => skipped += 1,
                Stage::Canceled => canceled += 1,
                _ => {}
            }
        }
        Ok(JobStatus {
            job_id: job_id.to_string(),
            total: total as u32,
            complete,
            failed,
            skipped,
            canceled,
            active: Vec::new(),
            last_seq: 0,
            paused: false,
            finished: JobState::parse(&state) != JobState::Running,
            results,
        })
    }

    /// Delete jobs older than `keep` most recent ones (bounded local history).
    pub fn prune(&self, keep: usize) -> DoResult<usize> {
        let ids = self.job_ids()?;
        if ids.len() <= keep {
            return Ok(0);
        }
        let mut removed = 0;
        for id in ids.into_iter().skip(keep) {
            self.conn
                .execute("DELETE FROM results WHERE job_id = ?1", params![id])
                .map_err(|e| sql_err("prune results", e))?;
            self.conn
                .execute("DELETE FROM items WHERE job_id = ?1", params![id])
                .map_err(|e| sql_err("prune items", e))?;
            self.conn
                .execute("DELETE FROM jobs WHERE job_id = ?1", params![id])
                .map_err(|e| sql_err("prune job", e))?;
            removed += 1;
        }
        Ok(removed)
    }
}

/// Extra destinations are stored as a JSON array of strings in one column.
fn encode_paths(paths: &[PathBuf]) -> String {
    let v: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    serde_json::to_string(&v).unwrap_or_else(|_| "[]".into())
}

fn decode_paths(json: &str) -> Vec<PathBuf> {
    serde_json::from_str::<Vec<String>>(json)
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::job::Verification;
    use do_types::settings::{ChangeSummary, LossContract};
    use do_types::Format;

    fn item(id: &str, bytes: u64) -> JournalItem {
        JournalItem {
            item_id: id.into(),
            source_path: PathBuf::from(format!("/src/{id}.png")),
            dest_path: PathBuf::from(format!("/out/{id}.jpg")),
            extra_dests: vec![],
            source_bytes: bytes,
            source_mtime_ms: 1_700_000_000_000,
            source_digest: format!("{id}-digest"),
            settings_json: "{}".into(),
            masks_json: "{}".into(),
        }
    }

    fn result(id: &str, stage: Stage) -> ItemResult {
        ItemResult {
            item_id: id.into(),
            stage,
            source_path: format!("/src/{id}.png"),
            output_path: Some(format!("/out/{id}.jpg")),
            source_bytes: 1000,
            output_bytes: Some(400),
            savings: Some(0.6),
            output_format: Format::Jpeg,
            engines: vec![],
            contract: LossContract::VisuallySimilarLossy,
            verification: Verification::NotVerified {
                reason: "lossy".into(),
            },
            changes: ChangeSummary::default(),
            error: None,
            elapsed_ms: 12,
            skipped_not_smaller: false,
            metadata_changes: Vec::new(),
        }
    }

    #[test]
    fn a_job_round_trips_through_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        let mut j = Journal::open(&path).unwrap();
        let items = vec![item("a", 10), item("b", 20), item("c", 30)];
        j.begin_job("job-1", &items, "{\"s\":1}", "{\"o\":2}", "2×3")
            .unwrap();

        assert_eq!(j.job_ids().unwrap(), vec!["job-1"]);
        assert_eq!(j.job_state("job-1").unwrap(), Some(JobState::Running));
        assert_eq!(j.items("job-1").unwrap(), items);
        assert_eq!(
            j.job_settings("job-1").unwrap(),
            Some(("{\"s\":1}".into(), "{\"o\":2}".into()))
        );

        j.record_result("job-1", &result("a", Stage::Complete))
            .unwrap();
        j.record_result("job-1", &result("b", Stage::Failed))
            .unwrap();
        let status = j.job_status("job-1").unwrap();
        assert_eq!(status.total, 3);
        assert_eq!(status.complete, 1);
        assert_eq!(status.failed, 1);
        assert!(!status.finished);

        j.finish_job("job-1", JobState::Finished).unwrap();
        assert!(j.job_status("job-1").unwrap().finished);

        // …and it survives a reopen, which is the whole point.
        drop(j);
        let j2 = Journal::open(&path).unwrap();
        assert_eq!(j2.job_status("job-1").unwrap().complete, 1);
        assert_eq!(j2.items("job-1").unwrap().len(), 3);
    }

    #[test]
    fn resumable_items_exclude_everything_already_finished() {
        let mut j = Journal::open_in_memory().unwrap();
        let items = vec![item("a", 10), item("b", 20), item("c", 30)];
        j.begin_job("j", &items, "{}", "{}", "").unwrap();
        j.record_result("j", &result("a", Stage::Complete)).unwrap();
        j.record_result("j", &result("c", Stage::Skipped)).unwrap();
        let left = j.resumable_items("j").unwrap();
        assert_eq!(
            left.iter().map(|i| i.item_id.as_str()).collect::<Vec<_>>(),
            vec!["b"]
        );
    }

    #[test]
    fn recording_the_same_item_twice_replaces_it() {
        let mut j = Journal::open_in_memory().unwrap();
        j.begin_job("j", &[item("a", 1)], "{}", "{}", "").unwrap();
        j.record_result("j", &result("a", Stage::Failed)).unwrap();
        j.record_result("j", &result("a", Stage::Complete)).unwrap();
        let s = j.job_status("j").unwrap();
        assert_eq!(s.results.len(), 1);
        assert_eq!(s.complete, 1);
        assert_eq!(s.failed, 0);
    }

    #[test]
    fn an_unknown_job_is_an_error_not_an_empty_snapshot() {
        let j = Journal::open_in_memory().unwrap();
        let e = j.job_status("nope").unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidPersistedData);
        assert!(j.job_state("nope").unwrap().is_none());
        assert!(j.items("nope").unwrap().is_empty());
    }

    #[test]
    fn pruning_keeps_the_most_recent_jobs() {
        let mut j = Journal::open_in_memory().unwrap();
        for i in 0..5 {
            let id = format!("job-{i}");
            j.begin_job(&id, &[item("a", 1)], "{}", "{}", "").unwrap();
            // created_at has millisecond resolution; nudge the clock so ordering is stable.
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        assert_eq!(j.job_ids().unwrap().len(), 5);
        assert_eq!(j.prune(2).unwrap(), 3);
        let left = j.job_ids().unwrap();
        assert_eq!(left, vec!["job-4", "job-3"]);
        assert_eq!(j.prune(2).unwrap(), 0);
    }

    #[test]
    fn an_unreadable_result_row_is_skipped_rather_than_failing_the_whole_read() {
        let mut j = Journal::open_in_memory().unwrap();
        j.begin_job("j", &[item("a", 1)], "{}", "{}", "").unwrap();
        j.record_result("j", &result("a", Stage::Complete)).unwrap();
        j.conn
            .execute(
                "INSERT INTO results (job_id, item_id, stage, recorded_at, result_json)
                 VALUES ('j', 'b', 'Complete', '2026-01-01T00:00:00Z', 'not json')",
                [],
            )
            .unwrap();
        let results = j.results("j").unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].item_id, "a");
    }
}
