use std::path::{Path, PathBuf};

use toml_edit::DocumentMut;

pub fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".cargo")))
}

pub fn config_file_in(dir: &Path) -> PathBuf {
    let toml = dir.join("config.toml");
    let legacy = dir.join("config");
    if !toml.exists() && legacy.is_file() {
        legacy
    } else {
        toml
    }
}

pub fn global_config_path() -> Option<PathBuf> {
    cargo_home().map(|h| config_file_in(&h))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Env(&'static str),
    File(PathBuf),
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Source::Env(name) => write!(f, "environment variable {name}"),
            Source::File(path) => write!(f, "{}", path.display()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Value {
    pub value: String,
    pub source: Source,
}

#[derive(Debug, Clone, Default)]
pub struct Effective {
    pub target_dir: Option<Value>,
    pub build_dir: Option<Value>,
    pub rustc_wrapper: Option<Value>,
    pub invalid: Vec<(PathBuf, String)>,
}

pub fn discover(cwd: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for dir in cwd.ancestors() {
        let file = config_file_in(&dir.join(".cargo"));
        if file.is_file() {
            files.push(file);
        }
    }
    if let Some(global) = global_config_path()
        && global.is_file()
        && !files.iter().any(|f| same_file(f, &global))
    {
        files.push(global);
    }
    files
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

pub fn build_key(doc: &DocumentMut, key: &str) -> Option<String> {
    doc.get("build")?.get(key)?.as_str().map(str::to_owned)
}

pub fn resolve_path(value: &Value, cwd: &Path) -> PathBuf {
    let p = PathBuf::from(&value.value);
    if p.is_absolute() {
        return p;
    }
    match &value.source {
        Source::File(file) => file
            .parent()
            .and_then(Path::parent)
            .map(|base| base.join(&p))
            .unwrap_or(p),
        Source::Env(_) => cwd.join(p),
    }
}

fn env_value(names: &[&'static str]) -> Option<Value> {
    names.iter().find_map(|name| {
        std::env::var(name).ok().map(|value| Value {
            value,
            source: Source::Env(name),
        })
    })
}

pub fn effective(cwd: &Path) -> Effective {
    let mut eff = Effective {
        target_dir: env_value(&["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"]),
        build_dir: env_value(&["CARGO_BUILD_BUILD_DIR"]),
        rustc_wrapper: env_value(&["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER"]),
        invalid: Vec::new(),
    };
    for file in discover(cwd) {
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) => {
                eff.invalid.push((file, e.to_string()));
                continue;
            }
        };
        let doc = match text.parse::<DocumentMut>() {
            Ok(d) => d,
            Err(e) => {
                eff.invalid.push((file, e.message().to_owned()));
                continue;
            }
        };
        for (slot, key) in [
            (&mut eff.target_dir, "target-dir"),
            (&mut eff.build_dir, "build-dir"),
            (&mut eff.rustc_wrapper, "rustc-wrapper"),
        ] {
            if slot.is_none()
                && let Some(value) = build_key(&doc, key)
            {
                *slot = Some(Value {
                    value,
                    source: Source::File(file.clone()),
                });
            }
        }
    }
    if eff
        .rustc_wrapper
        .as_ref()
        .is_some_and(|w| w.value.is_empty())
    {
        eff.rustc_wrapper = None;
    }
    eff
}

pub fn locate_program(value: &Value, cwd: &Path) -> Option<PathBuf> {
    let is_path = value.value.contains(['/', '\\']) || Path::new(&value.value).is_absolute();
    let candidates: Vec<PathBuf> = if is_path {
        vec![resolve_path(value, cwd)]
    } else {
        std::env::var_os("PATH")
            .map(|p| {
                std::env::split_paths(&p)
                    .map(|dir| dir.join(&value.value))
                    .collect()
            })
            .unwrap_or_default()
    };
    candidates.into_iter().find_map(|candidate| {
        if candidate.is_file() {
            return Some(candidate);
        }
        let suffix = std::env::consts::EXE_SUFFIX;
        if suffix.is_empty() || candidate.extension().is_some() {
            return None;
        }
        let mut with_suffix = candidate.into_os_string();
        with_suffix.push(suffix);
        let with_suffix = PathBuf::from(with_suffix);
        with_suffix.is_file().then_some(with_suffix)
    })
}

pub fn is_tarn(wrapper: &str) -> bool {
    Path::new(wrapper)
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("tarn"))
}
