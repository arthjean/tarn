//! `tarn doctor`: every configuration problem, with a severity (US-005).

use std::path::Path;

use serde::Serialize;
use serde_json::json;

use crate::cargo_config::{self, Effective};
use crate::config;
use crate::output::{Block, Outcome, TarnError};
use crate::toolchain::{self, Cargo, MIN_CARGO};
use crate::volume;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
}

fn error(code: &'static str, message: String) -> Finding {
    Finding {
        severity: Severity::Error,
        code,
        message,
    }
}

fn warning(code: &'static str, message: String) -> Finding {
    Finding {
        severity: Severity::Warning,
        code,
        message,
    }
}

/// Build-dir templates that resolve to one directory per workspace.
/// `{workspace-root}` places the build-dir inside the worktree itself, which is
/// isolated too, although not managed by tarn.
pub fn is_per_workspace(template: &str) -> bool {
    template.contains("{workspace-path-hash}") || template.contains("{workspace-root}")
}

/// Compare paths textually, ignoring separator style and, on Windows, case.
pub fn path_starts_with(path: &str, prefix: &Path) -> bool {
    let norm = |s: &str| {
        let s = s.replace('\\', "/");
        let s = s.trim_end_matches('/').to_owned();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    let p = norm(path);
    let pre = norm(&prefix.display().to_string());
    p == pre || p.starts_with(&format!("{pre}/"))
}

/// Configuration findings, independent of the toolchain and volume.
pub fn config_findings(eff: &Effective, root: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    for (file, err) in &eff.invalid {
        out.push(error(
            "cargo-config-invalid",
            format!("{} cannot be read: {err}", file.display()),
        ));
    }
    match (&eff.build_dir, &eff.target_dir) {
        (Some(bd), _) if !is_per_workspace(&bd.value) => out.push(error(
            "shared-build-dir",
            format!(
                "build.build-dir = {} (from {}) is shared by every worktree; add {{workspace-path-hash}}",
                bd.value, bd.source
            ),
        )),
        (Some(bd), _) if !path_starts_with(&bd.value, root) => out.push(warning(
            "unmanaged-build-dir",
            format!(
                "build.build-dir = {} (from {}) is outside the tarn root {}; tarn records nothing for it",
                bd.value,
                bd.source,
                root.display()
            ),
        )),
        (Some(_), _) => {}
        (None, Some(td)) => out.push(error(
            "shared-build-dir",
            format!(
                "target-dir {} (from {}) is shared by every worktree and no build.build-dir is set",
                td.value, td.source
            ),
        )),
        (None, None) => {}
    }
    match &eff.rustc_wrapper {
        None => out.push(warning(
            "wrapper-missing",
            "build.rustc-wrapper is not set to tarn; compilations are not recorded".into(),
        )),
        Some(w) if !cargo_config::is_tarn(&w.value) => out.push(warning(
            "foreign-wrapper",
            format!("build.rustc-wrapper is {} (from {})", w.value, w.source),
        )),
        Some(_) => {}
    }
    out
}

/// A configured wrapper that Cargo cannot start makes every build fail, for
/// example after the tarn binary it names was deleted by `cargo clean`.
fn wrapper_program_findings(eff: &Effective, cwd: &Path) -> Vec<Finding> {
    match &eff.rustc_wrapper {
        Some(w) if cargo_config::locate_program(w, cwd).is_none() => vec![error(
            "wrapper-not-found",
            format!(
                "build.rustc-wrapper = {} (from {}) names no executable file; every cargo build fails until it is fixed",
                w.value, w.source
            ),
        )],
        _ => Vec::new(),
    }
}

fn cargo_findings(cargo: &Cargo) -> Vec<Finding> {
    match cargo {
        Cargo::Missing(e) => vec![error(
            "cargo-missing",
            format!("cargo could not be started from PATH: {e}"),
        )],
        Cargo::Unknown(text) => vec![warning(
            "cargo-version-unknown",
            format!("`cargo -V` printed {text:?}"),
        )],
        Cargo::Found(v) if *v < MIN_CARGO => vec![error(
            "cargo-too-old",
            format!("cargo {v} found; tarn needs cargo {MIN_CARGO} or newer"),
        )],
        Cargo::Found(_) => Vec::new(),
    }
}

fn volume_findings(root: &Path) -> Vec<Finding> {
    match volume::info(root) {
        Ok(v) if v.clones => Vec::new(),
        Ok(v) => vec![warning(
            "dedup-off",
            format!(
                "tarn root {} is on volume {} ({}), which cannot clone blocks; dedup is off",
                root.display(),
                v.mount,
                v.fs
            ),
        )],
        Err(e) => vec![warning(
            "dedup-off",
            format!(
                "cannot read the volume of {}: {e}; dedup is off",
                root.display()
            ),
        )],
    }
}

/// `tarn doctor`.
pub fn run() -> Result<Outcome, TarnError> {
    let cwd = std::env::current_dir()?;
    let root = config::root()?;
    let cargo = toolchain::cargo();
    let eff = cargo_config::effective(&cwd);
    let mut findings = config_findings(&eff, &root);
    findings.extend(wrapper_program_findings(&eff, &cwd));
    findings.extend(cargo_findings(&cargo));
    findings.extend(volume_findings(&root));
    findings.sort_by_key(|f| f.severity != Severity::Error);

    let errors = findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .count();
    let warnings = findings.len() - errors;
    let verdict = match (errors, warnings) {
        (0, 0) => "doctor: ok, no findings".to_owned(),
        (0, w) => format!("doctor: ok, {w} warning(s)"),
        (e, w) => format!("doctor: {e} error(s), {w} warning(s)"),
    };
    let mut outcome = Outcome::new(verdict)
        .data("errors", json!(errors))
        .data("warnings", json!(warnings))
        .data("findings", json!(findings))
        .data("root", json!(root.display().to_string()));
    if let Cargo::Found(v) = cargo {
        outcome = outcome.data("cargo_version", json!(v.to_string()));
    }
    if !findings.is_empty() {
        outcome.blocks.push(Block::Table {
            name: "findings".into(),
            fields: vec!["severity".into(), "code".into(), "message".into()],
            rows: findings
                .iter()
                .map(|f| {
                    let sev = match f.severity {
                        Severity::Error => "error",
                        Severity::Warning => "warning",
                    };
                    vec![sev.to_owned(), f.code.to_owned(), f.message.clone()]
                })
                .collect(),
        });
    }
    let fixable_by_init = findings.iter().any(|f| {
        matches!(
            f.code,
            "shared-build-dir" | "wrapper-missing" | "wrapper-not-found"
        )
    });
    if fixable_by_init {
        outcome = outcome.next("tarn init --check");
    }
    if errors > 0 {
        outcome.failure = Some(("doctor_errors", format!("{errors} error finding(s)")));
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cargo_config::{Source, Value};
    use std::path::PathBuf;

    fn val(v: &str) -> Option<Value> {
        Some(Value {
            value: v.into(),
            source: Source::Env("TEST"),
        })
    }

    fn codes(eff: &Effective) -> Vec<&'static str> {
        config_findings(eff, &PathBuf::from("C:/r"))
            .into_iter()
            .map(|f| f.code)
            .collect()
    }

    #[test]
    fn classifies_build_dirs() {
        let mut eff = Effective {
            rustc_wrapper: val("C:/bin/tarn.exe"),
            ..Effective::default()
        };
        assert!(codes(&eff).is_empty());
        eff.target_dir = val("C:/shared");
        assert_eq!(codes(&eff), ["shared-build-dir"]);
        eff.build_dir = val("C:/r/build/{workspace-path-hash}");
        assert!(codes(&eff).is_empty());
        eff.build_dir = val("C:/r/build");
        assert_eq!(codes(&eff), ["shared-build-dir"]);
        eff.build_dir = val("D:/elsewhere/{workspace-path-hash}");
        assert_eq!(codes(&eff), ["unmanaged-build-dir"]);
        eff.rustc_wrapper = val("sccache");
        assert_eq!(codes(&eff), ["unmanaged-build-dir", "foreign-wrapper"]);
    }

    #[test]
    fn prefix_ignores_separators() {
        assert!(path_starts_with("C:\\r\\build\\x", Path::new("C:/r")));
        assert!(!path_starts_with("C:/rx/build", Path::new("C:/r")));
    }
}
