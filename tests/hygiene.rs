#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

const SKIPPED_ROOT_DIRS: [&str; 3] = [".git", "target", ".test-tmp"];
const DOCUMENT_EXTENSIONS: [&str; 6] = ["md", "markdown", "txt", "rst", "adoc", "org"];
const SCRIPT_EXTENSIONS: [&str; 4] = ["sh", "bash", "ps1", "psm1"];
const TOOL_DIRECTIVES: [&str; 3] = ["#!", "# shellcheck", "#Requires"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            let skipped = dir == root
                && SKIPPED_ROOT_DIRS
                    .iter()
                    .any(|name| entry.file_name() == *name);
            if !skipped {
                collect(root, &path, out);
            }
        } else if kind.is_file() {
            let relative = path.strip_prefix(root).unwrap();
            let parts: Vec<_> = relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            out.push(parts.join("/"));
        }
    }
}

fn repository_files() -> Vec<String> {
    let root = root();
    let mut files = Vec::new();
    collect(&root, &root, &mut files);
    files
}

fn file_name(relative: &str) -> &str {
    relative.rsplit('/').next().unwrap_or(relative)
}

fn extension(relative: &str) -> Option<&str> {
    let name = file_name(relative);
    name.rfind('.')
        .filter(|&dot| dot > 0)
        .map(|dot| &name[dot + 1..])
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

fn count_newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b == b'\n').count()
}

