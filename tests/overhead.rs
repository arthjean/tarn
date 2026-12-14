//! US-004: wrapper overhead. In its own test binary so that no other test
//! competes for the CPU while it measures.
//!
//! The PRD's absolute 5 ms target sits below the cost of starting any extra
//! process on Windows (a five-line passthrough wrapper measured 5.7-5.8 ms on
//! the primary machine, 2026-12-14). As decided on 2026-12-14, the criterion
//! is relative: tarn's p50 overhead is at most 1 ms above that of a minimal
//! passthrough wrapper built with the same flags and measured in the same run.
//! The absolute figures are printed for the record.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const RUNS: usize = 200;
const MAX_ABOVE_FLOOR: Duration = Duration::from_millis(1);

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
    let mut cmd = Command::new(program);
    cmd.args(args)
        .arg("-vV")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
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
    let rustc = real_rustc();
    let tarn = common::tarn_exe();
    let minimal = common::compile_tool("minimal_wrapper", common::MINIMAL_WRAPPER_SRC);
    for _ in 0..5 {
        time(&rustc, &[]);
        time(&tarn, &[&rustc]);
        time(&minimal, &[&rustc]);
    }
    let (mut direct, mut wrapped, mut floor) = (Vec::new(), Vec::new(), Vec::new());
    // Interleave so that background noise hits every series alike.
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
