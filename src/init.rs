//! `tarn init`: configure Cargo for per-worktree builds through tarn
//! (US-006), and offer the profile settings that shrink build output (US-007).
//!
//! Only the global `$CARGO_HOME/config.toml` is edited, always after a backup,
//! and only these keys: `build.rustc-wrapper`, `build.build-dir`,
//! `build.target-dir` (removed), `[profile.dev] trim-paths`,
//! `[profile.dev] debug`, `[profile.dev.package."*"] debug`.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use serde_json::json;
use toml_edit::{DocumentMut, Item, Table, value};

use crate::cargo_config::{self, Source};
use crate::config::{self, BUILD_DIR_SUFFIX};
use crate::output::{Block, Outcome, TarnError, shell_quote};
use crate::size;
use crate::toolchain::{self, Cargo, TRIM_PATHS_CARGO};
use crate::volume;

/// Verdict of assumption A5 (debuginfo reduction shrinks a debug build-dir by
/// at least 20%), measured by US-008: true. On Paneflow at f5c81cb with cargo
/// 1.100.0 the build-dir shrank from 7.68 GB to 4.12 GB (-46%); see
/// docs/spikes/us-008-a5.md. `None` (no verdict) and `Some(false)` write no
/// `debug` key.
pub const A5_DEBUGINFO_VERDICT: Option<bool> = Some(true);

/// Lock files Cargo keeps in a profile output directory such as
/// `target/debug`: a binary next to one is build output.
const CARGO_OUTPUT_LOCKS: &[&str] = &[".cargo-lock", ".cargo-artifact-lock"];

#[derive(Debug, Clone, Default)]
pub struct InitArgs {
    pub check: bool,
    pub yes: bool,
    pub root: Option<PathBuf>,
    pub no_trim_paths: bool,
    pub keep_debuginfo: bool,
}

/// The planned edit of the global Cargo config.
struct Plan {
    path: PathBuf,
    old: Option<String>,
    new: String,
    removed_target_dir: Option<PathBuf>,
    wrapper: String,
    build_dir: String,
    notes: Vec<String>,
}

fn table_mut<'a>(parent: &'a mut Table, key: &str) -> Result<&'a mut Table, TarnError> {
    if !parent.contains_key(key) {
        let mut t = Table::new();
        t.set_implicit(true);
        parent.insert(key, Item::Table(t));
    }
    parent
        .get_mut(key)
        .and_then(Item::as_table_mut)
        .ok_or_else(|| {
            TarnError::new(
                "bad_cargo_config",
                format!("`{key}` in the Cargo config is not a table"),
            )
        })
}

/// Set `key` in `table` unless the user already set it; record the outcome.
fn set_profile_key(table: &mut Table, header: &str, key: &str, val: Item, notes: &mut Vec<String>) {
    match table.get(key) {
        Some(existing) => notes.push(format!(
            "kept {header} {key} = {} (already set)",
            existing.to_string().trim()
        )),
        None => {
            table.insert(key, val);
        }
    }
}

fn apply_profile(
    doc: &mut DocumentMut,
    cargo: &Cargo,
    args: &InitArgs,
    a5_verdict: Option<bool>,
    notes: &mut Vec<String>,
) -> Result<(), TarnError> {
    let trim = if args.no_trim_paths {
        notes.push("trim-paths: skipped (--no-trim-paths)".into());
        false
    } else {
        match cargo {
            Cargo::Found(v) if *v >= TRIM_PATHS_CARGO => true,
            Cargo::Found(v) => {
                notes.push(format!(
                    "trim-paths: needs cargo {TRIM_PATHS_CARGO} or newer (found {v}); omitted"
                ));
                false
            }
            _ => {
                notes.push(format!(
                    "trim-paths: needs cargo {TRIM_PATHS_CARGO} or newer (version unknown); omitted"
                ));
                false
            }
        }
    };
    let debug = if args.keep_debuginfo {
        notes.push("debug settings: skipped (--keep-debuginfo)".into());
        false
    } else {
        match a5_verdict {
            Some(true) => true,
            Some(false) => false,
            None => {
                notes.push(
                    "debug settings: omitted until the US-008 measurement (A5) reports".into(),
                );
                false
            }
        }
    };
    if !trim && !debug {
        return Ok(());
    }
    let profile = table_mut(doc.as_table_mut(), "profile")?;
    let dev = table_mut(profile, "dev")?;
    dev.set_implicit(false);
    if trim {
        set_profile_key(dev, "[profile.dev]", "trim-paths", value("all"), notes);
        notes.push(
            "trim-paths: debuggers may need a source-path mapping; opt out with --no-trim-paths"
                .into(),
        );
    }
    if debug {
        set_profile_key(
            dev,
            "[profile.dev]",
            "debug",
            value("line-tables-only"),
            notes,
        );
        let package = table_mut(dev, "package")?;
        let all = table_mut(package, "*")?;
        all.set_implicit(false);
        set_profile_key(
            all,
            "[profile.dev.package.\"*\"]",
            "debug",
            value(false),
            notes,
        );
        notes.push(
            "debug: dependencies build without debuginfo and members keep line tables only, so backtraces show no line numbers inside dependencies; opt out with --keep-debuginfo"
                .into(),
        );
    }
    Ok(())
}

