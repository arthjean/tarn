use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::output::{Outcome, TarnError};

const USER_VERSION: i32 = 1;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
pub const IDEMPOTENCY_WINDOW_SECS: i64 = 600;
const UNFINISHED_SPOOL_RECORD_GRACE_SECS: i64 = 3600;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS build_dirs (
    id TEXT PRIMARY KEY,
    last_compilation INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS workspace_roots (
    build_dir TEXT NOT NULL,
    root TEXT NOT NULL,
    last_seen INTEGER NOT NULL,
    PRIMARY KEY (build_dir, root)
);
CREATE TABLE IF NOT EXISTS units (
    build_dir TEXT NOT NULL,
    unit TEXT NOT NULL,
    last_referenced INTEGER NOT NULL,
    evidence TEXT NOT NULL,
    last_compiled INTEGER,
    PRIMARY KEY (build_dir, unit)
);
CREATE TABLE IF NOT EXISTS idempotency (
    method TEXT NOT NULL,
    key TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    response TEXT NOT NULL,
    PRIMARY KEY (method, key)
);
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

const UPSERT_UNIT: &str = "
INSERT INTO units (build_dir, unit, last_referenced, evidence, last_compiled)
VALUES (?1, ?2, ?3, ?4, ?5)
ON CONFLICT (build_dir, unit) DO UPDATE SET
    evidence = CASE WHEN excluded.last_referenced > units.last_referenced
        THEN excluded.evidence ELSE units.evidence END,
    last_referenced = max(units.last_referenced, excluded.last_referenced),
    last_compiled = coalesce(excluded.last_compiled, units.last_compiled)
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence {
    Compilation,
    Arguments,
    Fingerprint,
}

impl Evidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Evidence::Compilation => "compilation",
            Evidence::Arguments => "arguments",
            Evidence::Fingerprint => "fingerprint",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Compilation {
    pub build_dir: String,
    pub own_unit: String,
    pub named_units: Vec<(String, String)>,
    pub workspace_root: Option<String>,
    pub at: i64,
}

#[derive(Debug, Clone, Default)]
pub struct BuildDirRow {
    pub last_compilation: Option<i64>,
    pub roots: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct UnitRow {
    pub last_referenced: i64,
    pub evidence: String,
}

impl From<rusqlite::Error> for TarnError {
    fn from(err: rusqlite::Error) -> Self {
        TarnError::new("index_error", err.to_string())
    }
}

pub fn path(root: &Path) -> PathBuf {
    root.join("index.sqlite")
}

pub fn spool_dir(root: &Path) -> PathBuf {
    root.join("spool")
}

pub fn errors_log(root: &Path) -> PathBuf {
    root.join("errors.log")
}

pub fn log_error(root: &Path, message: &str) {
    let line = format!("{} {}\n", crate::time::now(), message.replace('\n', " "));
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(errors_log(root))
    {
        let _ = f.write_all(line.as_bytes());
    }
}

pub fn errors_total(root: &Path) -> u64 {
    std::fs::read(errors_log(root))
        .map(|bytes| bytes.iter().filter(|&&b| b == b'\n').count() as u64)
        .unwrap_or(0)
}

pub struct Index {
    conn: Connection,
}

impl Index {
    pub fn open(root: &Path) -> Result<Self, TarnError> {
        std::fs::create_dir_all(root)?;
        let conn = Connection::open(path(root))?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        conn.execute_batch("PRAGMA synchronous = NORMAL")?;
        let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < USER_VERSION {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {SCHEMA} PRAGMA user_version = {USER_VERSION}; COMMIT;"
            ))?;
        }
        let mut index = Index { conn };
        if let Err(e) = index.ingest_spool(root) {
            log_error(root, &format!("spool: {e}"));
        }
        Ok(index)
    }

    fn ingest_spool(&mut self, root: &Path) -> Result<(), TarnError> {
        let Ok(entries) = std::fs::read_dir(spool_dir(root)) else {
            return Ok(());
        };
        let now = crate::time::now();
        let mut consumed = Vec::new();
        let mut compilations = Vec::new();
        for entry in entries.flatten() {
            let file = entry.path();
            if file.extension().is_none_or(|e| e != "rec") {
                continue;
            }
            let Ok(bytes) = std::fs::read(&file) else {
                continue;
            };
            if bytes.last() != Some(&b'\n') {
                let written = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .map(crate::time::unix)
                    .unwrap_or(now);
                if now - written > UNFINISHED_SPOOL_RECORD_GRACE_SECS {
                    if !bytes.is_empty() {
                        log_error(
                            root,
                            &format!("spool: unfinished record {} dropped", file.display()),
                        );
                    }
                    consumed.push(file);
                }
                continue;
            }
            match serde_json::from_slice::<Compilation>(&bytes) {
                Ok(c) => compilations.push(c),
                Err(e) => log_error(
                    root,
                    &format!("spool: unreadable record {} dropped: {e}", file.display()),
                ),
            }
            consumed.push(file);
        }
        if !compilations.is_empty() {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            for c in &compilations {
                apply(&tx, c)?;
            }
            tx.commit()?;
        }
        for file in consumed {
            let _ = std::fs::remove_file(file);
        }
        Ok(())
    }

    pub fn note_fingerprints(&mut self, seen: &[(String, String, i64)]) -> Result<(), TarnError> {
        if seen.is_empty() {
            return Ok(());
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut upsert = tx.prepare_cached(UPSERT_UNIT)?;
            for (build_dir, unit, at) in seen {
                upsert.execute(params![
                    build_dir,
                    unit,
                    at,
                    Evidence::Fingerprint.as_str(),
                    Option::<i64>::None
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn build_dirs(&self) -> Result<BTreeMap<String, BuildDirRow>, TarnError> {
        let mut out: BTreeMap<String, BuildDirRow> = BTreeMap::new();
        let mut stmt = self
            .conn
            .prepare("SELECT id, last_compilation FROM build_dirs")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (id, last) = row?;
            out.entry(id).or_default().last_compilation = Some(last);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT build_dir, root FROM workspace_roots ORDER BY root")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (id, root) = row?;
            out.entry(id).or_default().roots.push(root);
        }
        Ok(out)
    }

    pub fn units(&self, build_dir: &str) -> Result<HashMap<String, UnitRow>, TarnError> {
        let mut stmt = self
            .conn
            .prepare("SELECT unit, last_referenced, evidence FROM units WHERE build_dir = ?1")?;
        let rows = stmt.query_map([build_dir], |r| {
            Ok((
                r.get::<_, String>(0)?,
                UnitRow {
                    last_referenced: r.get(1)?,
                    evidence: r.get(2)?,
                },
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (unit, data) = row?;
            out.insert(unit, data);
        }
        Ok(out)
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>, TarnError> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn idempotent(
        &mut self,
        method: &str,
        key: &str,
        run: impl FnOnce() -> Result<Outcome, TarnError>,
    ) -> Result<Outcome, TarnError> {
        let now = crate::time::now();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM idempotency WHERE created_at < ?1",
            [now - IDEMPOTENCY_WINDOW_SECS],
        )?;
        let stored: Option<String> = tx
            .query_row(
                "SELECT response FROM idempotency WHERE method = ?1 AND key = ?2",
                [method, key],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(text) = stored {
            tx.commit()?;
            return Ok(replay(&text));
        }
        let outcome = run()?;
        if outcome.failure.is_none() {
            let response = json!({ "verdict": outcome.verdict, "data": outcome.data });
            tx.execute(
                "INSERT INTO idempotency (method, key, created_at, response) VALUES (?1, ?2, ?3, ?4)",
                params![method, key, now, response.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(outcome)
    }
}

fn apply(tx: &Transaction<'_>, c: &Compilation) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO build_dirs (id, last_compilation) VALUES (?1, ?2)
         ON CONFLICT (id) DO UPDATE SET
            last_compilation = max(last_compilation, excluded.last_compilation)",
        params![c.build_dir, c.at],
    )?;
    if let Some(root) = &c.workspace_root {
        tx.execute(
            "INSERT INTO workspace_roots (build_dir, root, last_seen) VALUES (?1, ?2, ?3)
             ON CONFLICT (build_dir, root) DO UPDATE SET
                last_seen = max(last_seen, excluded.last_seen)",
            params![c.build_dir, root, c.at],
        )?;
    }
    let mut upsert = tx.prepare_cached(UPSERT_UNIT)?;
    upsert.execute(params![
        c.build_dir,
        c.own_unit,
        c.at,
        Evidence::Compilation.as_str(),
        c.at
    ])?;
    for (build_dir, unit) in &c.named_units {
        upsert.execute(params![
            build_dir,
            unit,
            c.at,
            Evidence::Arguments.as_str(),
            Option::<i64>::None
        ])?;
    }
    Ok(())
}

fn replay(text: &str) -> Outcome {
    let stored: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let verdict = stored
        .get("verdict")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut outcome = Outcome::new(format!("{verdict} (replayed)"));
    if let Some(Value::Object(data)) = stored.get("data") {
        outcome.data = data.clone();
    } else {
        outcome.data = Map::new();
    }
    outcome.data("replayed", json!(true))
}
