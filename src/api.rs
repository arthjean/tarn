use std::io::Read;

use serde_json::{Map, Value, json};

use crate::output::{Block, Outcome, TarnError, shell_quote};
use crate::{config, doctor, index, inventory, schema};

type Handler = fn(&Map<String, Value>) -> Result<Outcome, TarnError>;

pub struct Method {
    pub name: &'static str,
    pub description: &'static str,
    pub mutating: bool,
    pub input: fn() -> Value,
    pub output: fn() -> Value,
    pub request: fn() -> Value,
    pub response: fn() -> Value,
    pub errors: &'static [(&'static str, &'static str)],
    pub handler: Option<Handler>,
}

const COMMON_ERRORS: &[(&str, &str)] = &[
    (
        "bad_request",
        "the input violates the input schema; `error.field` names the field",
    ),
    (
        "io_error",
        "a file under the tarn root cannot be read or written",
    ),
];

fn input(props: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

fn output(props: Value, required: &[&str]) -> Value {
    let mut all = json!({
        "schema_version": {"type": "integer", "description": "bumped on any breaking change"},
        "command": {"type": "string", "description": "the method name"},
        "ok": {"type": "boolean"},
        "verdict": {"type": "string", "description": "one-line summary"},
        "next": {"type": "string", "description": "suggested follow-up command"},
    });
    if let (Some(base), Value::Object(extra)) = (all.as_object_mut(), props) {
        base.extend(extra);
    }
    let mut req = vec!["schema_version", "command", "ok", "verdict"];
    req.extend_from_slice(required);
    json!({ "type": "object", "properties": all, "required": req })
}

fn idempotency_key() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "description": "a second call with the same key within 10 minutes returns the first call's result and changes nothing"
    })
}

fn time_or_null(description: &str) -> Value {
    json!({"type": ["string", "null"], "description": format!("{description}, RFC 3339 UTC")})
}

fn worktree_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": {"type": "string", "description": "the build-dir's {workspace-path-hash}, accepted by units.list"},
            "build_dir": {"type": "string"},
            "workspace_roots": {"type": "array", "items": {"type": "string"}, "description": "every workspace root recorded for this build-dir"},
            "last_compilation": time_or_null("last compilation recorded in this build-dir"),
            "accounted_bytes": {"type": "integer"},
            "state": {"type": "string", "enum": ["active", "idle", "orphaned"]},
        },
        "required": ["id", "build_dir", "workspace_roots", "last_compilation", "accounted_bytes", "state"],
    })
}

fn worktree_example() -> Value {
    json!({
        "id": "07/2f4dbab2fd58af",
        "build_dir": "C:\\Users\\me\\AppData\\Local\\tarn\\build\\07\\2f4dbab2fd58af",
        "workspace_roots": ["C:\\dev\\app-wt-1"],
        "last_compilation": "2026-12-14T17:04:05Z",
        "accounted_bytes": 734003200,
        "state": "active",
    })
}

fn envelope_example(command: &str, verdict: &str, extra: Value) -> Value {
    let mut base = json!({"schema_version": 1, "command": command, "ok": true, "verdict": verdict});
    if let (Some(b), Value::Object(e)) = (base.as_object_mut(), extra) {
        b.extend(e);
    }
    base
}

