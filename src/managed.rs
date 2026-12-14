use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::doctor::path_starts_with;
use crate::time;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub build_dir: String,
    pub rest: Vec<String>,
}

fn normalized(path: &str) -> String {
    path.replace('\\', "/").trim_end_matches('/').to_owned()
}

fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn build_root(root: &Path) -> PathBuf {
    root.join("build")
}

pub fn build_dir_path(root: &Path, id: &str) -> PathBuf {
    id.split('/')
        .fold(build_root(root), |path, part| path.join(part))
}

pub fn locate(root: &Path, path: &str) -> Option<Located> {
    let base = build_root(root);
    if !path_starts_with(path, &base) {
        return None;
    }
    let prefix_len = normalized(&base.display().to_string()).len();
    let full = normalized(path);
    let tail = full.get(prefix_len..)?;
    let parts: Vec<String> = tail
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .map(str::to_owned)
        .collect();
    let [first, second, rest @ ..] = parts.as_slice() else {
        return None;
    };
    if first.len() != 2 || !is_hex(first) || !is_hex(second) {
        return None;
    }
    Some(Located {
        build_dir: format!("{first}/{second}"),
        rest: rest.to_vec(),
    })
}

pub fn unit_of(rest: &[String]) -> Option<String> {
    let i = (1..rest.len()).find(|&i| rest[i] == "build" && rest.len() >= i + 3)?;
    Some(rest[..i + 3].join("/"))
}

pub fn incremental_of(rest: &[String]) -> Option<String> {
    let i = (1..rest.len()).find(|&i| rest[i] == "incremental" && rest.len() >= i + 2)?;
    Some(rest[..i + 2].join("/"))
}

pub fn package_of(unit: &str) -> String {
    let parts: Vec<&str> = unit.split('/').collect();
    parts
        .len()
        .checked_sub(2)
        .and_then(|i| parts.get(i))
        .map(|s| (*s).to_owned())
        .unwrap_or_default()
}

pub fn workspace_root(manifest_dir: &Path, cargo_home: Option<&Path>) -> Option<PathBuf> {
    if let Some(home) = cargo_home
        && path_starts_with(&manifest_dir.display().to_string(), home)
    {
        return None;
    }
    for dir in manifest_dir.ancestors() {
        if dir.join("Cargo.lock").is_file() {
            return Some(dir.to_path_buf());
        }
        if dir.join(".git").exists() {
            return None;
        }
    }
    None
}

fn child_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

fn name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn scan_build_dirs(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for first in child_dirs(&build_root(root)) {
        let a = name(&first);
        if a.len() != 2 || !is_hex(&a) {
            continue;
        }
        for second in child_dirs(&first) {
            let b = name(&second);
            if is_hex(&b) {
                out.push(format!("{a}/{b}"));
            }
        }
    }
    out
}

fn profile_dirs(build_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for child in child_dirs(build_dir) {
        if child.join("build").is_dir() {
            out.push(child);
            continue;
        }
        out.extend(
            child_dirs(&child)
                .into_iter()
                .filter(|g| g.join("build").is_dir()),
        );
    }
    out
}

pub fn scan_units(build_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for profile in profile_dirs(build_dir) {
        let Ok(rel) = profile.strip_prefix(build_dir) else {
            continue;
        };
        let rel: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        for package in child_dirs(&profile.join("build")) {
            for unit in child_dirs(&package) {
                let mut parts = rel.clone();
                parts.extend(["build".to_owned(), name(&package), name(&unit)]);
                out.push(parts.join("/"));
            }
        }
    }
    out
}

pub fn unit_dir(build_dir: &Path, unit: &str) -> PathBuf {
    unit.split('/')
        .fold(build_dir.to_path_buf(), |p, s| p.join(s))
}

fn fingerprint_files(unit_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(unit_dir.join("fingerprint")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .collect()
}

pub fn fingerprint_evidence(unit_dir: &Path) -> Option<i64> {
    let files = fingerprint_files(unit_dir);
    if files.is_empty() {
        return std::fs::symlink_metadata(unit_dir)
            .and_then(|m| m.modified())
            .ok()
            .map(time::unix);
    }
    files
        .iter()
        .filter_map(|f| std::fs::symlink_metadata(f).ok())
        .flat_map(|m| [m.accessed().ok(), m.modified().ok()])
        .flatten()
        .map(time::unix)
        .max()
}

#[cfg(windows)]
fn open_for_times(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .open(path)
}

#[cfg(not(windows))]
fn open_for_times(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

pub fn arm(unit_dir: &Path) {
    for file in fingerprint_files(unit_dir) {
        let Ok(meta) = std::fs::symlink_metadata(&file) else {
            continue;
        };
        let (Ok(accessed), Ok(modified)) = (meta.accessed(), meta.modified()) else {
            continue;
        };
        if accessed < modified {
            continue;
        }
        let armed = modified
            .checked_sub(Duration::from_secs(1))
            .unwrap_or(modified);
        if let Ok(f) = open_for_times(&file) {
            let _ = f.set_times(std::fs::FileTimes::new().set_accessed(armed));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn locates_cargo_mixed_separator_paths() {
        let root = Path::new("C:/Users/x/tarn");
        let got = locate(
            root,
            "C:/Users/x/tarn/build/07\\2f4dbab2fd58af\\debug\\build\\app/fc4bbfbe4e6a1539\\out",
        )
        .unwrap();
        assert_eq!(got.build_dir, "07/2f4dbab2fd58af");
        assert_eq!(
            unit_of(&got.rest).as_deref(),
            Some("debug/build/app/fc4bbfbe4e6a1539")
        );
        assert!(locate(root, "C:/Users/x/tarnish/build/07/2f4d/debug").is_none());
        assert!(locate(root, "C:/Users/x/tarn/build/zz/2f4d/debug").is_none());
    }

    #[test]
    fn finds_units_and_incremental_dirs() {
        assert_eq!(
            unit_of(&strings(&[
                "x86_64-pc-windows-msvc",
                "debug",
                "build",
                "dep",
                "ab12",
                "out",
                "libdep.rlib"
            ]))
            .as_deref(),
            Some("x86_64-pc-windows-msvc/debug/build/dep/ab12")
        );
        assert_eq!(
            unit_of(&strings(&["build", "build", "pkg", "h"])).as_deref(),
            Some("build/build/pkg/h")
        );
        assert_eq!(unit_of(&strings(&["debug", "build", "pkg"])), None);
        assert_eq!(
            incremental_of(&strings(&["debug", "incremental", "app-3lf5", "s-1"])).as_deref(),
            Some("debug/incremental/app-3lf5")
        );
        assert_eq!(package_of("debug/build/serde/ab12"), "serde");
    }
}