fn plan(args: &InitArgs) -> Result<Plan, TarnError> {
    let path = cargo_config::global_config_path().ok_or_else(|| {
        TarnError::new("no_home", "cannot locate CARGO_HOME or the home directory")
    })?;
    let old = match std::fs::read_to_string(&path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let mut doc = old
        .as_deref()
        .unwrap_or("")
        .parse::<DocumentMut>()
        .map_err(|e| {
            TarnError::new(
                "bad_cargo_config",
                format!("{}: {}", path.display(), e.message()),
            )
        })?;

    if let Some(existing) = cargo_config::build_key(&doc, "rustc-wrapper")
        && !existing.is_empty()
        && !cargo_config::is_tarn(&existing)
    {
        return Err(TarnError::new(
            "foreign_wrapper",
            format!(
                "build.rustc-wrapper is already {existing:?} in {}; tarn does not chain wrappers and changed nothing",
                path.display()
            ),
        )
        .data("wrapper", json!(existing)));
    }

    // An environment wrapper overrides the config file, so tarn would never run.
    for name in ["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER"] {
        if let Ok(existing) = std::env::var(name)
            && !existing.is_empty()
            && !cargo_config::is_tarn(&existing)
        {
            return Err(TarnError::new(
                "foreign_wrapper",
                format!(
                    "the environment variable {name} sets build.rustc-wrapper to {existing:?}, which overrides {}; tarn does not chain wrappers and changed nothing",
                    path.display()
                ),
            )
            .data("wrapper", json!(existing)));
        }
    }

    let root = match &args.root {
        Some(r) if r.is_absolute() => r.clone(),
        Some(r) => std::env::current_dir()?.join(r),
        None => config::root()?,
    };
    let root_text = root.display().to_string();
    let root_text = root_text.trim_end_matches(['/', '\\']);
    let build_dir = format!("{root_text}{BUILD_DIR_SUFFIX}");
    let wrapper = std::env::current_exe()?.display().to_string();

    let target_dir = cargo_config::build_key(&doc, "target-dir");
    let build = table_mut(doc.as_table_mut(), "build")?;
    build.set_implicit(false);
    build.insert("rustc-wrapper", value(wrapper.clone()));
    build.insert("build-dir", value(build_dir.clone()));
    build.remove("target-dir");
    let removed_target_dir = target_dir.map(|t| {
        cargo_config::resolve_path(
            &cargo_config::Value {
                value: t,
                source: Source::File(path.clone()),
            },
            &root,
        )
    });

    let mut notes = Vec::new();
    if let Some(td) = &removed_target_dir
        && crate::doctor::path_starts_with(&wrapper, td)
    {
        notes.push(format!(
            "warning: this tarn binary lives in {}, the target-dir init removes; install tarn elsewhere first (cargo install --path .)",
            td.display()
        ));
        if !args.check {
            return Err(TarnError::new(
                "binary_in_target_dir",
                format!(
                    "{wrapper} lives in {}, the target-dir init removes; deleting that directory would break every build. Install tarn elsewhere first (cargo install --path .) and run init from there",
                    td.display()
                ),
            ));
        }
    } else if let Some(dir) = Path::new(&wrapper).parent()
        && CARGO_OUTPUT_LOCKS.iter().any(|f| dir.join(f).exists())
    {
        notes.push(format!(
            "warning: this tarn binary lives in Cargo build output ({}); `cargo clean` there deletes it and every build then fails; install tarn with `cargo install --path .`",
            dir.display()
        ));
    }
    apply_profile(
        &mut doc,
        &toolchain::cargo(),
        args,
        A5_DEBUGINFO_VERDICT,
        &mut notes,
    )?;

    Ok(Plan {
        path,
        old,
        new: doc.to_string(),
        removed_target_dir,
        wrapper,
        build_dir,
        notes,
    })
}

fn deletion_command(dir: &Path) -> String {
    let d = shell_quote(&dir.display().to_string());
    if cfg!(windows) {
        format!("Remove-Item -Recurse -Force -LiteralPath {d}")
    } else {
        format!("rm -rf -- {d}")
    }
}

/// Replace a file's contents atomically. A symlinked config (kept by a
/// dotfile manager) is written through to its target so the link survives.
fn write_atomic(path: &Path, text: &str) -> Result<(), TarnError> {
    let resolved;
    let path = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            resolved = std::fs::canonicalize(path)?;
            resolved.as_path()
        }
        _ => path,
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tarn-tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn backup(path: &Path) -> Result<PathBuf, TarnError> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut n = 0;
    loop {
        let suffix = if n == 0 {
            String::new()
        } else {
            format!("-{n}")
        };
        let candidate = path.with_file_name(format!("{name}.tarn-backup-{secs}{suffix}"));
        if !candidate.exists() {
            std::fs::copy(path, &candidate)?;
            return Ok(candidate);
        }
        n += 1;
    }
}