fn s(map: &Map<String, Value>, key: &str) -> String {
    map.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

pub const METHODS: &[Method] = &[
    Method {
        name: "status",
        description: "Budget, accounted bytes, and every worktree build-dir with its state",
        mutating: false,
        input: || input(json!({}), &[]),
        output: || {
            output(
                json!({
                    "budget_bytes": {"type": "integer"},
                    "accounted_bytes": {"type": "integer"},
                    "budget_percent": {"type": "number"},
                    "worktrees": {"type": "array", "items": worktree_schema()},
                    "errors_total": {"type": "integer", "description": "wrapper failures recorded; builds were never affected"},
                    "last_maintenance": time_or_null("last maintenance pass"),
                    "root": {"type": "string"},
                }),
                &[
                    "budget_bytes",
                    "accounted_bytes",
                    "budget_percent",
                    "worktrees",
                    "errors_total",
                    "last_maintenance",
                ],
            )
        },
        request: || json!({}),
        response: || {
            envelope_example(
                "status",
                "budget 100GiB, accounted 700.0MiB (0.7% of budget)",
                json!({
                    "budget_bytes": 107374182400u64,
                    "accounted_bytes": 734003200,
                    "budget_percent": 0.7,
                    "worktrees": [worktree_example()],
                    "errors_total": 0,
                    "last_maintenance": null,
                    "root": "C:\\Users\\me\\AppData\\Local\\tarn",
                }),
            )
        },
        errors: &[("bad_config", "the tarn config file cannot be parsed")],
        handler: Some(|_| inventory::status()),
    },
    Method {
        name: "config.get",
        description: "Read a tarn setting (root or budget)",
        mutating: false,
        input: || {
            input(
                json!({"key": {"type": "string", "minLength": 1, "description": "root or budget"}}),
                &["key"],
            )
        },
        output: || {
            output(
                json!({
                    "key": {"type": "string"},
                    "value": {"type": "string"},
                    "bytes": {"type": "integer", "description": "budget only"},
                    "source": {"type": "string", "enum": ["config", "default"], "description": "budget only"},
                    "volume_free_bytes": {"type": "integer", "description": "budget only, when it is the default"},
                }),
                &["key", "value"],
            )
        },
        request: || json!({"key": "budget"}),
        response: || {
            envelope_example(
                "config.get",
                "80GiB",
                json!({"key": "budget", "value": "80GiB", "bytes": 85899345920u64, "source": "config"}),
            )
        },
        errors: &[
            ("unknown_key", "the key is neither root nor budget"),
            ("bad_config", "the tarn config file cannot be parsed"),
        ],
        handler: Some(|i| config::get(&s(i, "key"))),
    },
    Method {
        name: "config.set",
        description: "Change a tarn setting (budget)",
        mutating: true,
        input: || {
            input(
                json!({
                    "key": {"type": "string", "minLength": 1, "description": "budget"},
                    "value": {"type": "string", "minLength": 1, "description": "a size such as 80GiB"},
                    "idempotency_key": idempotency_key(),
                }),
                &["key", "value"],
            )
        },
        output: || {
            output(
                json!({
                    "key": {"type": "string"},
                    "value": {"type": "string"},
                    "bytes": {"type": "integer"},
                    "replayed": {"type": "boolean", "description": "true when an earlier call with the same idempotency_key answered"},
                }),
                &["key", "value", "bytes"],
            )
        },
        request: || json!({"key": "budget", "value": "80GiB", "idempotency_key": "budget-2026-12-14"}),
        response: || {
            envelope_example(
                "config.set",
                "budget set to 80GiB",
                json!({"key": "budget", "value": "80GiB", "bytes": 85899345920u64}),
            )
        },
        errors: &[
            ("unknown_key", "the key is not a tarn setting"),
            (
                "read_only",
                "root is set by TARN_ROOT or `tarn init --root PATH`",
            ),
            ("bad_value", "the value is not a size above zero"),
            (
                "index_error",
                "the idempotency record cannot be read or written",
            ),
        ],
        handler: Some(|i| config::set(&s(i, "key"), &s(i, "value"))),
    },
    Method {
        name: "worktrees.list",
        description: "Every managed build-dir with its workspace roots, bytes, last compilation and state",
        mutating: false,
        input: || input(json!({}), &[]),
        output: || {
            output(
                json!({"worktrees": {"type": "array", "items": worktree_schema()}}),
                &["worktrees"],
            )
        },
        request: || json!({}),
        response: || {
            envelope_example(
                "worktrees.list",
                "1 worktree build-dir(s)",
                json!({"worktrees": [worktree_example()]}),
            )
        },
        errors: &[("index_error", "the index cannot be opened")],
        handler: Some(|_| inventory::worktrees_list()),
    },
    Method {
        name: "units.list",
        description: "Every unit of the managed build-dirs with its bytes and last reference",
        mutating: false,
        input: || {
            input(
                json!({"build_dir": {"type": "string", "minLength": 1, "description": "only this build-dir: its path, or its id such as 07/2f4dbab2fd58af"}}),
                &[],
            )
        },
        output: || {
            output(
                json!({"units": {"type": "array", "items": {
                    "type": "object",
                    "properties": {
                        "build_dir": {"type": "string"},
                        "unit": {"type": "string", "description": "path of the unit directory inside its build-dir"},
                        "package": {"type": "string"},
                        "bytes": {"type": "integer"},
                        "last_referenced": time_or_null("latest evidence that a build used the unit"),
                        "evidence": {"type": ["string", "null"], "enum": ["compilation", "arguments", "fingerprint", null], "description": "compilation: compiled (the fingerprint Cargo writes seconds later belongs to it); arguments: named in a compilation's rustc arguments; fingerprint: its fingerprint was read or written later (atime arming)"},
                    },
                    "required": ["build_dir", "unit", "package", "bytes", "last_referenced", "evidence"],
                }}}),
                &["units"],
            )
        },
        request: || json!({"build_dir": "07/2f4dbab2fd58af"}),
        response: || {
            envelope_example(
                "units.list",
                "1 unit(s) in 1 build-dir(s)",
                json!({"units": [{
                    "build_dir": "C:\\Users\\me\\AppData\\Local\\tarn\\build\\07\\2f4dbab2fd58af",
                    "unit": "debug/build/serde/8eab603fbd64bf32",
                    "package": "serde",
                    "bytes": 4194304,
                    "last_referenced": "2026-12-14T17:04:05Z",
                    "evidence": "arguments",
                }]}),
            )
        },
        errors: &[
            ("not_managed", "build_dir is not a managed build-dir"),
            ("index_error", "the index cannot be opened"),
        ],
        handler: Some(|i| inventory::units_list(i.get("build_dir").and_then(Value::as_str))),
    },
    Method {
        name: "explain.path",
        description: "Why tarn keeps a path or would delete it",
        mutating: false,
        input: || {
            input(
                json!({"path": {"type": "string", "minLength": 1, "description": "a file or directory; relative paths start at the working directory"}}),
                &["path"],
            )
        },
        output: || {
            output(
                json!({
                    "path": {"type": "string"},
                    "build_dir": {"type": "string"},
                    "workspace_roots": {"type": "array", "items": {"type": "string"}},
                    "worktree_state": {"type": "string", "enum": ["active", "idle", "orphaned"]},
                    "unit": {"type": "string"},
                    "incremental_dir": {"type": "string"},
                    "last_referenced": time_or_null("latest evidence of use"),
                    "rule": {"type": "string", "enum": ["recent-unit", "stale-unit", "recent-incremental", "stale-incremental", "orphaned-worktree", "orphan-grace", "build-dir-metadata", "tarn-state"]},
                    "action": {"type": "string", "enum": ["keep", "delete"]},
                    "reason": {"type": "string"},
                }),
                &["path", "rule", "action", "reason"],
            )
        },
        request: || json!({"path": "C:\\Users\\me\\AppData\\Local\\tarn\\build\\07\\2f4dbab2fd58af\\debug\\build\\serde\\8eab603fbd64bf32"}),
        response: || {
            envelope_example(
                "explain.path",
                "keep: unit referenced at 2026-12-14T17:04:05Z, within the 7-day idle limit (until 2026-12-21T17:04:05Z)",
                json!({
                    "path": "C:\\Users\\me\\AppData\\Local\\tarn\\build\\07\\2f4dbab2fd58af\\debug\\build\\serde\\8eab603fbd64bf32",
                    "build_dir": "C:\\Users\\me\\AppData\\Local\\tarn\\build\\07\\2f4dbab2fd58af",
                    "workspace_roots": ["C:\\dev\\app-wt-1"],
                    "worktree_state": "active",
                    "unit": "debug/build/serde/8eab603fbd64bf32",
                    "last_referenced": "2026-12-14T17:04:05Z",
                    "rule": "recent-unit",
                    "action": "keep",
                    "reason": "unit referenced at 2026-12-14T17:04:05Z, within the 7-day idle limit (until 2026-12-21T17:04:05Z)",
                }),
            )
        },
        errors: &[
            ("not_managed", "the path is outside the tarn root"),
            ("index_error", "the index cannot be opened"),
        ],
        handler: Some(|i| inventory::explain(&s(i, "path"))),
    },
    Method {
        name: "doctor.run",
        description: "Every configuration problem with a severity",
        mutating: false,
        input: || input(json!({}), &[]),
        output: || {
            output(
                json!({
                    "errors": {"type": "integer"},
                    "warnings": {"type": "integer"},
                    "findings": {"type": "array", "items": {
                        "type": "object",
                        "properties": {
                            "severity": {"type": "string", "enum": ["error", "warning"]},
                            "code": {"type": "string"},
                            "message": {"type": "string"},
                        },
                        "required": ["severity", "code", "message"],
                    }},
                    "root": {"type": "string"},
                    "cargo_version": {"type": "string"},
                }),
                &["errors", "warnings", "findings", "root"],
            )
        },
        request: || json!({}),
        response: || {
            envelope_example(
                "doctor.run",
                "doctor: ok, 1 warning(s)",
                json!({
                    "errors": 0,
                    "warnings": 1,
                    "findings": [{"severity": "warning", "code": "dedup-off", "message": "the tarn root is on NTFS, which cannot clone blocks; dedup is off"}],
                    "root": "C:\\Users\\me\\AppData\\Local\\tarn",
                    "cargo_version": "1.100.1",
                }),
            )
        },
        errors: &[(
            "doctor_errors",
            "at least one finding has the error severity; the output still lists every finding",
        )],
        handler: Some(|_| doctor::run()),
    },
    Method {
        name: "gc.plan",
        description: "Preview what garbage collection would delete, and why",
        mutating: false,
        input: || input(json!({}), &[]),
        output: || {
            output(
                json!({"deletions": {"type": "array", "items": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "rule": {"type": "string"},
                        "bytes": {"type": "integer"},
                    },
                    "required": ["path", "rule", "bytes"],
                }}}),
                &["deletions"],
            )
        },
        request: || json!({}),
        response: || {
            envelope_example(
                "gc.plan",
                "would free 1.2GiB in 3 deletion(s)",
                json!({"deletions": [{"path": "C:\\Users\\me\\AppData\\Local\\tarn\\build\\9c\\81aa20e4f0c3d2", "rule": "orphaned-worktree", "bytes": 1288490188}]}),
            )
        },
        errors: &[("not_implemented", "garbage collection arrives with EP-004")],
        handler: None,
    },
    Method {
        name: "gc.apply",
        description: "Delete what gc.plan lists",
        mutating: true,
        input: || input(json!({"idempotency_key": idempotency_key()}), &[]),
        output: || {
            output(
                json!({
                    "freed_bytes": {"type": "integer"},
                    "deleted": {"type": "integer"},
                    "busy": {"type": "array", "items": {"type": "string"}, "description": "build-dirs skipped because a build held their lock"},
                    "replayed": {"type": "boolean"},
                }),
                &["freed_bytes", "deleted", "busy"],
            )
        },
        request: || json!({"idempotency_key": "gc-2026-12-14T17"}),
        response: || {
            envelope_example(
                "gc.apply",
                "freed 1.2GiB in 3 deletion(s)",
                json!({"freed_bytes": 1288490188, "deleted": 3, "busy": []}),
            )
        },
        errors: &[("not_implemented", "garbage collection arrives with EP-004")],
        handler: None,
    },
];

