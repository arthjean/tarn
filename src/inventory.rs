use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::config;
use crate::doctor::path_starts_with;
use crate::index::{self, BuildDirRow, Evidence, Index, UnitRow};
use crate::managed;
use crate::output::{Block, Outcome, TarnError};
use crate::size;
use crate::time;
use crate::volume;

pub const UNIT_IDLE_SECS: i64 = 7 * 86_400;
pub const IDLE_WORKTREE_SECS: i64 = 60 * 60;
pub const ORPHAN_GRACE_SECS: i64 = 10 * 60;
const CARGO_FINGERPRINT_WRITE_LAG_SECS: i64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Active,
    Idle,
    Orphaned,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Active => "active",
            State::Idle => "idle",
            State::Orphaned => "orphaned",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Worktree {
    pub id: String,
    pub path: PathBuf,
    pub roots: Vec<String>,
    pub last_compilation: Option<i64>,
    pub bytes: u64,
    pub state: State,
}

#[derive(Debug, Clone)]
pub struct Unit {
    pub build_dir: PathBuf,
    pub unit: String,
    pub bytes: u64,
    pub last_referenced: Option<i64>,
    pub evidence: Option<String>,
}

fn opt_time(t: Option<i64>) -> Value {
    t.map_or(Value::Null, |t| json!(time::rfc3339(t)))
}

fn opt_text(t: Option<i64>) -> String {
    t.map_or_else(|| "never".to_owned(), time::rfc3339)
}

pub fn state(roots: &[String], last_compilation: Option<i64>, now: i64) -> State {
    if !roots.is_empty() && roots.iter().all(|r| !Path::new(r).exists()) {
        State::Orphaned
    } else if last_compilation.is_some_and(|t| now - t < IDLE_WORKTREE_SECS) {
        State::Active
    } else {
        State::Idle
    }
}

struct Reference {
    last: Option<i64>,
    evidence: Option<String>,
    newer_fingerprint: Option<i64>,
}

fn reference(recorded: Option<&UnitRow>, fingerprint: Option<i64>) -> Reference {
    match (recorded, fingerprint) {
        (Some(r), Some(f)) if f > r.last_referenced + CARGO_FINGERPRINT_WRITE_LAG_SECS => {
            Reference {
                last: Some(f),
                evidence: Some(Evidence::Fingerprint.as_str().to_owned()),
                newer_fingerprint: Some(f),
            }
        }
        (Some(r), f) => Reference {
            last: Some(f.map_or(r.last_referenced, |f| f.max(r.last_referenced))),
            evidence: Some(r.evidence.clone()),
            newer_fingerprint: None,
        },
        (None, Some(f)) => Reference {
            last: Some(f),
            evidence: Some(Evidence::Fingerprint.as_str().to_owned()),
            newer_fingerprint: Some(f),
        },
        (None, None) => Reference {
            last: None,
            evidence: None,
            newer_fingerprint: None,
        },
    }
}

fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn worktree(root: &Path, id: &str, row: Option<&BuildDirRow>, now: i64) -> Worktree {
    let path = managed::build_dir_path(root, id);
    let roots = row.map(|r| r.roots.clone()).unwrap_or_default();
    let last_compilation = row.and_then(|r| r.last_compilation);
    Worktree {
        id: id.to_owned(),
        bytes: volume::dir_size(&path),
        state: state(&roots, last_compilation, now),
        path,
        roots,
        last_compilation,
    }
}

pub fn worktrees(root: &Path, index: &Index) -> Result<Vec<Worktree>, TarnError> {
    let rows = index.build_dirs()?;
    let ids: BTreeSet<String> = rows
        .keys()
        .cloned()
        .chain(managed::scan_build_dirs(root))
        .filter(|id| managed::build_dir_path(root, id).is_dir())
        .collect();
    let now = time::now();
    Ok(ids
        .iter()
        .map(|id| worktree(root, id, rows.get(id), now))
        .collect())
}

fn worktree_json(w: &Worktree) -> Value {
    json!({
        "id": w.id,
        "build_dir": w.path.display().to_string(),
        "workspace_roots": w.roots,
        "last_compilation": opt_time(w.last_compilation),
        "accounted_bytes": w.bytes,
        "state": w.state.as_str(),
    })
}

