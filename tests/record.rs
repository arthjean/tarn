#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

use common::{BUILD_DIR_ID, Run, Sandbox, now_unix, unix_of_rfc3339};
use serde_json::Value;

fn p(path: &Path) -> String {
    path.display().to_string()
}

fn args_for(sb: &Sandbox, own: &str, deps: &[&str]) -> Vec<String> {
    let own_dir = sb.unit(BUILD_DIR_ID, own);
    let mut args = vec![
        "--crate-name".to_owned(),
        "app".to_owned(),
        "--out-dir".to_owned(),
        p(&own_dir.join("out")),
    ];
    for dep in deps {
        let dir = sb.unit(BUILD_DIR_ID, dep);
        args.push("-L".to_owned());
        args.push(format!("dependency={}", p(&dir.join("out"))));
    }
    args
}

fn units(sb: &Sandbox) -> Vec<Value> {
    let r = sb.run(&["api", "call", "units.list", "--json"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    r.json()["units"].as_array().unwrap().clone()
}

fn unit<'a>(list: &'a [Value], name: &str) -> &'a Value {
    list.iter()
        .find(|u| u["unit"] == name)
        .unwrap_or_else(|| panic!("{name} not listed: {list:?}"))
}

fn age_secs(u: &Value) -> i64 {
    now_unix() - unix_of_rfc3339(u["last_referenced"].as_str().unwrap())
}

fn worktrees(sb: &Sandbox) -> Vec<Value> {
    let r = sb.run(&["api", "call", "worktrees.list", "--json"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    r.json()["worktrees"].as_array().unwrap().clone()
}

#[test]
fn a_member_compilation_maps_its_build_dir_to_the_walk_up_workspace_root() {
    let sb = Sandbox::new("rec-root");
    let ws = sb.workspace("wt-a");
    let args = args_for(&sb, "debug/build/app/1111", &[]);
    let r = sb.compile(Some(&ws.join("app")), &args);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.is_empty() && r.stderr.is_empty());
    let list = worktrees(&sb);
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["build_dir"], p(&sb.build_dir(BUILD_DIR_ID)));
    assert_eq!(list[0]["workspace_roots"], serde_json::json!([p(&ws)]));
    assert_eq!(list[0]["state"], "active");
}

#[test]
fn walk_up_stops_at_the_git_directory() {
    let sb = Sandbox::new("rec-git");
    let outer = sb.work().join("outer");
    let repo = outer.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("crate")).unwrap();
    std::fs::write(outer.join("Cargo.lock"), "").unwrap();
    let args = args_for(&sb, "debug/build/app/1111", &[]);
    sb.compile(Some(&repo.join("crate")), &args);
    assert_eq!(worktrees(&sb)[0]["workspace_roots"], serde_json::json!([]));
}

#[test]
fn a_registry_dependency_records_no_workspace_root() {
    let sb = Sandbox::new("rec-registry");
    let krate = sb
        .cargo_home()
        .join("registry/src/index.crates.io-1949cf8c6b5b557f/serde-1.0.230");
    std::fs::create_dir_all(&krate).unwrap();
    std::fs::write(krate.join("Cargo.lock"), "version = 4\n").unwrap();
    let args = args_for(&sb, "debug/build/serde/2222", &[]);
    let r = sb.compile(Some(&krate), &args);
    assert_eq!(r.code, 0);
    let list = worktrees(&sb);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["workspace_roots"], serde_json::json!([]));
    assert!(list[0]["last_compilation"].is_string());
}

#[test]
fn own_unit_and_named_units_are_referenced_within_the_last_minute() {
    let sb = Sandbox::new("rec-units");
    let ws = sb.workspace("wt");
    let mut args = args_for(&sb, "debug/build/app/1111", &["debug/build/dep/2222"]);
    let ext = sb.unit(BUILD_DIR_ID, "debug/build/pm/3333");
    args.push("--extern".into());
    args.push(format!("pm={}", p(&ext.join("out").join("pm-3333.dll"))));
    args.push("--extern".into());
    args.push("proc_macro".into());
    let native = sb.unit(BUILD_DIR_ID, "debug/build/ring/4444");
    args.push(format!("-Lnative={}", p(&native.join("out"))));
    sb.compile(Some(&ws.join("app")), &args);

    let list = units(&sb);
    let own = unit(&list, "debug/build/app/1111");
    assert_eq!(own["evidence"], "compilation");
    assert_eq!(own["package"], "app");
    assert!(age_secs(own) <= 60, "{own}");
    for named in [
        "debug/build/dep/2222",
        "debug/build/pm/3333",
        "debug/build/ring/4444",
    ] {
        let u = unit(&list, named);
        assert_eq!(u["evidence"], "arguments", "{u}");
        assert!(age_secs(u) <= 60, "{u}");
    }
}