pub fn find(name: &str) -> Option<&'static Method> {
    METHODS.iter().find(|m| m.name == name)
}

fn not_found(name: &str) -> TarnError {
    let names: Vec<&str> = METHODS.iter().map(|m| m.name).collect();
    TarnError::new(
        "not_found",
        format!("no method {name:?}; methods: {}", names.join(", ")),
    )
    .data("method", json!(name))
    .next("tarn api list")
}

fn errors_of(m: &Method) -> Vec<Value> {
    COMMON_ERRORS
        .iter()
        .chain(m.errors)
        .map(|(code, description)| json!({"code": code, "description": description}))
        .collect()
}

pub fn list() -> Result<Outcome, TarnError> {
    let methods: Vec<Value> = METHODS
        .iter()
        .map(|m| {
            json!({
                "name": m.name,
                "description": m.description,
                "mutating": m.mutating,
                "implemented": m.handler.is_some(),
            })
        })
        .collect();
    let mut out = Outcome::new(format!("{} methods", METHODS.len()))
        .data("methods", Value::Array(methods))
        .next("tarn api describe units.list");
    out.blocks.push(Block::Table {
        name: "methods".into(),
        fields: ["name", "mutating", "implemented", "description"]
            .map(String::from)
            .to_vec(),
        rows: METHODS
            .iter()
            .map(|m| {
                vec![
                    m.name.to_owned(),
                    m.mutating.to_string(),
                    m.handler.is_some().to_string(),
                    m.description.to_owned(),
                ]
            })
            .collect(),
    });
    Ok(out)
}

