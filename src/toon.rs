pub fn table(name: &str, fields: &[String], rows: &[Vec<String>]) -> String {
    let mut out = format!("{}[{}]{{{}}}:", name, rows.len(), fields.join(","));
    for row in rows {
        out.push_str("\n  ");
        let cells: Vec<String> = row.iter().map(|v| value(v)).collect();
        out.push_str(&cells.join(","));
    }
    out
}

pub fn value(raw: &str) -> String {
    if needs_quotes(raw) {
        let mut q = String::with_capacity(raw.len() + 2);
        q.push('"');
        for c in raw.chars() {
            match c {
                '"' => q.push_str("\\\""),
                '\\' => q.push_str("\\\\"),
                '\n' => q.push_str("\\n"),
                '\r' => q.push_str("\\r"),
                '\t' => q.push_str("\\t"),
                c if c.is_control() => q.push(char::REPLACEMENT_CHARACTER),
                c => q.push(c),
            }
        }
        q.push('"');
        q
    } else {
        raw.to_owned()
    }
}

fn needs_quotes(raw: &str) -> bool {
    raw.is_empty()
        || raw != raw.trim()
        || matches!(raw, "true" | "false" | "null")
        || raw.starts_with('-')
        || looks_numeric(raw)
        || raw
            .chars()
            .any(|c| matches!(c, ',' | ':' | '"' | '\\' | '[' | ']' | '{' | '}') || c.is_control())
}

fn looks_numeric(raw: &str) -> bool {
    raw.parse::<f64>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_a_table() {
        let t = table(
            "findings",
            &["severity".into(), "code".into(), "message".into()],
            &[vec!["error".into(), "x".into(), "a, b".into()]],
        );
        assert_eq!(t, "findings[1]{severity,code,message}:\n  error,x,\"a, b\"");
    }

    #[test]
    fn quotes_ambiguous_values() {
        assert_eq!(value(""), "\"\"");
        assert_eq!(value("42"), "\"42\"");
        assert_eq!(value("true"), "\"true\"");
        assert_eq!(value("C:\\x"), "\"C:\\\\x\"");
        assert_eq!(value("plain text"), "plain text");
        assert_eq!(value("a\u{1b}[2Jb"), "\"a\u{FFFD}[2Jb\"");
    }
}
