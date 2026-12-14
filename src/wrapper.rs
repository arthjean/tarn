use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, ExitCode};

use crate::record;

const SUBCOMMANDS: &[&str] = &[
    "init", "doctor", "config", "status", "explain", "api", "help",
];

pub fn is_wrapper_invocation(first: &OsString) -> bool {
    let Some(text) = first.to_str() else {
        return Path::new(first).is_file();
    };
    if text.starts_with('-') || SUBCOMMANDS.contains(&text) {
        return false;
    }
    let path = Path::new(first);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(stem.as_str(), "rustc" | "clippy-driver") || path.is_file()
}

pub fn run(program: &OsString, args: &[OsString]) -> ExitCode {
    let mut rustc = match Command::new(program).args(args).spawn() {
        Ok(child) => child,
        Err(e) => {
            eprintln!("tarn: cannot start {}: {e}", Path::new(program).display());
            return ExitCode::from(1);
        }
    };
    std::panic::set_hook(Box::new(|_| {}));
    let pending = std::panic::catch_unwind(|| record::prepare(args))
        .ok()
        .flatten();
    let code = match rustc.wait() {
        Ok(status) => exit_code(&status),
        Err(e) => {
            eprintln!("tarn: lost {}: {e}", Path::new(program).display());
            1
        }
    };
    if let Some(p) = pending {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.commit()));
    }
    std::process::exit(code)
}

#[cfg(unix)]
fn exit_code(status: &std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(c), _) => c,
        (None, Some(sig)) => 128 + sig,
        _ => 1,
    }
}

#[cfg(not(unix))]
fn exit_code(status: &std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_compiler_paths() {
        assert!(is_wrapper_invocation(&"rustc".into()));
        assert!(is_wrapper_invocation(&"C:\\x\\bin\\rustc.exe".into()));
        assert!(is_wrapper_invocation(&"/x/clippy-driver".into()));
        assert!(!is_wrapper_invocation(&"doctor".into()));
        assert!(!is_wrapper_invocation(&"--help".into()));
        assert!(!is_wrapper_invocation(&"stauts".into()));
    }
}