fn call_hint(m: &Method) -> String {
    let request = (m.request)();
    let empty = request.as_object().is_some_and(Map::is_empty);
    if empty {
        format!("tarn api call {}", m.name)
    } else {
        format!(
            "tarn api call {} {}",
            m.name,
            shell_quote(&request.to_string())
        )
    }
}

pub fn describe(name: &str) -> Result<Outcome, TarnError> {
    let m = find(name).ok_or_else(|| not_found(name))?;
    let fields = [
        ("input_schema", (m.input)()),
        ("output_schema", (m.output)()),
        ("request_example", (m.request)()),
        ("response_example", (m.response)()),
        ("errors", Value::Array(errors_of(m))),
    ];
    let mut out = Outcome::new(format!("{}: {}", m.name, m.description))
        .data("method", json!(m.name))
        .data("description", json!(m.description))
        .data("mutating", json!(m.mutating))
        .data("implemented", json!(m.handler.is_some()))
        .line(format!("mutating: {}", m.mutating))
        .line(format!("implemented: {}", m.handler.is_some()));
    for (key, value) in fields {
        out = out.line(format!("{key}: {value}")).data(key, value);
    }
    if m.handler.is_some() {
        out = out.next(call_hint(m));
    }
    Ok(out)
}

fn bad_request(field: &str, message: impl Into<String>) -> TarnError {
    let message = message.into();
    let message = if message.starts_with(&format!("{field}:")) {
        message
    } else {
        format!("{field}: {message}")
    };
    TarnError::new("bad_request", message).data("field", json!(field))
}