fn roots_cell(w: &Worktree) -> String {
    if w.roots.is_empty() {
        "unknown".to_owned()
    } else {
        w.roots.join(";")
    }
}

pub fn units(root: &Path, index: &mut Index, only: Option<&str>) -> Result<Vec<Unit>, TarnError> {
    let mut ids: BTreeSet<String> = index.build_dirs()?.into_keys().collect();
    ids.extend(managed::scan_build_dirs(root));
    let mut out = Vec::new();
    let mut seen = Vec::new();
    let mut armable = Vec::new();
    for id in ids {
        if only.is_some_and(|o| o != id) {
            continue;
        }
        let bd = managed::build_dir_path(root, &id);
        if !bd.is_dir() {
            continue;
        }
        let recorded = index.units(&id)?;
        let mut keys: BTreeMap<String, ()> = BTreeMap::new();
        for unit in managed::scan_units(&bd) {
            keys.insert(unit, ());
        }
        for unit in recorded.keys() {
            if managed::unit_dir(&bd, unit).is_dir() {
                keys.insert(unit.clone(), ());
            }
        }
        for unit in keys.into_keys() {
            let dir = managed::unit_dir(&bd, &unit);
            let found = reference(recorded.get(&unit), managed::fingerprint_evidence(&dir));
            if let Some(f) = found.newer_fingerprint {
                seen.push((id.clone(), unit.clone(), f));
            }
            let (last, evidence) = (found.last, found.evidence);
            armable.push(dir.clone());
            out.push(Unit {
                build_dir: bd.clone(),
                bytes: volume::dir_size(&dir),
                unit,
                last_referenced: last,
                evidence,
            });
        }
    }
    match index.note_fingerprints(&seen) {
        Ok(()) => armable.iter().for_each(|d| managed::arm(d)),
        Err(e) => index::log_error(root, &format!("units.list: {e}")),
    }
    Ok(out)
}

fn unit_json(u: &Unit) -> Value {
    json!({
        "build_dir": u.build_dir.display().to_string(),
        "unit": u.unit,
        "package": managed::package_of(&u.unit),
        "bytes": u.bytes,
        "last_referenced": opt_time(u.last_referenced),
        "evidence": u.evidence,
    })
}

pub fn worktrees_list() -> Result<Outcome, TarnError> {
    let root = config::root()?;
    let index = Index::open(&root)?;
    let list = worktrees(&root, &index)?;
    let mut out = Outcome::new(format!("{} worktree build-dir(s)", list.len())).data(
        "worktrees",
        Value::Array(list.iter().map(worktree_json).collect()),
    );
    if !list.is_empty() {
        out.blocks.push(Block::Table {
            name: "worktrees".into(),
            fields: [
                "build_dir",
                "workspace_roots",
                "accounted",
                "last_compilation",
                "state",
            ]
            .map(String::from)
            .to_vec(),
            rows: list
                .iter()
                .map(|w| {
                    vec![
                        w.path.display().to_string(),
                        roots_cell(w),
                        size::format_human(w.bytes),
                        opt_text(w.last_compilation),
                        w.state.as_str().to_owned(),
                    ]
                })
                .collect(),
        });
        out = out.next("tarn api call units.list");
    }
    Ok(out)
}

