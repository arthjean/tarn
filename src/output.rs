//! The output contract shared by every command (US-002).
//!
//! Text mode: the first stdout line is a one-line verdict, lists of uniform
//! records are printed in TOON, and a suggested follow-up is a final line
//! starting with `next: `. Text output is capped at [`TEXT_LINE_CAP`] lines
//! unless `--all` is given. JSON mode (`--json`): stdout is one JSON object
//! holding `schema_version`, `command` and `ok`.

use std::io::Write;

use serde_json::{Map, Value, json};

use crate::toon;

/// Version of the JSON envelope. Bump on any breaking change to its shape.
pub const SCHEMA_VERSION: u64 = 1;

/// Maximum number of text lines printed without `--all` (A7).
pub const TEXT_LINE_CAP: usize = 200;

/// Process exit codes. They are part of the public contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Ok = 0,
    Failure = 1,
    Usage = 2,
}

/// A block of text output after the verdict.
#[derive(Debug, Clone)]
pub enum Block {
    /// One line of text. Must not contain a newline.
    Line(String),
    /// Verbatim multi-line text, such as a file preview.
    Raw(String),
    /// A list of uniform records, printed in TOON.
    Table {
        name: String,
        fields: Vec<String>,
        rows: Vec<Vec<String>>,
    },
}

/// The result of a command that ran to completion.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub verdict: String,
    pub blocks: Vec<Block>,
    pub next: Option<String>,
    /// Fields merged into the JSON envelope.
    pub data: Map<String, Value>,
    /// Set when the command completed but its result is a failure, such as
    /// `tarn doctor` finding an error. The text output is still printed on
    /// stdout; the process exits 1 and JSON carries `ok: false`.
    pub failure: Option<(&'static str, String)>,
}

impl Outcome {
    pub fn new(verdict: impl Into<String>) -> Self {
        Self {
            verdict: verdict.into(),
            ..Self::default()
        }
    }

    pub fn line(mut self, line: impl Into<String>) -> Self {
        self.blocks.push(Block::Line(line.into()));
        self
    }

    pub fn next(mut self, command: impl Into<String>) -> Self {
        self.next = Some(command.into());
        self
    }

    pub fn data(mut self, key: &str, value: Value) -> Self {
        self.data.insert(key.to_owned(), value);
        self
    }
}

/// A command failure: a stable machine-readable code and a human message.
#[derive(Debug, Clone)]
pub struct TarnError {
    pub code: &'static str,
    pub message: String,
    pub next: Option<String>,
    pub data: Map<String, Value>,
}

impl TarnError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            next: None,
            data: Map::new(),
        }
    }

    pub fn next(mut self, command: impl Into<String>) -> Self {
        self.next = Some(command.into());
        self
    }

    pub fn data(mut self, key: &str, value: Value) -> Self {
        self.data.insert(key.to_owned(), value);
        self
    }
}

impl std::fmt::Display for TarnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl From<std::io::Error> for TarnError {
    fn from(err: std::io::Error) -> Self {
        TarnError::new("io_error", err.to_string())
    }
}

/// How the current invocation wants its output.
#[derive(Debug, Clone)]
pub struct Ctx {
    pub json: bool,
    pub all: bool,
    /// Dotted command name used in the JSON envelope, such as `config.get`.
    pub command: String,
    /// The arguments after the program name, used to build the `--all` hint.
    pub invocation: Vec<String>,
}

impl Ctx {
    /// The current command line, with `--all` appended, as a `next:` hint.
    fn rerun_with_all(&self) -> String {
        let mut parts = vec!["tarn".to_owned()];
        parts.extend(self.invocation.iter().map(|a| shell_quote(a)));
        parts.push("--all".to_owned());
        parts.join(" ")
    }
}

/// Quote an argument so that a POSIX shell and PowerShell both read it back.
pub fn shell_quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@,+%\\{}".contains(c));
    if plain {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "''"))
    }
}

