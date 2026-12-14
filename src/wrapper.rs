use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, ExitCode};

const SUBCOMMANDS: &[&str] = &["init", "doctor", "config", "help"];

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
    match Command::new(program).args(args).status() {
        Ok(status) => std::process::exit(exit_code(&status)),
        Err(e) => {
            eprintln!("tarn: cannot start {}: {e}", Path::new(program).display());
            ExitCode::from(1)
        }
    }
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
