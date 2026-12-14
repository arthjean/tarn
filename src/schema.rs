use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub field: String,
    pub message: String,
}

pub fn validate(schema: &Value, value: &Value) -> Result<(), Violation> {
    check(schema, value, "")
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn violation(path: &str, message: String) -> Violation {
    Violation {
        field: if path.is_empty() {
            "input".to_owned()
        } else {
            path.to_owned()
        },
        message,
    }
}

fn matches_type(ty: &str, v: &Value) -> bool {
    match ty {
        "object" => v.is_object(),
        "string" => v.is_string(),
        "integer" => v.is_i64() || v.is_u64(),
        "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "null" => v.is_null(),
        _ => false,
    }
}

fn check(schema: &Value, value: &Value, path: &str) -> Result<(), Violation> {
    if let Some(t) = schema.get("type") {
        let types: Vec<&str> = match t {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !types.iter().any(|ty| matches_type(ty, value)) {
            return Err(violation(path, format!("expected {}", types.join(" or "))));
        }
    }
    if let Some(Value::Array(options)) = schema.get("enum")
        && !options.contains(value)
    {
        let names: Vec<String> = options.iter().map(Value::to_string).collect();
        return Err(violation(
            path,
            format!("must be one of {}", names.join(", ")),
        ));
    }
    if let (Some(min), Some(s)) = (
        schema.get("minLength").and_then(Value::as_u64),
        value.as_str(),
    ) && (s.chars().count() as u64) < min
    {
        return Err(violation(
            path,
            format!("must hold at least {min} character(s)"),
        ));
    }
    if let Value::Object(map) = value {
        let props = schema.get("properties").and_then(Value::as_object);
        if let Some(Value::Array(required)) = schema.get("required") {
            for name in required.iter().filter_map(Value::as_str) {
                if !map.contains_key(name) {
                    return Err(violation(&join(path, name), "is required".to_owned()));
                }
            }
        }
        for (key, v) in map {
            match props.and_then(|p| p.get(key)) {
                Some(s) => check(s, v, &join(path, key))?,
                None if schema.get("additionalProperties") == Some(&Value::Bool(false)) => {
                    return Err(violation(
                        &join(path, key),
                        "is not a known field".to_owned(),
                    ));
                }
                None => {}
            }
        }
    }
    if let (Value::Array(items), Some(item_schema)) = (value, schema.get("items")) {
        for (i, item) in items.iter().enumerate() {
            let base = if path.is_empty() { "input" } else { path };
            check(item_schema, item, &format!("{base}[{i}]"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "key": {"type": "string", "minLength": 1},
                "mode": {"type": "string", "enum": ["a", "b"]},
                "n": {"type": "integer"}
            },
            "required": ["key"],
            "additionalProperties": false
        })
    }

    fn field(v: Value) -> Option<String> {
        validate(&schema(), &v).err().map(|e| e.field)
    }

    #[test]
    fn names_the_offending_field() {
        assert_eq!(field(json!({"key": "x"})), None);
        assert_eq!(field(json!({})), Some("key".into()));
        assert_eq!(field(json!({"key": 3})), Some("key".into()));
        assert_eq!(field(json!({"key": ""})), Some("key".into()));
        assert_eq!(field(json!({"key": "x", "mode": "c"})), Some("mode".into()));
        assert_eq!(field(json!({"key": "x", "n": "1"})), Some("n".into()));
        assert_eq!(field(json!({"key": "x", "zz": 1})), Some("zz".into()));
        assert_eq!(field(json!([])), Some("input".into()));
    }
}