#[test]
fn arguments_in_a_cargo_response_file_are_read() {
    let sb = Sandbox::new("rec-argfile");
    let args = args_for(&sb, "debug/build/app/1111", &["debug/build/dep/2222"]);
    let file = sb.dir.join("cargo-argfile.test");
    std::fs::write(&file, args.join("\n") + "\n").unwrap();
    sb.compile(None, &[format!("@{}", p(&file))]);
    let list = units(&sb);
    assert_eq!(
        unit(&list, "debug/build/app/1111")["evidence"],
        "compilation"
    );
    assert_eq!(unit(&list, "debug/build/dep/2222")["evidence"], "arguments");
}

#[test]
fn twice_the_cpu_count_of_concurrent_wrappers_are_all_recorded() {
    let sb = Sandbox::new("rec-conc");
    let n = 2 * std::thread::available_parallelism().unwrap().get();
    let commands: Vec<Vec<String>> = (0..n)
        .map(|i| {
            args_for(
                &sb,
                &format!("debug/build/pkg{i}/{i:04x}"),
                &["debug/build/shared/ffff"],
            )
        })
        .collect();
    let children: Vec<_> = commands
        .iter()
        .map(|args| {
            let mut cmd = Command::new(common::tarn_exe());
            sb.isolate(&mut cmd);
            cmd.arg(common::fake_rustc(&sb)).args(args);
            cmd.spawn().unwrap()
        })
        .collect();
    for mut c in children {
        assert!(c.wait().unwrap().success());
    }
    let list = units(&sb);
    for i in 0..n {
        let u = unit(&list, &format!("debug/build/pkg{i}/{i:04x}"));
        assert_eq!(u["evidence"], "compilation", "{u}");
    }
    assert_eq!(
        unit(&list, "debug/build/shared/ffff")["evidence"],
        "arguments"
    );
    let status = sb.run(&["status", "--json"]).json();
    assert_eq!(status["errors_total"], 0, "{status}");
}

#[test]
fn a_build_dir_outside_the_tarn_root_records_nothing() {
    let sb = Sandbox::new("rec-outside");
    let ws = sb.workspace("wt");
    let outside = sb
        .dir
        .join("elsewhere/ab/cdef0123456789/debug/build/app/1111");
    std::fs::create_dir_all(outside.join("out")).unwrap();
    let args = vec!["--out-dir".to_owned(), p(&outside.join("out"))];
    let r = sb.compile(Some(&ws.join("app")), &args);
    assert_eq!(r.code, 0);
    assert!(units(&sb).is_empty());
    assert!(worktrees(&sb).is_empty());
}

#[test]
fn a_failing_record_leaves_the_exit_code_unchanged_and_counts_an_error() {
    let sb = Sandbox::new("rec-fail");
    let args = args_for(&sb, "debug/build/app/1111", &[]);
    std::fs::write(sb.root().join("spool"), b"not a directory").unwrap();
    for code in ["0", "9"] {
        let mut cmd = Command::new(common::tarn_exe());
        sb.isolate(&mut cmd);
        cmd.arg(common::fake_rustc(&sb))
            .args(&args)
            .env("FAKE_EXIT", code)
            .env("FAKE_STDOUT", "rustc says hi");
        let r = Run::from(cmd.output().unwrap());
        assert_eq!(r.code.to_string(), code);
        assert_eq!(r.stdout.trim_end(), "rustc says hi");
        assert!(r.stderr.is_empty(), "{}", r.stderr);
    }
    let log = std::fs::read_to_string(sb.root().join("errors.log")).unwrap();
    assert_eq!(log.lines().count(), 2, "{log}");
}

fn set_times(file: &Path, accessed: SystemTime, modified: SystemTime) {
    let f = std::fs::OpenOptions::new().write(true).open(file).unwrap();
    f.set_times(
        std::fs::FileTimes::new()
            .set_accessed(accessed)
            .set_modified(modified),
    )
    .unwrap();
}

fn reads_move_access_times(dir: &Path) -> bool {
    let probe = dir.join("atime-probe");
    std::fs::write(&probe, b"probe").unwrap();
    let old = SystemTime::now() - Duration::from_secs(3 * 86_400);
    set_times(&probe, old - Duration::from_secs(1), old);
    std::fs::read(&probe).unwrap();
    let accessed = std::fs::metadata(&probe).unwrap().accessed().unwrap();
    let _ = std::fs::remove_file(&probe);
    accessed > old
}

