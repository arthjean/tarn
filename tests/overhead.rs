#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const RUNS: usize = 200;
const MAX_ABOVE_FLOOR: Duration = Duration::from_millis(1);
static ALONE: Mutex<()> = Mutex::new(());

fn real_rustc() -> PathBuf {
    let out = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .unwrap();
    PathBuf::from(String::from_utf8(out.stdout).unwrap().trim())
        .join("bin")
        .join(format!("rustc{}", std::env::consts::EXE_SUFFIX))
}

fn time(program: &Path, args: &[&Path]) -> Duration {
    time_with(program, args, &[], None)
}

fn time_with(
    program: &Path,
    args: &[&Path],
    extra: &[String],
    sandbox: Option<(&common::Sandbox, &Path)>,
) -> Duration {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .arg("-vV")
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some((sb, manifest_dir)) = sandbox {
        sb.isolate(&mut cmd);
        cmd.env_remove("TARN_ROOT")
            .env("CARGO_MANIFEST_DIR", manifest_dir);
    }
    let start = Instant::now();
    let status = cmd.status().unwrap();
    let elapsed = start.elapsed();
    assert!(status.success());
    elapsed
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

#[test]
fn p50_overhead_of_rustc_vv_stays_at_the_process_floor() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let rustc = real_rustc();
    let tarn = common::tarn_exe();
    let minimal = common::compile_tool("minimal_wrapper", common::MINIMAL_WRAPPER_SRC);
    for _ in 0..5 {
        time(&rustc, &[]);
        time(&tarn, &[&rustc]);
        time(&minimal, &[&rustc]);
    }
    let (mut direct, mut wrapped, mut floor) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..RUNS {
        direct.push(time(&rustc, &[]));
        wrapped.push(time(&tarn, &[&rustc]));
        floor.push(time(&minimal, &[&rustc]));
    }
    let (d, w, f) = (median(direct), median(wrapped), median(floor));
    let tarn_overhead = w.saturating_sub(d);
    let floor_overhead = f.saturating_sub(d);
    println!(
        "p50 direct {d:?}; tarn {w:?} (overhead {tarn_overhead:?}); minimal wrapper {f:?} (overhead {floor_overhead:?})"
    );
    assert!(
        tarn_overhead <= floor_overhead + MAX_ABOVE_FLOOR,
        "tarn overhead {tarn_overhead:?} exceeds the floor {floor_overhead:?} by more than {MAX_ABOVE_FLOOR:?}"
    );
}

#[test]
fn p50_overhead_of_a_recorded_compilation_stays_at_the_process_floor() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let sb = common::Sandbox::new("overhead-record");
    let init = sb.run(&["init", "--yes"]);
    assert_eq!(init.code, 0, "{}", init.stderr);
    let ws = sb.workspace("wt");
    let manifest_dir = ws.join("app");
    let own = sb.unit(common::BUILD_DIR_ID, "debug/build/app/1111");
    let mut extra = vec![
        "--crate-name".to_owned(),
        "app".to_owned(),
        "--out-dir".to_owned(),
        own.join("out").display().to_string(),
    ];
    for i in 0..40 {
        let dep = sb.unit(common::BUILD_DIR_ID, &format!("debug/build/dep{i}/{i:04x}"));
        extra.push("-L".to_owned());
        extra.push(format!("dependency={}", dep.join("out").display()));
    }
    let rustc = real_rustc();
    let tarn = common::tarn_exe();
    let minimal = common::compile_tool("minimal_wrapper", common::MINIMAL_WRAPPER_SRC);
    let ctx = Some((&sb, manifest_dir.as_path()));
    for _ in 0..5 {
        time_with(&rustc, &[], &extra, ctx);
        time_with(&tarn, &[&rustc], &extra, ctx);
        time_with(&minimal, &[&rustc], &extra, ctx);
    }
    let (mut direct, mut wrapped, mut floor) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..RUNS {
        direct.push(time_with(&rustc, &[], &extra, ctx));
        wrapped.push(time_with(&tarn, &[&rustc], &extra, ctx));
        floor.push(time_with(&minimal, &[&rustc], &extra, ctx));
    }
    let (d, w, f) = (median(direct), median(wrapped), median(floor));
    let tarn_overhead = w.saturating_sub(d);
    let floor_overhead = f.saturating_sub(d);
    println!(
        "recorded compilation: p50 direct {d:?}; tarn {w:?} (overhead {tarn_overhead:?}); minimal wrapper {f:?} (overhead {floor_overhead:?})"
    );
    let mut list = sb.tarn(&["api", "call", "units.list", "--json"]);
    list.env_remove("TARN_ROOT");
    let listed = common::Run::from(list.output().unwrap());
    assert!(
        listed.json()["units"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["unit"] == "debug/build/app/1111" && u["evidence"] == "compilation"),
        "the timed calls recorded nothing: {}",
        listed.stdout
    );
    assert!(
        tarn_overhead <= floor_overhead + MAX_ABOVE_FLOOR,
        "tarn overhead {tarn_overhead:?} exceeds the floor {floor_overhead:?} by more than {MAX_ABOVE_FLOOR:?}"
    );
}
