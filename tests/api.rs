#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::Sandbox;

const METHODS: [&str; 9] = [
    "status",
    "config.get",
    "config.set",
    "worktrees.list",
    "units.list",
    "explain.path",
    "doctor.run",
    "gc.plan",
    "gc.apply",
];

const DESCRIBE_KEYS: [&str; 5] = [
    "input_schema",
    "output_schema",
    "request_example",
    "response_example",
    "errors",
];

#[test]
fn list_names_every_method_with_a_one_line_description() {
    let sb = Sandbox::new("api-list");
    let r = sb.run(&["api", "list", "--json"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let j = r.json();
    let methods = j["methods"].as_array().unwrap();
    let names: Vec<&str> = methods
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, METHODS);
    for m in methods {
        let d = m["description"].as_str().unwrap();
        assert!(!d.is_empty() && !d.contains('\n'), "{m}");
    }

    let text = sb.run(&["api", "list"]);
    assert_eq!(text.code, 0);
    assert!(text.lines()[1].starts_with("methods[9]{name,mutating,implemented,description}:"));
    for name in METHODS {
        assert!(
            text.stdout
                .lines()
                .any(|l| l.trim_start().starts_with(&format!("{name},"))),
            "{name} missing:\n{}",
            text.stdout
        );
    }
}

#[test]
fn every_listed_method_has_a_describe_document_with_the_five_keys() {
    let sb = Sandbox::new("api-describe");
    let list = sb.run(&["api", "list", "--json"]).json();
    for m in list["methods"].as_array().unwrap() {
        let name = m["name"].as_str().unwrap();
        let r = sb.run(&["api", "describe", name, "--json"]);
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let j = r.json();
        for key in DESCRIBE_KEYS {
            assert!(!j[key].is_null(), "{name} lacks {key}: {j}");
        }
        assert_eq!(j["input_schema"]["type"], "object");
        assert!(
            j["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["code"] == "bad_request")
        );
    }
}

#[test]
fn describe_of_an_unknown_method_is_not_found() {
    let sb = Sandbox::new("api-nf");
    let r = sb.run(&["api", "describe", "units.lst", "--json"]);
    assert_eq!(r.code, 1);
    assert_eq!(r.json()["error"]["code"], "not_found");
    let call = sb.run(&["api", "call", "no.such", "--json"]);
    assert_eq!(call.code, 1);
    assert_eq!(call.json()["error"]["code"], "not_found");
}

#[test]
fn methods_of_later_stories_are_not_implemented() {
    let sb = Sandbox::new("api-ni");
    for name in ["gc.plan", "gc.apply"] {
        let r = sb.run(&["api", "call", name, "--json"]);
        assert_eq!(r.code, 1, "{name}");
        let j = r.json();
        assert_eq!(j["error"]["code"], "not_implemented", "{j}");
        assert_eq!(j["command"], name);
    }
}

#[test]
fn input_that_violates_the_schema_is_a_bad_request_naming_the_field() {
    let sb = Sandbox::new("api-bad");
    let cases: [(&[&str], &str); 5] = [
        (&["config.set", r#"{"key":"budget"}"#], "value"),
        (&["config.set", r#"{"key":"budget","value":80}"#], "value"),
        (&["config.get", "key=budget", "colour=blue"], "colour"),
        (&["explain.path"], "path"),
        (&["units.list", "[1]"], "input"),
    ];
    for (args, field) in cases {
        let mut full = vec!["api", "call"];
        full.extend_from_slice(args);
        full.push("--json");
        let r = sb.run(&full);
        assert_eq!(r.code, 1, "{args:?}: {}", r.stdout);
        let j = r.json();
        assert_eq!(j["error"]["code"], "bad_request", "{args:?}: {j}");
        assert_eq!(j["field"], field, "{args:?}: {j}");
        assert!(j["error"]["message"].as_str().unwrap().contains(field));
    }
}

#[test]
fn config_set_with_a_repeated_idempotency_key_keeps_the_first_value() {
    let sb = Sandbox::new("api-idem");
    let first = sb.run(&[
        "api",
        "call",
        "config.set",
        r#"{"key":"budget","value":"8GiB","idempotency_key":"k1"}"#,
        "--json",
    ]);
    assert_eq!(first.code, 0, "{}", first.stdout);
    let second = sb.run(&[
        "api",
        "call",
        "config.set",
        "key=budget",
        "value=9GiB",
        "idempotency_key=k1",
        "--json",
    ]);
    assert_eq!(second.code, 0, "{}", second.stdout);
    assert_eq!(second.json()["replayed"], true);
    assert_eq!(second.json()["value"], "8GiB");
    let got = sb.run(&["api", "call", "config.get", "key=budget", "--json"]);
    assert_eq!(got.json()["value"], "8GiB");

    let other = sb.run(&[
        "api",
        "call",
        "config.set",
        "key=budget",
        "value=9GiB",
        "idempotency_key=k2",
        "--json",
    ]);
    assert_eq!(other.code, 0);
    assert_eq!(
        sb.run(&["config", "get", "budget", "--json"]).json()["value"],
        "9GiB"
    );
}

#[test]
fn cli_commands_and_api_calls_share_one_answer() {
    let sb = Sandbox::new("api-same");
    sb.run(&["config", "set", "budget", "5GiB"]);
    let cli = sb.run(&["config", "get", "budget", "--json"]).json();
    let api = sb
        .run(&["api", "call", "config.get", "key=budget", "--json"])
        .json();
    assert_eq!(cli["value"], api["value"]);
    assert_eq!(cli["bytes"], api["bytes"]);
    assert_eq!(api["command"], "config.get");
}
