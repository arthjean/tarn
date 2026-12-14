use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::cargo_config;
use crate::config;
use crate::index::{self, Compilation};
use crate::managed;
use crate::time;

const LIBRARY_KINDS: &[&str] = &["dependency=", "crate=", "native=", "framework=", "all="];

pub fn expand(args: &[OsString]) -> Vec<String> {
    let mut out = Vec::new();
    for arg in args {
        let text = arg.to_string_lossy();
        if let Some(file) = text.strip_prefix('@')
            && let Ok(content) = std::fs::read_to_string(file)
        {
            out.extend(content.lines().map(str::to_owned));
            continue;
        }
        out.push(text.into_owned());
    }
    out
}

fn out_dir(args: &[String]) -> Option<&str> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--out-dir" {
            return iter.next().map(String::as_str);
        }
        if let Some(v) = arg.strip_prefix("--out-dir=") {
            return Some(v);
        }
    }
    None
}

fn library_path(value: &str) -> &str {
    LIBRARY_KINDS
        .iter()
        .find_map(|k| value.strip_prefix(k))
        .unwrap_or(value)
}

pub fn referenced_paths(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "-L" {
            if let Some(v) = iter.next() {
                out.push(library_path(v));
            }
        } else if let Some(v) = arg.strip_prefix("-L") {
            out.push(library_path(v));
        } else if arg == "--extern"
            && let Some((_, path)) = iter.next().and_then(|v| v.split_once('='))
        {
            out.push(path);
        }
    }
    out
}

pub fn compilation(
    root: &Path,
    args: &[String],
    manifest_dir: Option<&Path>,
) -> Option<Compilation> {
    let own = managed::locate(root, out_dir(args)?)?;
    let own_unit = managed::unit_of(&own.rest)?;
    let mut named_units: Vec<(String, String)> = Vec::new();
    for path in referenced_paths(args) {
        let Some(found) = managed::locate(root, path) else {
            continue;
        };
        let Some(unit) = managed::unit_of(&found.rest) else {
            continue;
        };
        let entry = (found.build_dir, unit);
        if (entry.0 != own.build_dir || entry.1 != own_unit) && !named_units.contains(&entry) {
            named_units.push(entry);
        }
    }
    let cargo_home = cargo_config::cargo_home();
    let workspace_root = manifest_dir
        .and_then(|m| managed::workspace_root(m, cargo_home.as_deref()))
        .map(|p| p.display().to_string());
    Some(Compilation {
        build_dir: own.build_dir,
        own_unit,
        named_units,
        workspace_root,
        at: time::now(),
    })
}

pub struct Pending {
    root: PathBuf,
    compilation: Compilation,
    file: std::io::Result<File>,
}

pub fn prepare(args: &[OsString]) -> Option<Pending> {
    let expanded = expand(args);
    out_dir(&expanded)?;
    let root = config::root().ok()?;
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let compilation = compilation(&root, &expanded, manifest_dir.as_deref())?;
    let file = create_spool_file(&root);
    Some(Pending {
        root,
        compilation,
        file,
    })
}

impl Pending {
    pub fn commit(mut self) {
        self.compilation.at = time::now();
        let written = self.file.and_then(|mut f| {
            let mut line = serde_json::to_vec(&self.compilation)?;
            line.push(b'\n');
            f.write_all(&line)
        });
        if let Err(e) = written {
            index::log_error(
                &self.root,
                &format!("record {}: {}", self.compilation.own_unit, e),
            );
        }
    }
}

fn create_spool_file(root: &Path) -> std::io::Result<File> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let file = index::spool_dir(root).join(format!("{}-{nanos}.rec", std::process::id()));
    let create = || {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
    };
    match create() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(index::spool_dir(root))?;
            create()
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_units_from_cargo_arguments() {
        let root = Path::new("C:/t");
        let args: Vec<String> = [
            "--crate-name",
            "app",
            "--out-dir",
            "C:/t/build/07\\2f4d\\debug\\build\\app/f2c1\\out",
            "-L",
            "dependency=C:/t/build/07\\2f4d\\debug\\build\\dep/8eab\\out",
            "-Lnative=C:/t/build/07/2f4d/debug/build/ring/99aa/out",
            "-L",
            "native=D:/elsewhere/lib",
            "--extern",
            "dep=C:/t/build/07\\2f4d\\debug\\build\\dep/8eab\\out\\libdep-8eab.rlib",
            "--extern",
            "proc_macro",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let c = compilation(root, &args, None).unwrap();
        assert_eq!(c.build_dir, "07/2f4d");
        assert_eq!(c.own_unit, "debug/build/app/f2c1");
        assert_eq!(
            c.named_units,
            vec![
                ("07/2f4d".to_owned(), "debug/build/dep/8eab".to_owned()),
                ("07/2f4d".to_owned(), "debug/build/ring/99aa".to_owned()),
            ]
        );
        let outside = vec![
            "--out-dir".to_owned(),
            "D:/other/debug/build/a/b/out".to_owned(),
        ];
        assert!(compilation(root, &outside, None).is_none());
    }
}
