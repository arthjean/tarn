//! The installed cargo, as found on PATH.

use std::process::Command;

/// A `major.minor.patch` version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// The first cargo with the per-unit build-dir layout tarn parses.
pub const MIN_CARGO: Version = Version(1, 100, 0);
/// The first stable cargo with `trim-paths` (A4).
pub const TRIM_PATHS_CARGO: Version = Version(1, 101, 0);

#[derive(Debug, Clone)]
pub enum Cargo {
    /// `cargo` could not be started.
    Missing(String),
    /// `cargo -V` ran but its output was not understood.
    Unknown(String),
    Found(Version),
}

/// Parse `cargo 1.100.1 (3acc79c0c 2026-11-05)` and pre-release variants
/// such as `cargo 1.101.0-beta.3 (...)`.
pub fn parse_version(output: &str) -> Option<Version> {
    let word = output.split_whitespace().nth(1)?;
    let core = word.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u32>().ok());
    Some(Version(parts.next()??, parts.next()??, parts.next()??))
}

/// Run `cargo -V`.
pub fn cargo() -> Cargo {
    match Command::new("cargo").arg("-V").output() {
        Err(e) => Cargo::Missing(e.to_string()),
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            match parse_version(&text) {
                Some(v) if out.status.success() => Cargo::Found(v),
                _ => Cargo::Unknown(text.trim().to_owned()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cargo_versions() {
        assert_eq!(
            parse_version("cargo 1.100.1 (3acc79c0c 2026-11-05)"),
            Some(Version(1, 100, 1))
        );
        assert_eq!(
            parse_version("cargo 1.101.0-nightly (abc 2026-12-01)"),
            Some(Version(1, 101, 0))
        );
        assert_eq!(parse_version("garbage"), None);
        assert!(Version(1, 99, 9) < MIN_CARGO);
    }
}
