//! US-005: `tarn doctor`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Run, Sandbox, tarn_exe};
use serde_json::Value;

fn finding<'a>(j: &'a Value, code: &str) -> Option<&'a Value> {
    j["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["code"] == code)
}

fn managed_config(sb: &Sandbox) -> String {
    format!(
        "[build]\nrustc-wrapper = {:?}\nbuild-dir = {:?}\n",
        tarn_exe().display().to_string(),
        format!("{}/build/{{workspace-path-hash}}", sb.root().display())
    )
}

#[test]
fn target_dir_without_build_dir_is_shared() {
    let sb = Sandbox::new("dr-target");
    sb.write_cargo_config("[build]\ntarget-dir = \"C:/shared\"\n");
    let r = sb.run(&["doctor", "--json"]);
    let j = r.json();
    let f = finding(&j, "shared-build-dir").expect("finding");
    assert_eq!(f["severity"], "error");
    assert_eq!(r.code, 1);
}

#[test]
fn build_dir_without_template_is_shared() {
    let sb = Sandbox::new("dr-notemplate");
    sb.write_cargo_config("[build]\nbuild-dir = \"C:/one-build-dir\"\n");
    let r = sb.run(&["doctor", "--json"]);
    let j = r.json();
    assert_eq!(
        finding(&j, "shared-build-dir").unwrap()["severity"],
        "error"
    );
}

#[test]
fn cargo_target_dir_env_is_shared() {
    let sb = Sandbox::new("dr-env");
    let mut cmd = sb.tarn(&["doctor", "--json"]);
    cmd.env("CARGO_TARGET_DIR", "C:/env-target");
    let r = Run::from(cmd.output().unwrap());
    let j = r.json();
    let f = finding(&j, "shared-build-dir").expect("finding");
    assert_eq!(f["severity"], "error");
    assert!(f["message"].as_str().unwrap().contains("CARGO_TARGET_DIR"));
}

#[test]
fn templated_build_dir_is_not_shared() {
    let sb = Sandbox::new("dr-template");
    sb.write_cargo_config(&format!(
        "[build]\ntarget-dir = \"C:/shared\"\n{}",
        managed_config(&sb).trim_start_matches("[build]\n")
    ));
    let r = sb.run(&["doctor", "--json"]);
    assert!(
        finding(&r.json(), "shared-build-dir").is_none(),
        "{}",
        r.stdout
    );
}

#[test]
fn old_cargo_is_reported_with_its_version() {
    let sb = Sandbox::new("dr-old");
    let r = sb.run_with_cargo("1.99.0", &["doctor", "--json"]);
    let j = r.json();
    let f = finding(&j, "cargo-too-old").expect("finding");
    assert_eq!(f["severity"], "error");
    assert!(f["message"].as_str().unwrap().contains("1.99.0"));
    assert_eq!(r.code, 1);
}

#[test]
fn missing_cargo_is_reported() {
    let sb = Sandbox::new("dr-missing");
    let empty = sb.dir.join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    let mut cmd = sb.tarn(&["doctor", "--json"]);
    cmd.env("PATH", &empty);
    let r = Run::from(cmd.output().unwrap());
    let j = r.json();
    assert_eq!(finding(&j, "cargo-missing").unwrap()["severity"], "error");
    assert_eq!(r.code, 1);
}

/// The sandbox lives on the repository's volume; on the primary machine that
/// is NTFS `C:`, which has no block cloning.
#[test]
fn volume_without_cloning_warns_dedup_off() {
    let sb = Sandbox::new("dr-dedup");
    let r = sb.run(&["doctor", "--json"]);
    let j = r.json();
    let f = finding(&j, "dedup-off").expect("dedup-off on a non-cloning volume");
    assert_eq!(f["severity"], "warning");
    #[cfg(windows)]
    {
        let drive: String = sb.dir.display().to_string().chars().take(2).collect();
        assert!(
            f["message"]
                .as_str()
                .unwrap()
                .contains(&format!("{drive}\\")),
            "{f}"
        );
    }
}

#[test]
fn errors_exit_1_and_warnings_only_exit_0() {
    let sb = Sandbox::new("dr-exit");
    sb.write_cargo_config("[build]\ntarget-dir = \"C:/shared\"\n");
    let bad = sb.run(&["doctor"]);
    assert_eq!(bad.code, 1);
    assert_eq!(sb.run(&["doctor", "--json"]).json()["ok"], false);

    sb.write_cargo_config(&managed_config(&sb));
    let r = sb.run(&["doctor", "--json"]);
    let j = r.json();
    assert_eq!(j["errors"], 0, "{}", r.stdout);
    assert!(
        j["warnings"].as_u64().unwrap() >= 1,
        "expects dedup-off on NTFS"
    );
    assert_eq!(j["ok"], true);
    assert_eq!(r.code, 0);
}

/// A wrapper that Cargo cannot start breaks every build on the machine, so
/// doctor must not report the configuration as healthy.
#[test]
fn wrapper_that_cannot_be_found_is_an_error() {
    let sb = Sandbox::new("dr-nowrapper");
    let gone = sb
        .dir
        .join("moved")
        .join(format!("tarn{}", std::env::consts::EXE_SUFFIX));
    sb.write_cargo_config(&format!(
        "[build]\nrustc-wrapper = {:?}\nbuild-dir = {:?}\n",
        gone.display().to_string(),
        format!("{}/build/{{workspace-path-hash}}", sb.root().display())
    ));
    let r = sb.run(&["doctor", "--json"]);
    let j = r.json();
    let f = finding(&j, "wrapper-not-found").expect("finding");
    assert_eq!(f["severity"], "error");
    assert!(f["message"].as_str().unwrap().contains("moved"), "{f}");
    assert_eq!(r.code, 1);

    // A bare name is looked up on PATH, as Cargo does.
    sb.write_cargo_config("[build]\nrustc-wrapper = \"no-such-wrapper-tool\"\n");
    let r = sb.run(&["doctor", "--json"]);
    assert_eq!(
        finding(&r.json(), "wrapper-not-found").expect("bare name")["severity"],
        "error"
    );

    // The installed wrapper is found: no finding.
    sb.write_cargo_config(&managed_config(&sb));
    let r = sb.run(&["doctor", "--json"]);
    assert!(
        finding(&r.json(), "wrapper-not-found").is_none(),
        "{}",
        r.stdout
    );
}

/// A repository's `.cargo/config.toml` is untrusted: its values must not
/// reach the terminal as control sequences.
#[test]
fn control_characters_in_config_values_never_reach_the_terminal() {
    let sb = Sandbox::new("dr-escape");
    sb.write_cargo_config("[build]\ntarget-dir = \"C:/x\\u001b]0;pwned\\u0007\\u001b[2J\"\n");
    let r = sb.run(&["doctor"]);
    assert!(r.stdout.contains("shared-build-dir"), "{}", r.stdout);
    assert!(
        !r.stdout.chars().any(|c| c.is_control() && c != '\n'),
        "raw control characters on stdout: {:?}",
        r.stdout
    );
    // JSON keeps the exact value, escaped by the JSON encoder.
    let j = sb.run(&["doctor", "--json"]);
    assert!(j.stdout.contains("\\u001b"), "{}", j.stdout);
}