pub fn units_list(build_dir: Option<&str>) -> Result<Outcome, TarnError> {
    let root = config::root()?;
    let mut index = Index::open(&root)?;
    let only = match build_dir {
        Some(text) => Some(
            managed::locate(&root, text)
                .map(|l| l.build_dir)
                .or_else(|| {
                    managed::locate(
                        &root,
                        &managed::build_dir_path(&root, text).display().to_string(),
                    )
                    .map(|l| l.build_dir)
                })
                .ok_or_else(|| {
                    TarnError::new(
                        "not_managed",
                        format!("{text} is not a managed build-dir under {}", root.display()),
                    )
                    .data("field", json!("build_dir"))
                    .next("tarn api call worktrees.list")
                })?,
        ),
        None => None,
    };
    let list = units(&root, &mut index, only.as_deref())?;
    let dirs: BTreeSet<&PathBuf> = list.iter().map(|u| &u.build_dir).collect();
    let mut out = Outcome::new(format!(
        "{} unit(s) in {} build-dir(s)",
        list.len(),
        dirs.len()
    ))
    .data("units", Value::Array(list.iter().map(unit_json).collect()));
    if !list.is_empty() {
        out.blocks.push(Block::Table {
            name: "units".into(),
            fields: ["build_dir", "unit", "bytes", "last_referenced", "evidence"]
                .map(String::from)
                .to_vec(),
            rows: list
                .iter()
                .map(|u| {
                    vec![
                        u.build_dir.display().to_string(),
                        u.unit.clone(),
                        size::format_human(u.bytes),
                        opt_text(u.last_referenced),
                        u.evidence.clone().unwrap_or_else(|| "none".into()),
                    ]
                })
                .collect(),
        });
    }
    Ok(out)
}

pub fn status() -> Result<Outcome, TarnError> {
    let root = config::root()?;
    let index = Index::open(&root)?;
    let budget = config::budget(&root)?;
    let list = worktrees(&root, &index)?;
    let accounted: u64 = list.iter().map(|w| w.bytes).sum();
    let percent = if budget == 0 {
        0.0
    } else {
        (accounted as f64 * 1000.0 / budget as f64).round() / 10.0
    };
    let last_maintenance = index
        .meta("last_maintenance")?
        .and_then(|v| v.parse::<i64>().ok());
    let errors_total = index::errors_total(&root);
    let mut out = Outcome::new(format!(
        "budget {}, accounted {} ({percent:.1}% of budget)",
        size::format_exact(budget),
        size::format_human(accounted)
    ))
    .data("budget_bytes", json!(budget))
    .data("accounted_bytes", json!(accounted))
    .data("budget_percent", json!(percent))
    .data(
        "worktrees",
        Value::Array(list.iter().map(worktree_json).collect()),
    )
    .data("errors_total", json!(errors_total))
    .data("last_maintenance", opt_time(last_maintenance))
    .data("root", json!(root.display().to_string()));
    if errors_total > 0 {
        out = out.line(format!(
            "errors: {errors_total} recorded in {}",
            index::errors_log(&root).display()
        ));
    }
    if list.is_empty() {
        out = out.line("worktrees: none recorded yet");
    } else {
        out.blocks.push(Block::Table {
            name: "worktrees".into(),
            fields: ["workspace_root", "accounted", "last_compilation", "state"]
                .map(String::from)
                .to_vec(),
            rows: list
                .iter()
                .map(|w| {
                    vec![
                        roots_cell(w),
                        size::format_human(w.bytes),
                        opt_text(w.last_compilation),
                        w.state.as_str().to_owned(),
                    ]
                })
                .collect(),
        });
        out = out.next("tarn api call units.list");
    }
    Ok(out)
}

struct Verdict {
    rule: &'static str,
    action: &'static str,
    reason: String,
}

fn age_rule(
    last: Option<i64>,
    now: i64,
    keep: &'static str,
    stale: &'static str,
    what: &str,
) -> Verdict {
    match last {
        Some(t) if now - t <= UNIT_IDLE_SECS => Verdict {
            rule: keep,
            action: "keep",
            reason: format!(
                "{what} referenced at {}, within the 7-day idle limit (until {})",
                time::rfc3339(t),
                time::rfc3339(t + UNIT_IDLE_SECS)
            ),
        },
        Some(t) => Verdict {
            rule: stale,
            action: "delete",
            reason: format!(
                "{what} last referenced at {}, more than 7 days ago",
                time::rfc3339(t)
            ),
        },
        None => Verdict {
            rule: stale,
            action: "delete",
            reason: format!("{what} has no recorded reference"),
        },
    }
}