fn utf8_len(first: u8) -> usize {
    match first {
        0..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

fn raw_string_end(b: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    if matches!(b.get(j), Some(b'b' | b'c')) {
        j += 1;
    }
    if b.get(j) != Some(&b'r') {
        return None;
    }
    j += 1;
    let hashes = b[j..].iter().take_while(|&&x| x == b'#').count();
    j += hashes;
    if b.get(j) != Some(&b'"') {
        return None;
    }
    j += 1;
    let mut closing = vec![b'"'];
    closing.extend(std::iter::repeat_n(b'#', hashes));
    Some(
        b[j..]
            .windows(closing.len())
            .position(|w| w == closing.as_slice())
            .map_or(b.len(), |p| j + p + closing.len()),
    )
}

fn char_literal_end(b: &[u8], quote: usize) -> Option<usize> {
    let mut j = quote + 1;
    match *b.get(j)? {
        b'\\' => {
            j += 1;
            match *b.get(j)? {
                b'x' => j += 3,
                b'u' => j += b[j..].iter().position(|&x| x == b'}')? + 1,
                _ => j += 1,
            }
        }
        b'\'' | b'\n' => return None,
        first => j += utf8_len(first),
    }
    (b.get(j) == Some(&b'\'')).then_some(j + 1)
}

fn rust_comment_lines(text: &str) -> Vec<usize> {
    let b = text.as_bytes();
    let mut lines = Vec::new();
    let mut line = 1;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"//") {
            lines.push(line);
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i..].starts_with(b"/*") {
            lines.push(line);
            let mut depth = 1;
            i += 2;
            while i < b.len() && depth > 0 {
                if b[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    if b[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
            continue;
        }
        let starts_token = i == 0 || !is_ident(b[i - 1]);
        if starts_token && let Some(end) = raw_string_end(b, i) {
            line += count_newlines(&b[i..end]);
            i = end;
            continue;
        }
        if c == b'"' || (starts_token && matches!(c, b'b' | b'c') && b.get(i + 1) == Some(&b'"')) {
            let mut j = if c == b'"' { i + 1 } else { i + 2 };
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            let end = (j + 1).min(b.len());
            line += count_newlines(&b[i..end]);
            i = end;
            continue;
        }
        if c == b'\'' || (starts_token && c == b'b' && b.get(i + 1) == Some(&b'\'')) {
            let quote = if c == b'\'' { i } else { i + 1 };
            i = char_literal_end(b, quote).unwrap_or(quote + 1);
            continue;
        }
        if is_ident(c) {
            while i < b.len() && is_ident(b[i]) {
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    lines
}

fn toml_comment_lines(text: &str) -> Vec<usize> {
    let b = text.as_bytes();
    let mut lines = Vec::new();
    let mut line = 1;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\n' => {
                line += 1;
                i += 1;
            }
            b'#' => {
                lines.push(line);
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            quote @ (b'"' | b'\'') => {
                let delimiter = if b[i..].starts_with(&[quote; 3]) {
                    vec![quote; 3]
                } else {
                    vec![quote]
                };
                let mut j = i + delimiter.len();
                while j < b.len() && !b[j..].starts_with(&delimiter) {
                    j += if quote == b'"' && b[j] == b'\\' { 2 } else { 1 };
                }
                let end = (j + delimiter.len()).min(b.len());
                line += count_newlines(&b[i..end]);
                i = end;
            }
            _ => i += 1,
        }
    }
    lines
}

fn script_comment_lines(text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(index, raw)| {
            let line = raw.trim_start();
            line.starts_with('#')
                && !(*index == 0 && line.starts_with("#!"))
                && !TOOL_DIRECTIVES[1..].iter().any(|d| line.starts_with(d))
        })
        .map(|(index, _)| index + 1)
        .collect()
}

fn is_script(relative: &str, text: &str) -> bool {
    match extension(relative) {
        Some(ext) => SCRIPT_EXTENSIONS.contains(&ext),
        None => text
            .lines()
            .next()
            .is_some_and(|first| first.starts_with(TOOL_DIRECTIVES[0]) && first.contains("sh")),
    }
}

fn comment_lines(relative: &str) -> Vec<usize> {
    let Ok(text) = fs::read_to_string(root().join(relative)) else {
        return Vec::new();
    };
    match extension(relative) {
        Some("rs") => rust_comment_lines(&text),
        Some("toml") => toml_comment_lines(&text),
        _ if is_script(relative, &text) => script_comment_lines(&text),
        _ => Vec::new(),
    }
}

fn is_document(relative: &str) -> bool {
    relative.starts_with("docs/")
        || file_name(relative)
            .to_ascii_uppercase()
            .starts_with("README")
        || extension(relative)
            .is_some_and(|ext| DOCUMENT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn is_allowed_document(relative: &str) -> bool {
    relative == "RULES.md"
        || matches!(file_name(relative), "AGENTS.md" | "CLAUDE.md")
        || relative
            .strip_prefix("tasks/prd-")
            .is_some_and(|rest| rest.ends_with(".md") && !rest.contains('/'))
        || relative.strip_prefix("tasks/").is_some_and(|rest| {
            rest.split_once('/').is_some_and(|(feature, file)| {
                !feature.is_empty() && matches!(file, "brief.md" | "tasks.md")
            })
        })
}

#[test]
fn no_first_party_source_carries_a_comment() {
    let findings: Vec<String> = repository_files()
        .iter()
        .flat_map(|relative| {
            comment_lines(relative)
                .into_iter()
                .map(move |line| format!("{relative}:{line}"))
        })
        .collect();
    assert!(
        findings.is_empty(),
        "RULES.md R6.1 forbids comments, found:\n{}",
        findings.join("\n")
    );
}

#[test]
fn the_repository_holds_no_document_besides_the_rules_agent_guidance_and_plans() {
    let findings: Vec<String> = repository_files()
        .into_iter()
        .filter(|relative| is_document(relative) && !is_allowed_document(relative))
        .collect();
    assert!(
        findings.is_empty(),
        "RULES.md R6.3 forbids documentation files, found:\n{}",
        findings.join("\n")
    );
}

#[test]
fn rust_comments_are_found_and_look_alikes_are_not() {
    assert_eq!(rust_comment_lines("let a = 1; // x\nlet b = 2;"), vec![1]);
    assert_eq!(
        rust_comment_lines("/// a\n//! b\n/* c\n*/ fn f() {}"),
        vec![1, 2, 3]
    );
    assert_eq!(rust_comment_lines("/* a /* b */ c */\n// d"), vec![1, 2]);
    assert!(rust_comment_lines("let u = \"https://x\";").is_empty());
    assert!(rust_comment_lines("let s = r#\"a \"// b\"#;").is_empty());
    assert!(rust_comment_lines("let s = b\"/* x */\";").is_empty());
    assert!(rust_comment_lines("let q = '\"'; let r = \"//\";").is_empty());
    assert!(rust_comment_lines("fn f<'a>(x: &'a str) -> &'a str { x }").is_empty());
    assert!(rust_comment_lines("let e = \"\\\"//\";").is_empty());
    assert_eq!(rust_comment_lines("let s = \"a\nb\";\n// c"), vec![3]);
}

#[test]
fn toml_comments_are_found_and_hashes_in_strings_are_not() {
    assert_eq!(toml_comment_lines("# a\nk = 1 # b\n"), vec![1, 2]);
    assert!(toml_comment_lines("k = \"#x\"\nl = '#y'\n").is_empty());
    assert_eq!(
        toml_comment_lines("k = \"\"\"\n# not\n\"\"\"\n# yes"),
        vec![4]
    );
}

#[test]
fn script_comments_spare_tool_directives() {
    assert_eq!(
        script_comment_lines(
            "#!/usr/bin/env bash\n# shellcheck disable=SC2034\n# note\necho 1\n  # indented"
        ),
        vec![3, 5]
    );
    assert_eq!(
        script_comment_lines("#Requires -Version 7\n# note"),
        vec![2]
    );
}

#[test]
fn documents_are_recognized_and_allowed_files_are_spared() {
    for document in [
        "README",
        "readme.md",
        "docs/x.sh",
        "src/notes.txt",
        "tasks/sub/prd-x.md",
        "tasks/gc/notes.md",
        "tasks/gc/sub/brief.md",
        "tasks//tasks.md",
    ] {
        assert!(
            is_document(document) && !is_allowed_document(document),
            "{document}"
        );
    }
    for allowed in [
        "RULES.md",
        "AGENTS.md",
        "src/CLAUDE.md",
        "tasks/prd-tarn.md",
        "tasks/gc/brief.md",
        "tasks/gc/tasks.md",
    ] {
        assert!(is_allowed_document(allowed), "{allowed}");
    }
    assert!(!is_document("tasks/prd-tarn-status.json"));
}
