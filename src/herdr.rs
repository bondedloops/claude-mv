//! Herdr pane folders in $HERDR_HOME/session.json.

use crate::matcher::Matcher;
use serde_json::{Map, Value};
use std::fs;
use std::path::Path;

/// Python-json-compatible dump: indent 2 if the original was multi-line,
/// compact otherwise; trailing newline kept.
pub fn dumps_like(v: &Value, raw: &[u8]) -> Vec<u8> {
    let trimmed = raw.trim_ascii();
    let mut out = if trimmed.contains(&b'\n') {
        serde_json::to_vec_pretty(v).expect("serialize")
    } else {
        serde_json::to_vec(v).expect("serialize")
    };
    if raw.ends_with(b"\n") {
        out.push(b'\n');
    }
    out
}

fn walk(o: &Value, ptr: &str, rx: &Matcher, new: &str, hits: &mut Vec<(String, String)>) -> Value {
    match o {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, v) in m {
                let nk = if rx.is_match(k.as_bytes()) {
                    hits.push((format!("{ptr}/<key>"), k.clone()));
                    rx.replace_str(k, new).0
                } else {
                    k.clone()
                };
                let nv = walk(v, &format!("{ptr}/{k}"), rx, new, hits);
                out.insert(nk, nv);
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(
            a.iter()
                .enumerate()
                .map(|(i, v)| walk(v, &format!("{ptr}/{i}"), rx, new, hits))
                .collect(),
        ),
        Value::String(s) if rx.is_match(s.as_bytes()) => {
            hits.push((ptr.to_string(), s.clone()));
            Value::String(rx.replace_str(s, new).0)
        }
        other => other.clone(),
    }
}

/// Parse session.json and rewrite every string mentioning old (keys too).
/// None if it is missing or does not parse.
pub fn scan(path: &Path, old: &str, new: &str) -> Option<(Value, Vec<(String, String)>)> {
    let raw = fs::read(path).ok()?;
    scan_bytes(&raw, old, new)
}

pub fn scan_bytes(raw: &[u8], old: &str, new: &str) -> Option<(Value, Vec<(String, String)>)> {
    let data: Value = serde_json::from_slice(raw).ok()?;
    let rx = Matcher::new(old.as_bytes());
    let mut hits = Vec::new();
    let out = walk(&data, "", &rx, new, &mut hits);
    Some((out, hits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_keys_and_values_keeps_order_and_format() {
        let raw = b"{\n  \"z\": 1.50,\n  \"/o/p\": {\"cwd\": \"/o/p/app\", \"x\": [\"/o/p2\", \"/o/p\"]}\n}\n";
        let (v, hits) = scan_bytes(raw, "/o/p", "/n").unwrap();
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0], ("/<key>".to_string(), "/o/p".to_string()));
        assert_eq!(hits[1].0, "//o/p/cwd");
        let out = String::from_utf8(dumps_like(&v, raw)).unwrap();
        assert_eq!(
            out,
            "{\n  \"z\": 1.50,\n  \"/n\": {\n    \"cwd\": \"/n/app\",\n    \"x\": [\n      \"/o/p2\",\n      \"/n\"\n    ]\n  }\n}\n"
        );
        let compact = dumps_like(&v, b"{\"a\":1}");
        assert!(!compact.contains(&b'\n'));
    }
}
