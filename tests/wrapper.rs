//! US-004: the wrapper runs rustc exactly as Cargo asked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;
use std::process::Command;

use common::{Sandbox, fake_tool, tarn_exe};

/// A copy of the fake tool named `rustc`, as Cargo would pass it.
fn fake_rustc(sb: &Sandbox) -> PathBuf {
    let dir = sb.dir.join("fake-rustc");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("rustc{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(fake_tool(), &path).unwrap();
    path
}

/// The real rustc of the active toolchain, bypassing the rustup proxy.
pub fn real_rustc() -> PathBuf {
    let out = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .unwrap();
    let sysroot = String::from_utf8(out.stdout).unwrap();
    PathBuf::from(sysroot.trim())
        .join("bin")
        .join(format!("rustc{}", std::env::consts::EXE_SUFFIX))
}

#[test]
fn arguments_reach_rustc_unchanged() {
    let sb = Sandbox::new("args");
    let rustc = fake_rustc(&sb);
    let args = [
        "--crate-name",
        "my crate",
        "",
        "--cfg=feature=\"x\"",
        "C:\\path with spaces\\lib.rs",
        "é ü 日本",
        "-L",
        "dependency=C:\\a\\b",
        "trailing\\",
        "\"quoted\"",
    ];
    let out = Command::new(tarn_exe())
        .arg(&rustc)
        .args(args)
        .env("FAKE_ECHO_ARGS", "1")
        .output()
        .unwrap();
    assert!(out.status.success());
    let got: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let want: Vec<String> = args.iter().map(|a| format!("{a:?}")).collect();
    assert_eq!(got, want);
}

#[test]
fn exit_code_is_rustc_exit_code() {
    let sb = Sandbox::new("exitcode");
    let rustc = fake_rustc(&sb);
    for code in [0, 1, 3, 42, 101] {
        let status = Command::new(tarn_exe())
            .arg(&rustc)
            .env("FAKE_EXIT", code.to_string())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code));
    }
}

#[test]
fn json_diagnostics_pass_through_byte_for_byte() {
    let sb = Sandbox::new("diag");
    let src = sb.work().join("broken.rs");
    std::fs::write(&src, "fn main() { let x: u32 = \"no\"; undefined_fn(); }\n").unwrap();
    let rustc = real_rustc();
    let args = [
        "--error-format=json",
        "--json=diagnostic-rendered-ansi",
        "--crate-type=bin",
        "--emit=metadata",
        "--out-dir",
    ];
    let run = |wrapped: bool| {
        let out_dir = sb
            .dir
            .join(if wrapped { "out-wrapped" } else { "out-direct" });
        let mut cmd = if wrapped {
            let mut c = Command::new(tarn_exe());
            c.arg(&rustc);
            c
        } else {
            Command::new(&rustc)
        };
        cmd.args(args)
            .arg(&out_dir)
            .arg(&src)
            .current_dir(sb.work());
        cmd.output().unwrap()
    };
    let direct = run(false);
    let wrapped = run(true);
    assert!(!direct.stderr.is_empty());
    assert!(String::from_utf8_lossy(&direct.stderr).contains("\"$message_type\":\"diagnostic\""));
    assert_eq!(wrapped.stderr, direct.stderr);
    assert_eq!(wrapped.stdout, direct.stdout);
    assert_eq!(wrapped.status.code(), direct.status.code());
}

#[test]
fn unwritable_tarn_root_leaves_the_exit_code_unchanged() {
    let sb = Sandbox::new("unwritable");
    // A regular file as the root: nothing can be created under it.
    let root = sb.dir.join("root-is-a-file");
    std::fs::write(&root, "x").unwrap();
    let rustc = fake_rustc(&sb);
    for code in [0, 7] {
        let status = Command::new(tarn_exe())
            .arg(&rustc)
            .env("TARN_ROOT", &root)
            .env("FAKE_EXIT", code.to_string())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code));
    }
}
