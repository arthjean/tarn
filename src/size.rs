//! Byte sizes as written by people: `80GiB`, `1.5 TB`, `1048576`.

const UNITS: &[(&str, u64)] = &[
    ("tib", 1 << 40),
    ("gib", 1 << 30),
    ("mib", 1 << 20),
    ("kib", 1 << 10),
    ("tb", 1_000_000_000_000),
    ("gb", 1_000_000_000),
    ("mb", 1_000_000),
    ("kb", 1_000),
    ("b", 1),
];

/// Parse a size. Units are case-insensitive; a bare number is bytes.
pub fn parse(input: &str) -> Option<u64> {
    let s = input.trim().to_ascii_lowercase();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (number, unit) = s.split_at(split);
    let unit = unit.trim();
    let factor = if unit.is_empty() {
        1
    } else {
        UNITS.iter().find(|(name, _)| *name == unit)?.1
    };
    if number.is_empty() {
        return None;
    }
    if let Ok(whole) = number.parse::<u64>() {
        return whole.checked_mul(factor);
    }
    let value: f64 = number.parse().ok()?;
    let bytes = value * factor as f64;
    if !bytes.is_finite() || bytes < 0.0 || bytes > u64::MAX as f64 {
        return None;
    }
    Some(bytes.floor() as u64)
}

/// Format exactly, in the largest binary unit that divides the value.
pub fn format_exact(bytes: u64) -> String {
    for (name, factor) in [
        ("TiB", 1u64 << 40),
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ] {
        if bytes >= factor && bytes.is_multiple_of(factor) {
            return format!("{}{}", bytes / factor, name);
        }
    }
    format!("{bytes}B")
}

/// Format for reading, rounded to one decimal.
pub fn format_human(bytes: u64) -> String {
    for (name, factor) in [
        ("TiB", 1u64 << 40),
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ] {
        if bytes >= factor {
            return format!("{:.1}{}", bytes as f64 / factor as f64, name);
        }
    }
    format!("{bytes}B")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats() {
        assert_eq!(parse("80GiB"), Some(80 << 30));
        assert_eq!(parse("80 gib"), Some(80 << 30));
        assert_eq!(parse("1.5GiB"), Some(1536 << 20));
        assert_eq!(parse("2TB"), Some(2_000_000_000_000));
        assert_eq!(parse("123"), Some(123));
        assert_eq!(parse("banana"), None);
        assert_eq!(parse("GiB"), None);
        assert_eq!(parse("-1GiB"), None);
        assert_eq!(format_exact(80 << 30), "80GiB");
        assert_eq!(format_exact(1536 << 20), "1536MiB");
        assert_eq!(format_exact(7), "7B");
        assert_eq!(format_human(3 << 29), "1.5GiB");
    }
}