fn confirm(plan: &Plan) -> bool {
    let mut err = std::io::stderr();
    let _ = writeln!(
        err,
        "tarn init will write {}:\n{}",
        plan.path.display(),
        plan.new
    );
    let _ = write!(err, "Apply? [y/N] ");
    let _ = err.flush();
    let mut answer = String::new();
    if std::io::stdin().lock().read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim(), "y" | "Y" | "yes" | "Yes")
}

/// `tarn init`.
pub fn run(args: &InitArgs) -> Result<Outcome, TarnError> {
    let plan = plan(args)?;
    let changed = plan.old.as_deref() != Some(plan.new.as_str());
    let base = Outcome::new("")
        .data("config_path", json!(plan.path.display().to_string()))
        .data("changed", json!(changed))
        .data("rustc_wrapper", json!(plan.wrapper))
        .data("build_dir", json!(plan.build_dir))
        .data("notes", json!(plan.notes));

    if args.check {
        let mut out = base;
        out.verdict = if changed {
            format!("init: would change {}", plan.path.display())
        } else {
            format!("init: {} is already configured", plan.path.display())
        };
        if let Some(td) = &plan.removed_target_dir {
            out = out.line(format!("would remove build.target-dir = {}", td.display()));
        }
        out = out.line(format!("--- {} after init ---", plan.path.display()));
        out.blocks.push(Block::Raw(plan.new.clone()));
        out = out.line("---");
        for note in &plan.notes {
            out = out.line(note.clone());
        }
        out = out.data("preview", json!(plan.new));
        return Ok(if changed {
            out.next("tarn init --yes")
        } else {
            out.next("tarn doctor")
        });
    }

    let mut out = base;
    if changed {
        if !args.yes {
            let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
            if !interactive {
                return Err(TarnError::new(
                    "confirmation_required",
                    format!(
                        "tarn init would change {} and needs --yes without a terminal",
                        plan.path.display()
                    ),
                )
                .next("tarn init --yes"));
            }
            if !confirm(&plan) {
                return Err(TarnError::new("cancelled", "nothing was changed"));
            }
        }
        if plan.old.is_some() {
            let b = backup(&plan.path)?;
            out = out
                .line(format!("backup {}", b.display()))
                .data("backup", json!(b.display().to_string()));
        }
        write_atomic(&plan.path, &plan.new)?;
        out.verdict = format!("init: configured {}", plan.path.display());
    } else {
        out.verdict = format!("init: {} was already configured", plan.path.display());
    }
    let root = plan
        .build_dir
        .strip_suffix(BUILD_DIR_SUFFIX)
        .map(PathBuf::from)
        .unwrap_or_default();
    std::fs::create_dir_all(root.join("build"))?;
    if let Some(bytes) = config::ensure_budget(&root)? {
        out = out.line(format!(
            "budget set to the default {}",
            size::format_exact(bytes)
        ));
    }
    out = out
        .line(format!("build.rustc-wrapper = {}", plan.wrapper))
        .line(format!("build.build-dir = {}", plan.build_dir));
    for note in &plan.notes {
        out = out.line(note.clone());
    }
    match &plan.removed_target_dir {
        Some(td) if td.exists() => {
            let bytes = volume::dir_size(td);
            out = out
                .line(format!(
                    "removed build.target-dir {} still holds {} ({bytes} bytes); tarn leaves it in place",
                    td.display(),
                    size::format_human(bytes)
                ))
                .data("removed_target_dir", json!({ "path": td.display().to_string(), "bytes": bytes }))
                .next(deletion_command(td));
        }
        Some(td) => {
            out = out
                .line(format!("removed build.target-dir {}", td.display()))
                .data(
                    "removed_target_dir",
                    json!({ "path": td.display().to_string(), "bytes": 0 }),
                )
                .next("tarn doctor");
        }
        None => out = out.next("tarn doctor"),
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolchain::Version;

    fn preview(verdict: Option<bool>, args: &InitArgs) -> (String, Vec<String>) {
        let mut doc = DocumentMut::new();
        let mut notes = Vec::new();
        let cargo = Cargo::Found(Version(1, 100, 1));
        apply_profile(&mut doc, &cargo, args, verdict, &mut notes).unwrap();
        (doc.to_string(), notes)
    }

    #[test]
    fn a5_true_writes_both_debug_settings() {
        let (text, _) = preview(Some(true), &InitArgs::default());
        assert!(
            text.contains("[profile.dev]\ndebug = \"line-tables-only\""),
            "{text}"
        );
        assert!(
            text.contains("[profile.dev.package.\"*\"]\ndebug = false"),
            "{text}"
        );
    }

    #[test]
    fn a5_false_or_unknown_writes_no_debug_key() {
        for verdict in [Some(false), None] {
            let (text, _) = preview(verdict, &InitArgs::default());
            assert!(!text.contains("debug"), "{verdict:?}: {text}");
        }
    }
}