fn coerce(m: &Method, name: &str, raw: &str) -> Value {
    let schema = (m.input)();
    let ty = schema
        .pointer(&format!("/properties/{name}/type"))
        .and_then(Value::as_str)
        .unwrap_or("string");
    match ty {
        "integer" => raw.parse::<i64>().map_or_else(|_| json!(raw), |n| json!(n)),
        "boolean" => match raw {
            "true" => json!(true),
            "false" => json!(false),
            _ => json!(raw),
        },
        _ => json!(raw),
    }
}

pub fn parse_input(m: &Method, args: &[String]) -> Result<Map<String, Value>, TarnError> {
    let json_text = match args {
        [] => return Ok(Map::new()),
        [one] if one == "-" => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            Some(text)
        }
        [one] if one.trim_start().starts_with('{') => Some(one.clone()),
        _ => None,
    };
    if let Some(text) = json_text {
        return match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => Ok(map),
            Ok(_) => Err(bad_request("input", "the input must be a JSON object")),
            Err(e) => Err(bad_request("input", format!("the input is not JSON: {e}"))),
        };
    }
    let mut map = Map::new();
    for arg in args {
        let Some((name, raw)) = arg.split_once('=') else {
            return Err(bad_request(
                "input",
                format!("{arg:?} is neither a JSON object nor name=value"),
            ));
        };
        map.insert(name.to_owned(), coerce(m, name, raw));
    }
    Ok(map)
}

pub fn invoke(name: &str, input: Map<String, Value>) -> Result<Outcome, TarnError> {
    let m = find(name).ok_or_else(|| not_found(name))?;
    let value = Value::Object(input);
    if let Err(v) = schema::validate(&(m.input)(), &value) {
        return Err(bad_request(&v.field, format!("{}: {}", v.field, v.message))
            .next(format!("tarn api describe {}", m.name)));
    }
    let Value::Object(input) = value else {
        return Err(bad_request("input", "the input must be a JSON object"));
    };
    let Some(handler) = m.handler else {
        return Err(TarnError::new(
            "not_implemented",
            format!("{} is described but not implemented yet", m.name),
        )
        .next("tarn api list"));
    };
    match input.get("idempotency_key").and_then(Value::as_str) {
        Some(key) if m.mutating => {
            let root = config::root()?;
            let mut idx = index::Index::open(&root)?;
            idx.idempotent(m.name, key, || handler(&input))
        }
        _ => handler(&input),
    }
}

pub fn call(name: &str, args: &[String]) -> Result<Outcome, TarnError> {
    let m = find(name).ok_or_else(|| not_found(name))?;
    let input = parse_input(m, args)?;
    invoke(m.name, input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_example_matches_its_schema() {
        for m in METHODS {
            schema::validate(&(m.input)(), &(m.request)())
                .unwrap_or_else(|v| panic!("{} request: {v:?}", m.name));
            schema::validate(&(m.output)(), &(m.response)())
                .unwrap_or_else(|v| panic!("{} response: {v:?}", m.name));
        }
    }

    #[test]
    fn pairs_follow_the_schema_types() {
        let m = find("config.set").unwrap();
        let map = parse_input(m, &["key=budget".into(), "value=80GiB".into()]).unwrap();
        assert_eq!(map["value"], "80GiB");
        assert_eq!(
            parse_input(m, &["oops".into()]).unwrap_err().code,
            "bad_request"
        );
    }
}
