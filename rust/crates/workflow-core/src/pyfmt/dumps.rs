//! `json.dumps` with Python's DEFAULT `ensure_ascii=True`, as the journals,
//! guards, claims, owner-progress records and the identity document are written
//! (port slice 3d). The state file itself uses `ensure_ascii=False` and goes
//! through [`crate::json::canonical_state_bytes`].
//!
//! Both functions build on the D-008 writers: the text those produce is the
//! `ensure_ascii=False` text, and the only difference to `ensure_ascii=True` is
//! that every character outside `0x20..=0x7e` is written as `\uXXXX` (lowercase
//! hex, surrogate pairs above the BMP; DEL included, since Python's
//! `ESCAPE_ASCII` is `[^\ -~]`). Controls below `0x20` are already escaped.

use serde_json::{Map, Value};

use crate::errors::WorkflowError;
use crate::json::{canonical_state_bytes, compact_sorted_bytes, default_sorted_bytes, JsonError};

fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(o) => {
            let mut entries: Vec<(&String, &Value)> = o.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let mut m = Map::new();
            for (k, v) in entries {
                m.insert(k.clone(), sorted(v));
            }
            Value::Object(m)
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

fn ascii_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let cp = c as u32;
        if (0x20..=0x7e).contains(&cp) || cp < 0x20 {
            out.push(c);
        } else if cp > 0xffff {
            let v = cp - 0x10000;
            out.push_str(&format!(
                "\\u{:04x}\\u{:04x}",
                0xd800 + (v >> 10),
                0xdc00 + (v & 0x3ff)
            ));
        } else {
            out.push_str(&format!("\\u{cp:04x}"));
        }
    }
    out
}

fn refusal(e: JsonError) -> WorkflowError {
    WorkflowError::builtin("ValueError", e.to_string())
}

/// `json.dumps(value, indent=2)` (keys in insertion order, no trailing newline).
pub fn dumps_indent2(value: &Value) -> Result<String, WorkflowError> {
    let bytes = canonical_state_bytes(value).map_err(refusal)?;
    let text = String::from_utf8(bytes).expect("the writer emits UTF-8");
    let text = text.strip_suffix('\n').unwrap_or(&text);
    Ok(ascii_escape(text))
}

/// `json.dumps(value, indent=2, sort_keys=True)` (no trailing newline).
pub fn dumps_indent2_sorted(value: &Value) -> Result<String, WorkflowError> {
    let bytes = canonical_state_bytes(&sorted(value)).map_err(refusal)?;
    let text = String::from_utf8(bytes).expect("the writer emits UTF-8");
    let text = text.strip_suffix('\n').unwrap_or(&text);
    Ok(ascii_escape(text))
}

/// `json.dumps(value, sort_keys=True, separators=(",", ":"))`.
pub fn dumps_compact_sorted(value: &Value) -> Result<String, WorkflowError> {
    let bytes = compact_sorted_bytes(value).map_err(refusal)?;
    Ok(ascii_escape(
        &String::from_utf8(bytes).expect("the writer emits UTF-8"),
    ))
}

/// `json.dumps(value, sort_keys=True, ensure_ascii=False)`: keys sorted, Python's DEFAULT
/// separators `", "` and `": "`, no indent, no trailing newline (slice P8, the envelope of
/// `workflow_protocol.main`). A float or a nesting past D-008's limit is the writer's refusal.
pub fn dumps_default_sorted(value: &Value) -> Result<String, WorkflowError> {
    let bytes = default_sorted_bytes(value).map_err(refusal)?;
    Ok(String::from_utf8(bytes).expect("the writer emits UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn indent_sorted_ascii() {
        assert_eq!(
            dumps_indent2_sorted(&v(r#"{"b":[1,{"z":null,"a":"é\u007f😀"}],"a":{}}"#)).unwrap(),
            "{\n  \"a\": {},\n  \"b\": [\n    1,\n    {\n      \"a\": \"\\u00e9\\u007f\\ud83d\\ude00\",\n      \"z\": null\n    }\n  ]\n}"
        );
    }

    #[test]
    fn compact_sorted_ascii() {
        assert_eq!(
            dumps_compact_sorted(&v(r#"{"b":"é","a":[]}"#)).unwrap(),
            "{\"a\":[],\"b\":\"\\u00e9\"}"
        );
    }

    #[test]
    fn default_sorted_unicode() {
        // CPython 3.14: json.dumps(value, sort_keys=True, ensure_ascii=False)
        let value = v(
            r#"{"b":[1,{"z":null,"a":"é\u007f😀\n\u0001"}],"a":{},"c":[],"é":true,"Z":-0,"big":123456789012345678901234567890}"#,
        );
        assert_eq!(
            dumps_default_sorted(&value).unwrap(),
            "{\"Z\": 0, \"a\": {}, \"b\": [1, {\"a\": \"é\u{7f}😀\\n\\u0001\", \"z\": null}], \"big\": 123456789012345678901234567890, \"c\": [], \"é\": true}"
        );
    }

    #[test]
    fn default_sorted_scalars_and_empties() {
        assert_eq!(dumps_default_sorted(&v("[]")).unwrap(), "[]");
        assert_eq!(dumps_default_sorted(&v("{}")).unwrap(), "{}");
        assert_eq!(dumps_default_sorted(&v("null")).unwrap(), "null");
        assert_eq!(
            dumps_default_sorted(&v("\"a\\\"b\"")).unwrap(),
            "\"a\\\"b\""
        );
        assert_eq!(
            dumps_default_sorted(&v(r#"[[], {}, [{}]]"#)).unwrap(),
            "[[], {}, [{}]]"
        );
    }

    #[test]
    fn default_sorted_refuses_a_float() {
        assert!(dumps_default_sorted(&v("1.5")).is_err());
        assert!(dumps_default_sorted(&v(r#"{"a": [1e3]}"#)).is_err());
    }
}
