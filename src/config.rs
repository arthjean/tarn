//! The tarn root and tarn's own configuration file (US-003).
//!
//! Root precedence: `TARN_ROOT`, then the root `tarn init` wrote into the
//! global Cargo config (`build.build-dir = "<root>/build/{workspace-path-hash}"`
//! next to a tarn `build.rustc-wrapper`), then the platform default. Reading
//! the root back from Cargo's config keeps one source of truth for
//! `tarn init --root`.

use std::path::{Path, PathBuf};

use serde_json::json;
use toml_edit::{DocumentMut, value};

use crate::cargo_config;
use crate::output::{Outcome, TarnError};
use crate::size;
use crate::volume;

/// Suffix of the build-dir template `tarn init` writes under the root.
pub const BUILD_DIR_SUFFIX: &str = "/build/{workspace-path-hash}";

/// Default ceiling on accounted bytes (A7).
pub const BUDGET_CAP: u64 = 100 << 30;

/// The platform default root.
pub fn default_root() -> Result<PathBuf, TarnError> {
    let missing = || TarnError::new("no_home", "cannot locate the user data directory");
    let env = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        env("LOCALAPPDATA")
            .map(|p| p.join("tarn"))
            .ok_or_else(missing)
    } else if cfg!(target_os = "macos") {
        cargo_config::home_dir()
            .map(|h| h.join("Library/Application Support/tarn"))
            .ok_or_else(missing)
    } else {
        env("XDG_DATA_HOME")
            .or_else(|| cargo_config::home_dir().map(|h| h.join(".local/share")))
            .map(|p| p.join("tarn"))
            .ok_or_else(missing)
    }
}

/// The root recorded by `tarn init` in the global Cargo config, if any.
pub fn root_from_cargo_config() -> Option<PathBuf> {
    let path = cargo_config::global_config_path()?;
    let doc = std::fs::read_to_string(path)
        .ok()?
        .parse::<DocumentMut>()
        .ok()?;
    let wrapper = cargo_config::build_key(&doc, "rustc-wrapper")?;
    if !cargo_config::is_tarn(&wrapper) {
        return None;
    }
    let build_dir = cargo_config::build_key(&doc, "build-dir")?;
    build_dir
        .strip_suffix(BUILD_DIR_SUFFIX)
        .filter(|r| !r.is_empty())
        .map(PathBuf::from)
}

/// Resolve the tarn root.
pub fn root() -> Result<PathBuf, TarnError> {
    if let Some(r) = std::env::var_os("TARN_ROOT").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(r));
    }
    if let Some(r) = root_from_cargo_config() {
        return Ok(r);
    }
    default_root()
}

pub fn config_path(root: &Path) -> PathBuf {
    root.join("config.toml")
}

fn read_doc(root: &Path) -> Result<DocumentMut, TarnError> {
    match std::fs::read_to_string(config_path(root)) {
        Ok(text) => text.parse::<DocumentMut>().map_err(|e| {
            TarnError::new(
                "bad_config",
                format!("{}: {}", config_path(root).display(), e.message()),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(e) => Err(e.into()),
    }
}

/// The A7 default budget: 100 GiB, or 25% of the volume's free space,
/// whichever is smaller, rounded down to a whole GiB (or MiB when small).
pub fn default_budget(root: &Path) -> Result<u64, TarnError> {
    let free = volume::free_space(root)?;
    let quarter = free / 4;
    let budget = quarter.min(BUDGET_CAP);
    Ok(if budget >= 1 << 30 {
        budget / (1 << 30) * (1 << 30)
    } else {
        budget / (1 << 20) * (1 << 20)
    })
}

/// The configured budget in bytes, or the default when unset.
pub fn budget(root: &Path) -> Result<u64, TarnError> {
    let doc = read_doc(root)?;
    match doc.get("budget").and_then(|v| v.as_str()) {
        Some(text) => size::parse(text)
            .ok_or_else(|| TarnError::new("bad_config", format!("budget {text:?} is not a size"))),
        None => default_budget(root),
    }
}

/// Persist the default budget if none is set. Used by `tarn init`.
pub fn ensure_budget(root: &Path) -> Result<Option<u64>, TarnError> {
    let doc = read_doc(root)?;
    if doc.get("budget").is_some() {
        return Ok(None);
    }
    let bytes = default_budget(root)?;
    write_key(root, "budget", &size::format_exact(bytes))?;
    Ok(Some(bytes))
}

fn write_key(root: &Path, key: &str, val: &str) -> Result<(), TarnError> {
    let mut doc = read_doc(root)?;
    doc[key] = value(val);
    std::fs::create_dir_all(root)?;
    let path = config_path(root);
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, doc.to_string())?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub const KEYS: &[&str] = &["root", "budget"];

fn unknown_key(key: &str) -> TarnError {
    TarnError::new(
        "unknown_key",
        format!("unknown key {key:?}; known keys: {}", KEYS.join(", ")),
    )
}

/// `tarn config get KEY`.
pub fn get(key: &str) -> Result<Outcome, TarnError> {
    let root = root()?;
    let mut out = Outcome::new("").data("key", json!(key));
    let shown = match key {
        "root" => root.display().to_string(),
        "budget" => {
            let set = read_doc(&root)?.get("budget").is_some();
            let bytes = budget(&root)?;
            out = out
                .data("bytes", json!(bytes))
                .data("source", json!(if set { "config" } else { "default" }));
            if !set {
                out = out.data("volume_free_bytes", json!(volume::free_space(&root)?));
            }
            size::format_exact(bytes)
        }
        _ => return Err(unknown_key(key)),
    };
    out.verdict = shown.clone();
    Ok(out.data("value", json!(shown)))
}

/// `tarn config set KEY VALUE`.
pub fn set(key: &str, raw: &str) -> Result<Outcome, TarnError> {
    let root = root()?;
    match key {
        "budget" => {
            let bytes = size::parse(raw).ok_or_else(|| {
                TarnError::new(
                    "bad_value",
                    format!("budget {raw:?} is not a size; use a value such as 80GiB"),
                )
                .data("field", json!("budget"))
            })?;
            if bytes == 0 {
                return Err(TarnError::new("bad_value", "budget must be above zero")
                    .data("field", json!("budget")));
            }
            let shown = size::format_exact(bytes);
            write_key(&root, "budget", &shown)?;
            Ok(Outcome::new(format!("budget set to {shown}"))
                .data("key", json!(key))
                .data("value", json!(shown))
                .data("bytes", json!(bytes)))
        }
        "root" => Err(TarnError::new(
            "read_only",
            "root is set by TARN_ROOT or `tarn init --root PATH`",
        )
        .next("tarn init --check --root PATH")),
        _ => Err(unknown_key(key)),
    }
}
