//! US-001 (skeleton and exit codes), US-002 (output contract),
//! US-003 (tarn root and configuration).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Sandbox, split_command};

// ---------- US-001 ----------

#[test]
fn manifest_sets_the_lint_policy() {
    let manifest: toml_edit::DocumentMut =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
    let lints = &manifest["lints"]["clippy"];
    for lint in ["panic", "unimplemented", "dbg_macro"] {
        assert_eq!(lints[lint].as_str(), Some("deny"), "{lint}");
    }
}

#[test]
fn clippy_toml_allows_unwrap_expect_panic_in_tests() {
    let doc: toml_edit::DocumentMut =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/clippy.toml"))
            .unwrap()
            .parse()
            .unwrap();
    for key in [
        "allow-unwrap-in-tests",
        "allow-expect-in-tests",
        "allow-panic-in-tests",
    ] {
        assert_eq!(doc[key].as_bool(), Some(true), "{key}");
    }
}

#[test]
fn help_lists_subcommands_and_exits_0() {
    let sb = Sandbox::new("help");
    let r = sb.run(&["--help"]);
    assert_eq!(r.code, 0);
    for cmd in ["init", "doctor", "config"] {
        assert!(
            r.stdout.contains(&format!("  {cmd} ")),
            "missing {cmd}:\n{}",
            r.stdout
        );
    }
}

#[test]
fn unknown_flag_exits_2() {
    let sb = Sandbox::new("badflag");
    assert_eq!(sb.run(&["--no-such-flag"]).code, 2);
    assert_eq!(sb.run(&["doctor", "--no-such-flag"]).code, 2);
    let r = sb.run(&["doctor", "--no-such-flag", "--json"]);
    assert_eq!(r.code, 2);
    let j = r.json();
    assert_eq!(j["ok"], false);
    assert_eq!(j["error"]["code"], "usage");
}

#[test]
fn failing_command_exits_1() {
    let sb = Sandbox::new("fail");
    let r = sb.run(&["config", "get", "no-such-key"]);
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("unknown_key"), "{}", r.stderr);
}

// ---------- US-002 ----------

#[test]
fn text_output_starts_with_a_verdict_lists_in_toon_and_ends_with_next() {
    let sb = Sandbox::new("contract");
    // A shared target-dir: doctor reports findings and suggests a follow-up.
    sb.write_cargo_config("[build]\ntarget-dir = \"C:/shared-target\"\n");
    let r = sb.run(&["doctor"]);
    let lines = r.lines();
    assert!(
        lines[0].starts_with("doctor: "),
        "verdict first: {}",
        r.stdout
    );
    assert!(
        lines[1].starts_with("findings[") && lines[1].ends_with("]{severity,code,message}:"),
        "TOON header: {}",
        lines[1]
    );
    assert!(
        lines[2].starts_with("  error,shared-build-dir,"),
        "{}",
        lines[2]
    );
    let next = r.next().expect("a next: line");
    // The suggested command is accepted by tarn as printed.
    let argv = split_command(&next);
    assert_eq!(argv[0], "tarn");
    let args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
    let follow = sb.run(&args);
    assert_ne!(
        follow.code, 2,
        "next command rejected: {next}\n{}",
        follow.stderr
    );
    assert!(follow.next().is_some());
}

#[test]
fn json_success_and_failure_envelopes() {
    let sb = Sandbox::new("json");
    let r = sb.run(&["config", "get", "root", "--json"]);
    assert_eq!(r.code, 0);
    let j = r.json();
    assert_eq!(j["schema_version"], 1);
    assert_eq!(j["command"], "config.get");
    assert_eq!(j["ok"], true);
    assert_eq!(r.stdout.lines().count(), 1, "one JSON object");

    let r = sb.run(&["config", "set", "budget", "banana", "--json"]);
    assert_eq!(r.code, 1);
    let j = r.json();
    assert_eq!(j["ok"], false);
    assert_eq!(j["error"]["code"], "bad_value");
}

#[test]
fn long_text_is_capped_at_200_lines_with_an_all_hint() {
    let sb = Sandbox::new("cap");
    let mut big = String::from("[env]\n");
    for i in 0..300 {
        big.push_str(&format!("VAR_{i} = \"{i}\"\n"));
    }
    sb.write_cargo_config(&big);
    let r = sb.run(&["init", "--check"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.lines().len(), 200);
    assert_eq!(r.next().unwrap(), "tarn init --check --all");

    let full = sb.run(&["init", "--check", "--all"]);
    assert!(full.lines().len() > 300);
    assert_eq!(full.next().unwrap(), "tarn init --yes");
}

// ---------- US-003 ----------

#[cfg(windows)]
#[test]
fn default_root_is_localappdata_tarn() {
    let sb = Sandbox::new("defroot");
    let mut cmd = sb.tarn(&["config", "get", "root"]);
    cmd.env_remove("TARN_ROOT");
    let r = common::Run::from(cmd.output().unwrap());
    assert_eq!(r.code, 0, "{}", r.stderr);
    let expected = sb.dir.join("localappdata").join("tarn");
    assert_eq!(r.lines()[0], expected.display().to_string());
}

#[test]
fn tarn_root_env_overrides() {
    let sb = Sandbox::new("envroot");
    let mut cmd = sb.tarn(&["config", "get", "root"]);
    cmd.env("TARN_ROOT", "/x");
    let r = common::Run::from(cmd.output().unwrap());
    assert_eq!(r.lines()[0], "/x");
}

#[test]
fn budget_round_trips() {
    let sb = Sandbox::new("budget");
    let set = sb.run(&["config", "set", "budget", "80GiB"]);
    assert_eq!(set.code, 0, "{}", set.stderr);
    let get = sb.run(&["config", "get", "budget"]);
    assert_eq!(get.lines()[0], "80GiB");
}

#[test]
fn bad_budget_is_rejected() {
    let sb = Sandbox::new("badbudget");
    let r = sb.run(&["config", "set", "budget", "banana", "--json"]);
    assert_eq!(r.code, 1);
    assert_eq!(r.json()["error"]["code"], "bad_value");
    assert!(!sb.root().join("config.toml").exists());
}

#[test]
fn default_budget_follows_a7() {
    let sb = Sandbox::new("defbudget");
    let r = sb.run(&["config", "get", "budget", "--json"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let j = r.json();
    assert_eq!(j["source"], "default");
    let free = j["volume_free_bytes"].as_u64().unwrap();
    let cap: u64 = 100 << 30;
    let raw = (free / 4).min(cap);
    let expected = if raw >= 1 << 30 {
        raw / (1 << 30) * (1 << 30)
    } else {
        raw / (1 << 20) * (1 << 20)
    };
    assert_eq!(j["bytes"].as_u64().unwrap(), expected);
    let text = sb.run(&["config", "get", "budget"]);
    assert_eq!(text.lines()[0], j["value"].as_str().unwrap());
}