pub fn explain(raw: &str) -> Result<Outcome, TarnError> {
    let root = config::root()?;
    let path = {
        let p = PathBuf::from(raw);
        lexical(&if p.is_absolute() {
            p
        } else {
            std::env::current_dir()?.join(p)
        })
    };
    let shown = path.display().to_string();
    if !path_starts_with(&shown, &root) {
        return Err(TarnError::new(
            "not_managed",
            format!(
                "{shown} is outside the tarn root {}; tarn never touches it",
                root.display()
            ),
        )
        .data("path", json!(shown))
        .next("tarn status"));
    }
    let base = Outcome::new("").data("path", json!(shown));
    let Some(found) = managed::locate(&root, &shown) else {
        return Ok(finish(
            base,
            Verdict {
                rule: "tarn-state",
                action: "keep",
                reason: "tarn's own state, outside every managed build-dir".into(),
            },
        ));
    };
    let index = Index::open(&root)?;
    let rows = index.build_dirs()?;
    let now = time::now();
    let w = worktree(&root, &found.build_dir, rows.get(&found.build_dir), now);
    let mut out = base
        .data("build_dir", json!(w.path.display().to_string()))
        .data("workspace_roots", json!(w.roots))
        .data("worktree_state", json!(w.state.as_str()))
        .line(format!(
            "worktree: {} ({})",
            roots_cell(&w),
            w.state.as_str()
        ))
        .line(format!("build_dir: {}", w.path.display()));
    let orphan = (w.state == State::Orphaned).then(|| {
        let past_grace = w
            .last_compilation
            .is_none_or(|t| now - t >= ORPHAN_GRACE_SECS);
        if past_grace {
            Verdict {
                rule: "orphaned-worktree",
                action: "delete",
                reason: "every recorded workspace root is gone".into(),
            }
        } else {
            Verdict {
                rule: "orphan-grace",
                action: "keep",
                reason: "every recorded workspace root is gone, but a compilation ran within the 10-minute grace".into(),
            }
        }
    });
    let verdict = if let Some(unit) = managed::unit_of(&found.rest) {
        let dir = managed::unit_dir(&w.path, &unit);
        let rec = index.units(&found.build_dir)?.remove(&unit);
        let last = reference(rec.as_ref(), managed::fingerprint_evidence(&dir)).last;
        out = out
            .data("unit", json!(unit))
            .data("last_referenced", opt_time(last))
            .line(format!("unit: {unit}"))
            .line(format!("last_referenced: {}", opt_text(last)));
        orphan.unwrap_or_else(|| age_rule(last, now, "recent-unit", "stale-unit", "unit"))
    } else if let Some(inc) = managed::incremental_of(&found.rest) {
        let dir = managed::unit_dir(&w.path, &inc);
        let last = std::fs::symlink_metadata(&dir)
            .and_then(|m| m.modified())
            .ok()
            .map(time::unix);
        out = out
            .data("incremental_dir", json!(inc))
            .data("last_referenced", opt_time(last))
            .line(format!("incremental_dir: {inc}"))
            .line(format!("last_referenced: {}", opt_text(last)));
        orphan.unwrap_or_else(|| {
            age_rule(
                last,
                now,
                "recent-incremental",
                "stale-incremental",
                "incremental directory",
            )
        })
    } else {
        orphan.unwrap_or(Verdict {
            rule: "build-dir-metadata",
            action: "keep",
            reason: "build-dir metadata, kept as long as its build-dir".into(),
        })
    };
    Ok(finish(out, verdict))
}

fn finish(mut out: Outcome, v: Verdict) -> Outcome {
    out.verdict = match v.action {
        "keep" => format!("keep: {}", v.reason),
        _ => format!("would delete: {}", v.reason),
    };
    out.line(format!("rule: {}", v.rule))
        .data("rule", json!(v.rule))
        .data("action", json!(v.action))
        .data("reason", json!(v.reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_states_follow_roots_and_activity() {
        let now = 10_000_000;
        let gone = vec!["Z:/no/such/worktree/at/all".to_owned()];
        assert_eq!(state(&gone, Some(now), now), State::Orphaned);
        assert_eq!(state(&[], Some(now - 10), now), State::Active);
        assert_eq!(state(&[], Some(now - IDLE_WORKTREE_SECS), now), State::Idle);
        assert_eq!(state(&[], None, now), State::Idle);
    }
}
