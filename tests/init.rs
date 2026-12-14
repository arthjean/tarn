//! US-006 (`tarn init`) and US-007 (size-reduction profile).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use common::{Run, Sandbox, tarn_exe};
use toml_edit::DocumentMut;

fn read_doc(sb: &Sandbox) -> DocumentMut {
    std::fs::read_to_string(sb.cargo_config())
        .unwrap()
        .parse()
        .unwrap()
}

fn backups(sb: &Sandbox) -> Vec<PathBuf> {
    std::fs::read_dir(sb.cargo_home())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .contains(".tarn-backup-")
        })
        .collect()
}

const ORIGINAL: &str = "# my settings\n[build]\njobs = 8\n\n[net]\nretry = 3\n";

#[test]
fn check_prints_the_toml_and_changes_nothing() {
    let sb = Sandbox::new("in-check");
    sb.write_cargo_config(ORIGINAL);
    let r = sb.run(&["init", "--check"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.contains("rustc-wrapper = "), "{}", r.stdout);
    assert!(r.stdout.contains("{workspace-path-hash}"));
    assert!(
        r.stdout.contains("jobs = 8"),
        "the preview is the whole file"
    );
    assert_eq!(
        std::fs::read_to_string(sb.cargo_config()).unwrap(),
        ORIGINAL
    );
    assert!(backups(&sb).is_empty());
    assert!(!sb.root().exists());
}

#[test]
fn yes_sets_wrapper_and_build_dir_and_removes_target_dir_with_a_backup() {
    let sb = Sandbox::new("in-yes");
    let shared = sb.dir.join("shared-target");
    std::fs::create_dir_all(shared.join("debug")).unwrap();
    std::fs::write(shared.join("debug/blob"), vec![7u8; 12345]).unwrap();
    let original = format!(
        "[build]\ntarget-dir = {:?}\njobs = 8\n",
        shared.display().to_string()
    );
    sb.write_cargo_config(&original);

    let r = sb.run(&["init", "--yes"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let doc = read_doc(&sb);
    let wrapper = PathBuf::from(doc["build"]["rustc-wrapper"].as_str().unwrap());
    assert_eq!(
        wrapper.canonicalize().unwrap(),
        tarn_exe().canonicalize().unwrap()
    );
    assert_eq!(
        doc["build"]["build-dir"].as_str().unwrap(),
        format!("{}/build/{{workspace-path-hash}}", sb.root().display())
    );
    assert!(doc["build"].get("target-dir").is_none());
    assert_eq!(
        doc["build"]["jobs"].as_integer(),
        Some(8),
        "other keys kept"
    );

    let b = backups(&sb);
    assert_eq!(b.len(), 1);
    assert_eq!(std::fs::read_to_string(&b[0]).unwrap(), original);

    assert!(
        r.stdout.contains("12345 bytes"),
        "size printed:\n{}",
        r.stdout
    );
    let next = r.next().unwrap();
    assert!(
        next.contains("Remove-Item") || next.starts_with("rm -rf"),
        "deletion command: {next}"
    );
    assert!(next.contains(&shared.display().to_string()));
    assert!(shared.join("debug/blob").exists(), "tarn never deletes it");
}

#[test]
fn without_terminal_or_yes_nothing_changes_and_exit_1() {
    let sb = Sandbox::new("in-noterm");
    sb.write_cargo_config(ORIGINAL);
    // Test processes run with a null stdin: no terminal.
    let r = Run::from(
        sb.tarn(&["init"])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap(),
    );
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("confirmation_required"), "{}", r.stderr);
    assert_eq!(
        std::fs::read_to_string(sb.cargo_config()).unwrap(),
        ORIGINAL
    );
    assert!(backups(&sb).is_empty());
}

#[test]
fn second_run_is_byte_identical() {
    let sb = Sandbox::new("in-twice");
    sb.write_cargo_config(ORIGINAL);
    assert_eq!(sb.run(&["init", "--yes"]).code, 0);
    let first = std::fs::read(sb.cargo_config()).unwrap();
    let r = sb.run(&["init", "--yes"]);
    assert_eq!(r.code, 0);
    assert_eq!(std::fs::read(sb.cargo_config()).unwrap(), first);
    assert_eq!(backups(&sb).len(), 1, "no change, no new backup");
    assert!(r.lines()[0].contains("already configured"));
}

#[test]
fn foreign_wrapper_is_refused() {
    let sb = Sandbox::new("in-foreign");
    let original = "[build]\nrustc-wrapper = \"sccache\"\n";
    sb.write_cargo_config(original);
    let r = sb.run(&["init", "--yes"]);
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("sccache"), "{}", r.stderr);
    assert!(r.stderr.contains("foreign_wrapper"));
    assert_eq!(
        std::fs::read_to_string(sb.cargo_config()).unwrap(),
        original
    );
    assert!(backups(&sb).is_empty());
}

#[test]
fn doctor_exits_0_after_init() {
    let sb = Sandbox::new("in-doctor");
    sb.write_cargo_config("[build]\ntarget-dir = \"C:/shared\"\n");
    assert_eq!(sb.run(&["doctor"]).code, 1);
    assert_eq!(sb.run(&["init", "--yes"]).code, 0);
    let r = sb.run(&["doctor", "--json"]);
    assert_eq!(r.code, 0, "{}", r.stdout);
    assert_eq!(r.json()["errors"], 0);
}

// ---------- two-worktree reproduction (Problem Statement, US-006, EP-001 DoD) ----------

fn make_worktree(dir: &Path, message: &str) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.rs"),
        format!("fn main() {{ println!(\"{message}\"); }}\n"),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join(".git")).unwrap();
}

