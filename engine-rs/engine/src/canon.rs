//! State digests that match engine-rs/scripts/canon.ts: JSON with object keys
//! sorted, then SHA-256, first 16 hex digits.
//!
//! canon.ts sorts the keys and builds a new object, and JavaScript objects
//! list integer-like keys first, in numeric order, then the other keys in
//! insertion order. So the canonical order is: array-index keys ascending by
//! value, then the remaining keys sorted by UTF-16 code units.
use std::cmp::Ordering;

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// A key JavaScript treats as an array index: "0", or digits without a
/// leading zero, below 2^32 - 1.
fn array_index(key: &str) -> Option<u64> {
    if key.is_empty() || key.len() > 10 || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    key.parse::<u64>().ok().filter(|&n| n < 4_294_967_295)
}

fn key_order(a: &str, b: &str) -> Ordering {
    match (array_index(a), array_index(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.encode_utf16().cmp(b.encode_utf16()),
    }
}

fn write(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| key_order(a, b));
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("key serializes"));
                out.push(':');
                write(&map[key], out);
            }
            out.push('}');
        }
        other => out.push_str(&serde_json::to_string(other).expect("value serializes")),
    }
}

pub fn canonical<T: Serialize>(value: &T) -> String {
    let value = serde_json::to_value(value).expect("state serializes");
    let mut out = String::new();
    write(&value, &mut out);
    out
}

pub fn digest<T: Serialize>(value: &T) -> String {
    let hash = Sha256::digest(canonical(value).as_bytes());
    hash.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_in_javascript_order() {
        let value = serde_json::json!({ "b": 1, "10": 2, "2": 3, "a": { "01": 4, "1": 5 } });
        assert_eq!(canonical(&value), r#"{"2":3,"10":2,"a":{"1":5,"01":4},"b":1}"#);
    }
}
