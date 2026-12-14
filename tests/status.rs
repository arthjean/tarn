#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{BUILD_DIR_ID, Sandbox, now_unix, unix_of_rfc3339};

fn p(path: &Path) -> String {
    path.display().to_string()
}

fn compile_unit(sb: &Sandbox, id: &str, unit: &str, manifest_dir: &Path) -> PathBuf {
    let dir = sb.unit(id, unit);
    let args = vec!["--out-dir".to_owned(), p(&dir.join("out"))];
    let r = sb.compile(Some(manifest_dir), &args);
    assert_eq!(r.code, 0, "{}", r.stderr);
    dir
}

#[test]
fn first_line_states_budget_accounted_bytes_and_percentage() {
    let sb = Sandbox::new("st-first");
    sb.run(&["config", "set", "budget", "1MiB"]);
    let ws = sb.workspace("wt");
    let dir = compile_unit(&sb, BUILD_DIR_ID, "debug/build/app/1111", &ws.join("app"));
    std::fs::write(dir.join("out/libapp.rlib"), vec![7u8; 262_144]).unwrap();
    let r = sb.run(&["status"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(
        r.lines()[0],
        "budget 1MiB, accounted 256.0KiB (25.0% of budget)"
    );
    let j = sb.run(&["status", "--json"]).json();
    assert_eq!(j["budget_bytes"], 1_048_576);
    assert_eq!(j["accounted_bytes"], 262_144);
    assert_eq!(j["budget_percent"], 25.0);
}

#[test]
fn worktrees_are_listed_in_toon_with_root_bytes_last_compilation_and_state() {
    let sb = Sandbox::new("st-toon");
    let live = sb.workspace("live");
    let gone = sb.workspace("gone");
    compile_unit(
        &sb,
        "11/aaaaaaaaaaaaaa",
        "debug/build/app/1111",
        &live.join("app"),
    );
    compile_unit(
        &sb,
        "22/bbbbbbbbbbbbbb",
        "debug/build/app/2222",
        &gone.join("app"),
    );
    std::fs::remove_dir_all(&gone).unwrap();
    let r = sb.run(&["status"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let lines = r.lines();
    let header = lines
        .iter()
        .position(|l| *l == "worktrees[2]{workspace_root,accounted,last_compilation,state}:")
        .unwrap_or_else(|| panic!("no TOON table:\n{}", r.stdout));
    let rows = &lines[header + 1..header + 3];
    assert!(
        rows.iter()
            .any(|l| l.contains(&p(&live).replace('\\', "\\\\")) && l.ends_with(",active")),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|l| l.contains(&p(&gone).replace('\\', "\\\\")) && l.ends_with(",orphaned")),
        "{rows:?}"
    );
    assert_eq!(r.next().as_deref(), Some("tarn api call units.list"));
}

#[test]
fn json_status_includes_errors_total_and_last_maintenance() {
    let sb = Sandbox::new("st-json");
    let j = sb.run(&["status", "--json"]).json();
    assert_eq!(j["command"], "status");
    assert_eq!(j["errors_total"], 0);
    assert!(j.as_object().unwrap().contains_key("last_maintenance"));
    assert!(j["last_maintenance"].is_null());
    let api = sb.run(&["api", "call", "status", "--json"]).json();
    assert_eq!(api["errors_total"], 0);
}

#[test]
fn explain_names_worktree_unit_last_reference_and_rule() {
    let sb = Sandbox::new("st-explain");
    let ws = sb.workspace("wt");
    let dir = compile_unit(&sb, BUILD_DIR_ID, "debug/build/app/1111", &ws.join("app"));
    let file = dir.join("out/libapp-1111.rlib");
    std::fs::write(&file, b"rlib").unwrap();
    let r = sb.run(&["explain", &p(&file)]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.lines()[0].starts_with("keep: unit referenced at "),
        "{}",
        r.stdout
    );
    let text = &r.stdout;
    assert!(
        text.contains(&format!("worktree: {} (active)", p(&ws))),
        "{text}"
    );
    assert!(text.contains("unit: debug/build/app/1111"), "{text}");
    assert!(text.contains("last_referenced: 20"), "{text}");
    assert!(text.contains("rule: recent-unit"), "{text}");

    let j = sb.run(&["explain", &p(&file), "--json"]).json();
    assert_eq!(j["unit"], "debug/build/app/1111");
    assert_eq!(j["rule"], "recent-unit");
    assert_eq!(j["action"], "keep");
    assert!(now_unix() - unix_of_rfc3339(j["last_referenced"].as_str().unwrap()) <= 60);

    std::fs::remove_dir_all(&ws).unwrap();
    let orphan = sb.run(&["explain", &p(&file), "--json"]).json();
    assert_eq!(orphan["worktree_state"], "orphaned");
    assert_eq!(orphan["rule"], "orphan-grace");
}

#[test]
fn explain_outside_the_tarn_root_is_not_managed() {
    let sb = Sandbox::new("st-outside");
    let outside = sb.work().join("Cargo.toml");
    let r = sb.run(&["explain", &p(&outside), "--json"]);
    assert_eq!(r.code, 1);
    assert_eq!(r.json()["error"]["code"], "not_managed");
    let text = sb.run(&["explain", &p(&outside)]);
    assert_eq!(text.code, 1);
    assert!(text.stderr.contains("not_managed"), "{}", text.stderr);
}

#[test]
fn explain_of_a_path_leaving_the_tarn_root_through_parent_components_is_not_managed() {
    let sb = Sandbox::new("st-dotdot");
    std::fs::create_dir_all(sb.build_dir(BUILD_DIR_ID)).unwrap();
    let escaping = sb
        .root()
        .join("build")
        .join("..")
        .join("..")
        .join("work")
        .join("Cargo.toml");
    let r = sb.run(&["explain", &p(&escaping), "--json"]);
    assert_eq!(r.code, 1, "{}", r.stdout);
    assert_eq!(r.json()["error"]["code"], "not_managed");
}

fn make_workspace(dir: &Path, message: &str) {
    for (path, text) in [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"app\", \"dep\"]\nresolver = \"3\"\n".to_owned(),
        ),
        (
            "app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ndep = { path = \"../dep\" }\n".to_owned(),
        ),
        ("app/build.rs", "fn main() {}\n".to_owned()),
        (
            "app/src/main.rs",
            format!("fn main() {{ println!(\"{message} {{}}\", dep::x()); }}\n"),
        ),
        (
            "dep/Cargo.toml",
            "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2024\"\n".to_owned(),
        ),
        ("dep/src/lib.rs", "pub fn x() -> u32 { 7 }\n".to_owned()),
    ] {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    std::fs::create_dir_all(dir.join(".git")).unwrap();
}

fn cargo_build(sb: &Sandbox, dir: &Path, force_argfile: bool) {
    let mut cmd = Command::new("cargo");
    sb.isolate(&mut cmd);
    cmd.current_dir(dir).args(["build", "--offline"]);
    if force_argfile {
        cmd.env("__CARGO_TEST_FORCE_ARGFILE", "1");
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn two_real_worktrees_list_every_unit_with_a_last_reference() {
    let sb = Sandbox::new("st-dod");
    let init = sb.run(&["init", "--yes"]);
    assert_eq!(init.code, 0, "{}", init.stderr);
    let a = sb.work().join("wt-a");
    let b = sb.work().join("wt-b");
    make_workspace(&a, "A");
    make_workspace(&b, "B");
    cargo_build(&sb, &a, false);
    cargo_build(&sb, &b, true);

    let trees = sb.run(&["api", "call", "worktrees.list", "--json"]).json();
    let trees = trees["worktrees"].as_array().unwrap();
    assert_eq!(trees.len(), 2, "{trees:?}");
    let roots: Vec<&str> = trees
        .iter()
        .map(|t| t["workspace_roots"][0].as_str().unwrap())
        .collect();
    for dir in [&a, &b] {
        assert!(roots.contains(&p(dir).as_str()), "{roots:?}");
    }

    let j = sb.run(&["api", "call", "units.list", "--json"]).json();
    let units = j["units"].as_array().unwrap();
    for t in trees {
        let mine: Vec<_> = units
            .iter()
            .filter(|u| u["build_dir"] == t["build_dir"])
            .collect();
        assert!(
            mine.len() >= 4,
            "build script, its run, dep and app: {mine:?}"
        );
        for u in &mine {
            assert!(u["last_referenced"].is_string(), "{u}");
        }
        assert!(
            mine.iter()
                .any(|u| u["package"] == "app" && u["evidence"] == "compilation"),
            "{mine:?}"
        );
        assert!(
            mine.iter().any(|u| u["package"] == "dep"
                && (u["evidence"] == "compilation" || u["evidence"] == "arguments")),
            "{mine:?}"
        );
        assert!(
            mine.iter()
                .any(|u| u["package"] == "app" && u["evidence"] == "fingerprint"),
            "the build-script run unit is never compiled nor named: {mine:?}"
        );
    }
    let status = sb.run(&["status", "--json"]).json();
    assert_eq!(status["errors_total"], 0, "{status}");
}