/// Replace control characters other than newline and tab, so that text taken
/// from untrusted files (a repository's Cargo config) never reaches the
/// terminal as a command sequence. JSON output keeps exact values.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                char::REPLACEMENT_CHARACTER
            } else {
                c
            }
        })
        .collect()
}

/// Render a command result and return the exit code.
pub fn emit(ctx: &Ctx, result: Result<Outcome, TarnError>) -> Exit {
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let (text, code) = match result {
        Ok(outcome) => {
            let code = if outcome.failure.is_some() {
                Exit::Failure
            } else {
                Exit::Ok
            };
            if ctx.json {
                (render_outcome_json(ctx, &outcome), code)
            } else {
                (render_text(ctx, &outcome), code)
            }
        }
        Err(err) => {
            if ctx.json {
                (render_error_json(&ctx.command, &err), Exit::Failure)
            } else {
                let mut msg = format!("error[{}]: {}\n", err.code, err.message);
                if let Some(next) = &err.next {
                    msg.push_str(&format!("next: {next}\n"));
                }
                let _ = std::io::stderr().write_all(sanitize(&msg).as_bytes());
                return Exit::Failure;
            }
        }
    };
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
    code
}

fn envelope(command: &str, ok: bool) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("schema_version".into(), json!(SCHEMA_VERSION));
    map.insert("command".into(), json!(command));
    map.insert("ok".into(), json!(ok));
    map
}

fn render_outcome_json(ctx: &Ctx, outcome: &Outcome) -> String {
    let mut map = envelope(&ctx.command, outcome.failure.is_none());
    map.insert("verdict".into(), json!(outcome.verdict));
    for (k, v) in &outcome.data {
        map.insert(k.clone(), v.clone());
    }
    if let Some((code, message)) = &outcome.failure {
        map.insert("error".into(), json!({ "code": code, "message": message }));
    }
    if let Some(next) = &outcome.next {
        map.insert("next".into(), json!(next));
    }
    format!("{}\n", Value::Object(map))
}

/// JSON for a failure, including a usage error caught before dispatch.
pub fn render_error_json(command: &str, err: &TarnError) -> String {
    let mut map = envelope(command, false);
    for (k, v) in &err.data {
        map.insert(k.clone(), v.clone());
    }
    map.insert(
        "error".into(),
        json!({ "code": err.code, "message": err.message }),
    );
    if let Some(next) = &err.next {
        map.insert("next".into(), json!(next));
    }
    format!("{}\n", Value::Object(map))
}

fn render_text(ctx: &Ctx, outcome: &Outcome) -> String {
    let mut lines: Vec<String> = vec![outcome.verdict.clone()];
    for block in &outcome.blocks {
        match block {
            Block::Line(line) => lines.push(line.clone()),
            Block::Raw(text) => lines.extend(text.lines().map(str::to_owned)),
            Block::Table { name, fields, rows } => {
                lines.extend(toon::table(name, fields, rows).lines().map(str::to_owned));
            }
        }
    }
    if let Some(next) = &outcome.next {
        lines.push(format!("next: {next}"));
    }
    if !ctx.all && lines.len() > TEXT_LINE_CAP {
        lines.truncate(TEXT_LINE_CAP - 1);
        lines.push(format!("next: {}", ctx.rerun_with_all()));
    }
    let mut text = sanitize(&lines.join("\n"));
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(all: bool) -> Ctx {
        Ctx {
            json: false,
            all,
            command: "x".into(),
            invocation: vec!["init".into(), "--check".into()],
        }
    }

    #[test]
    fn long_text_is_capped_with_an_all_hint() {
        let mut outcome = Outcome::new("verdict");
        for i in 0..300 {
            outcome = outcome.line(format!("l{i}"));
        }
        let text = render_text(&ctx(false), &outcome.clone());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), TEXT_LINE_CAP);
        assert_eq!(lines[199], "next: tarn init --check --all");
        let full = render_text(&ctx(true), &outcome);
        assert_eq!(full.lines().count(), 301);
    }

    #[test]
    fn quoting_keeps_plain_args_and_quotes_spaces() {
        assert_eq!(shell_quote("C:\\x/y"), "C:\\x/y");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it''s'");
    }
}