/// Give every file of a worktree an mtime in the past, as a checkout of an
/// older commit would.
fn age(dir: &Path) {
    let past = SystemTime::now() - Duration::from_secs(3600);
    for f in ["Cargo.toml", "src/main.rs"] {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(dir.join(f))
            .unwrap();
        file.set_modified(past).unwrap();
    }
}

fn cargo(sb: &Sandbox, dir: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new("cargo");
    sb.isolate(&mut cmd);
    cmd.current_dir(dir).args(args).arg("--offline");
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "cargo {args:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn run_app(sb: &Sandbox, dir: &Path, target: &Path) -> String {
    let exe = target
        .join("debug")
        .join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let _ = dir;
    let out = Command::new(&exe).current_dir(sb.work()).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn two_worktrees_each_run_their_own_code_after_init() {
    let sb = Sandbox::new("in-repro");
    let a = sb.work().join("wt-a");
    let b = sb.work().join("wt-b");
    make_worktree(&a, "from A");
    make_worktree(&b, "from B");
    age(&b);

    // Control: a shared target-dir reproduces the stale-artifact bug.
    let shared = sb.dir.join("shared-target");
    sb.write_cargo_config(&format!(
        "[build]\ntarget-dir = {:?}\n",
        shared.display().to_string()
    ));
    cargo(&sb, &a, &["build"]);
    assert_eq!(run_app(&sb, &a, &shared), "from A");
    cargo(&sb, &b, &["build"]);
    assert_eq!(
        run_app(&sb, &b, &shared),
        "from A",
        "control: the shared target-dir should serve A's binary to B"
    );

    // With tarn: each worktree gets its own build-dir, through the wrapper.
    let init = sb.run(&["init", "--yes"]);
    assert_eq!(init.code, 0, "{}", init.stderr);
    let out_a = cargo(&sb, &a, &["build", "-v"]);
    cargo(&sb, &b, &["build"]);
    assert_eq!(run_app(&sb, &a, &a.join("target")), "from A");
    assert_eq!(run_app(&sb, &b, &b.join("target")), "from B");

    // Proof that compilations went through tarn into managed build-dirs.
    let verbose = String::from_utf8_lossy(&out_a.stderr);
    assert!(
        verbose.contains("tarn"),
        "rustc ran through the wrapper:\n{verbose}"
    );
    // {workspace-path-hash} expands to two levels: build/<2 hex>/<14 hex>.
    let build_dirs: Vec<PathBuf> = std::fs::read_dir(sb.root().join("build"))
        .unwrap()
        .flatten()
        .flat_map(|prefix| std::fs::read_dir(prefix.path()).unwrap().flatten())
        .map(|e| e.path())
        .collect();
    assert_eq!(
        build_dirs.len(),
        2,
        "one build-dir per worktree: {:?}",
        build_dirs.iter().map(|e| e.file_name()).collect::<Vec<_>>()
    );
    assert_eq!(sb.run(&["doctor"]).code, 0);
}

// ---------- US-007 ----------

/// US-008 marked A5 true: the preview offers both debuginfo settings, on any
/// cargo the tool supports (they do not depend on trim-paths).
#[test]
fn a5_true_preview_includes_debug_settings() {
    let sb = Sandbox::new("in-a5");
    let r = sb.run_with_cargo("1.100.1", &["init", "--check"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stdout
            .contains("[profile.dev]\ndebug = \"line-tables-only\""),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout
            .contains("[profile.dev.package.\"*\"]\ndebug = false"),
        "{}",
        r.stdout
    );
    // Applied, Cargo accepts the result: a real build succeeds through it.
    let applied = sb.run(&["init", "--yes"]);
    assert_eq!(applied.code, 0, "{}", applied.stderr);
    let wt = sb.work().join("wt");
    make_worktree(&wt, "a5");
    let out = cargo(&sb, &wt, &["build"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("Finished"));
}

#[test]
fn trim_paths_offered_on_cargo_1_101() {
    let sb = Sandbox::new("in-trim");
    let r = sb.run_with_cargo("1.101.0", &["init", "--check"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.contains("[profile.dev]"), "{}", r.stdout);
    assert!(r.stdout.contains("trim-paths = \"all\""));
}

#[test]
fn trim_paths_omitted_on_cargo_1_100_with_a_reason() {
    let sb = Sandbox::new("in-notrim");
    let r = sb.run_with_cargo("1.100.1", &["init", "--check"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(!r.stdout.contains("trim-paths ="), "{}", r.stdout);
    assert!(
        r.stdout.contains("trim-paths: needs cargo 1.101.0"),
        "{}",
        r.stdout
    );
}

#[test]
fn no_trim_paths_flag_writes_none() {
    let sb = Sandbox::new("in-notrimflag");
    let r = sb.run_with_cargo("1.101.0", &["init", "--yes", "--no-trim-paths"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let text = std::fs::read_to_string(sb.cargo_config()).unwrap();
    assert!(!text.contains("trim-paths"), "{text}");
}

#[test]
fn keep_debuginfo_writes_no_debug_key() {
    let sb = Sandbox::new("in-keepdebug");
    let r = sb.run_with_cargo("1.101.0", &["init", "--yes", "--keep-debuginfo"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let text = std::fs::read_to_string(sb.cargo_config()).unwrap();
    assert!(!text.contains("debug ="), "{text}");
    assert!(r.stdout.contains("skipped (--keep-debuginfo)"));
}

#[test]
fn user_profile_keys_are_kept_and_named() {
    let sb = Sandbox::new("in-kept");
    sb.write_cargo_config("[profile.dev]\ntrim-paths = false\n");
    let r = sb.run_with_cargo("1.101.0", &["init", "--yes"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let doc = read_doc(&sb);
    assert_eq!(doc["profile"]["dev"]["trim-paths"].as_bool(), Some(false));
    assert!(
        r.stdout.contains("kept [profile.dev] trim-paths = false"),
        "{}",
        r.stdout
    );
}

#[test]
fn refuses_to_register_a_binary_inside_the_removed_target_dir() {
    let sb = Sandbox::new("in-selfdir");
    let shared = sb.dir.join("shared-target");
    let bin = shared.join("debug");
    std::fs::create_dir_all(&bin).unwrap();
    let copy = bin.join(format!("tarn{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(tarn_exe(), &copy).unwrap();
    let original = format!("[build]\ntarget-dir = {:?}\n", shared.display().to_string());
    sb.write_cargo_config(&original);

    let mut cmd = Command::new(&copy);
    sb.isolate(&mut cmd);
    let check = Run::from(cmd.args(["init", "--check"]).output().unwrap());
    assert_eq!(check.code, 0);
    assert!(
        check.stdout.contains("warning: this tarn binary lives in"),
        "{}",
        check.stdout
    );

    let mut cmd = Command::new(&copy);
    sb.isolate(&mut cmd);
    let r = Run::from(cmd.args(["init", "--yes"]).output().unwrap());
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("binary_in_target_dir"), "{}", r.stderr);
    assert_eq!(
        std::fs::read_to_string(sb.cargo_config()).unwrap(),
        original
    );
}

#[test]
fn wrapper_from_the_environment_is_refused() {
    let sb = Sandbox::new("in-envwrapper");
    sb.write_cargo_config(ORIGINAL);
    for var in ["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER"] {
        let mut cmd = sb.tarn(&["init", "--yes"]);
        cmd.env(var, "sccache");
        let r = Run::from(cmd.output().unwrap());
        assert_eq!(r.code, 1, "{var}: {}", r.stdout);
        assert!(r.stderr.contains("foreign_wrapper"), "{var}: {}", r.stderr);
        assert!(r.stderr.contains(var), "{}", r.stderr);
        assert_eq!(
            std::fs::read_to_string(sb.cargo_config()).unwrap(),
            ORIGINAL
        );
        assert!(backups(&sb).is_empty());
    }
}

/// Dotfile managers link `~/.cargo/config.toml` to a file they track: init
/// edits that file and keeps the link.
#[test]
fn symlinked_config_is_edited_through_the_link() {
    let sb = Sandbox::new("in-symlink");
    let tracked = sb.dir.join("dotfiles").join("cargo.toml");
    std::fs::create_dir_all(tracked.parent().unwrap()).unwrap();
    std::fs::write(&tracked, ORIGINAL).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&tracked, sb.cargo_config()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&tracked, sb.cargo_config()).unwrap();

    let r = sb.run(&["init", "--yes"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let meta = std::fs::symlink_metadata(sb.cargo_config()).unwrap();
    assert!(meta.file_type().is_symlink(), "the link is kept");
    let text = std::fs::read_to_string(&tracked).unwrap();
    assert!(text.contains("rustc-wrapper"), "{text}");
    assert!(text.contains("jobs = 8"));
    let b = backups(&sb);
    assert_eq!(b.len(), 1);
    assert_eq!(std::fs::read_to_string(&b[0]).unwrap(), ORIGINAL);
}

/// A binary inside Cargo build output disappears with `cargo clean`, after
/// which every build fails to start the wrapper.
#[test]
fn binary_in_cargo_build_output_is_flagged() {
    let sb = Sandbox::new("in-buildout");
    let out = sb.dir.join("proj-target").join("debug");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join(".cargo-lock"), "").unwrap();
    let copy = out.join(format!("tarn{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(tarn_exe(), &copy).unwrap();
    let mut cmd = Command::new(&copy);
    sb.isolate(&mut cmd);
    let r = Run::from(cmd.args(["init", "--check"]).output().unwrap());
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stdout.contains("lives in Cargo build output"),
        "{}",
        r.stdout
    );
}