#[test]
fn a_unit_never_named_in_arguments_follows_atime_arming() {
    let sb = Sandbox::new("rec-atime");
    if !reads_move_access_times(&sb.dir) {
        println!(
            "skipped: reads do not move access times on this volume, so atime arming is inert"
        );
        return;
    }
    let run_unit = sb.unit(BUILD_DIR_ID, "debug/build/app/5555");
    let fp = run_unit.join("fingerprint/run-build-script-build-script-build");
    std::fs::write(&fp, b"0123456789abcdef").unwrap();
    let two_days_ago = SystemTime::now() - Duration::from_secs(2 * 86_400);
    set_times(&fp, two_days_ago, two_days_ago);

    let first = units(&sb);
    let u = unit(&first, "debug/build/app/5555");
    assert_eq!(u["evidence"], "fingerprint");
    let age = age_secs(u);
    assert!((2 * 86_400 - 60..=2 * 86_400 + 60).contains(&age), "{u}");
    let meta = std::fs::metadata(&fp).unwrap();
    assert!(
        meta.accessed().unwrap() < meta.modified().unwrap(),
        "listing arms the fingerprint"
    );

    std::fs::read(&fp).unwrap();
    let second = units(&sb);
    let u = unit(&second, "debug/build/app/5555");
    assert_eq!(u["evidence"], "fingerprint");
    assert!(age_secs(u) <= 60, "a read moved last_referenced: {u}");
    let modified = std::fs::metadata(&fp).unwrap().modified().unwrap();
    assert!(modified < SystemTime::now() - Duration::from_secs(86_400));
}

#[test]
fn a_fingerprint_cargo_writes_just_after_the_compilation_keeps_the_compilation_evidence() {
    let sb = Sandbox::new("rec-lag");
    let ws = sb.workspace("wt");
    let args = args_for(&sb, "debug/build/app/1111", &[]);
    sb.compile(Some(&ws.join("app")), &args);
    let fp = sb
        .unit(BUILD_DIR_ID, "debug/build/app/1111")
        .join("fingerprint/bin-app");
    std::fs::write(&fp, b"0123456789abcdef").unwrap();
    let written = SystemTime::now() + Duration::from_secs(2);
    set_times(&fp, written, written);
    for _ in 0..2 {
        let list = units(&sb);
        assert_eq!(
            unit(&list, "debug/build/app/1111")["evidence"],
            "compilation"
        );
    }
}

fn spool_files(sb: &Sandbox) -> Vec<std::path::PathBuf> {
    match std::fs::read_dir(sb.root().join("spool")) {
        Ok(entries) => entries.flatten().map(|e| e.path()).collect(),
        Err(_) => Vec::new(),
    }
}

#[test]
fn a_compilation_waits_in_the_spool_until_a_reader_ingests_it() {
    let sb = Sandbox::new("rec-spool");
    let ws = sb.workspace("wt");
    let args = args_for(&sb, "debug/build/app/1111", &["debug/build/dep/2222"]);
    sb.compile(Some(&ws.join("app")), &args);
    assert_eq!(spool_files(&sb).len(), 1);
    assert!(!sb.root().join("index.sqlite").exists());
    let list = units(&sb);
    assert_eq!(
        unit(&list, "debug/build/app/1111")["evidence"],
        "compilation"
    );
    assert!(spool_files(&sb).is_empty());
    assert_eq!(
        worktrees(&sb)[0]["workspace_roots"],
        serde_json::json!([p(&ws)])
    );
}

#[test]
fn an_unfinished_spool_record_is_kept_until_it_is_stale() {
    let sb = Sandbox::new("rec-partial");
    let spool = sb.root().join("spool");
    std::fs::create_dir_all(&spool).unwrap();
    let fresh = spool.join("1-1.rec");
    std::fs::write(&fresh, br#"{"build_dir":"ab/cdef0123456789""#).unwrap();
    let interrupted = spool.join("2-2.rec");
    std::fs::write(&interrupted, b"").unwrap();
    let cut = spool.join("3-3.rec");
    std::fs::write(&cut, br#"{"build_dir":"ab/cdef0123456789""#).unwrap();
    let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
    set_times(&interrupted, two_hours_ago, two_hours_ago);
    set_times(&cut, two_hours_ago, two_hours_ago);
    assert!(units(&sb).is_empty());
    assert!(fresh.exists());
    assert!(!interrupted.exists());
    assert!(!cut.exists());
    let status = sb.run(&["status", "--json"]).json();
    assert_eq!(status["errors_total"], 1, "{status}");
}
