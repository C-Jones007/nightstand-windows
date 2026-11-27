//! Small helpers for walking InnerTube's and Spotify's deeply nested JSON.

use serde_json::{Map, Value};

/// Calls visit for every object in the tree (parents before children).
pub fn walk<'a>(node: &'a Value, visit: &mut dyn FnMut(&'a Map<String, Value>)) {
    match node {
        Value::Object(o) => {
            visit(o);
            for v in o.values() {
                walk(v, visit);
            }
        }
        Value::Array(a) => {
            for v in a {
                walk(v, visit);
            }
        }
        _ => {}
    }
}

/// The first object anywhere in the tree stored under key.
pub fn find<'a>(node: &'a Value, key: &str) -> Option<&'a Value> {
    let mut hit = None;
    walk(node, &mut |o| {
        if hit.is_none() {
            if let Some(x @ Value::Object(_)) = o.get(key) {
                hit = Some(x);
            }
        }
    });
    hit
}

/// The first array anywhere in the tree stored under key.
pub fn find_array<'a>(node: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    let mut hit = None;
    walk(node, &mut |o| {
        if hit.is_none() {
            if let Some(Value::Array(x)) = o.get(key) {
                hit = Some(x);
            }
        }
    });
    hit
}

/// Joins a `{runs:[{text}]}` or `{simpleText}` text object.
pub fn runs(o: Option<&Value>) -> String {
    let Some(o) = o else { return String::new() };
    let simple = s(o, "simpleText");
    if !simple.trim().is_empty() {
        return simple;
    }
    match o.get("runs") {
        Some(Value::Array(r)) => r.iter().map(|x| s(x, "text")).collect(),
        _ => String::new(),
    }
}

/// A text value (numbers and bools as text too), or "".
pub fn s(o: &Value, key: &str) -> String {
    match o.get(key) {
        Some(Value::String(v)) => v.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub fn l(o: &Value, key: &str, fallback: i64) -> i64 {
    match o.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(fallback),
        Some(Value::String(v)) => v.parse().unwrap_or(fallback),
        _ => fallback,
    }
}

pub fn f(o: &Value, key: &str) -> Option<f64> {
    match o.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(v)) => v.parse().ok(),
        _ => None,
    }
}

pub fn b(o: &Value, key: &str, fallback: bool) -> bool {
    o.get(key).and_then(Value::as_bool).unwrap_or(fallback)
}

/// Follows a path of keys and array indexes, e.g. path(v, &["a", "0", "b"]).
pub fn path<'a>(mut v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    for k in keys {
        v = match v {
            Value::Array(a) => a.get(k.parse::<usize>().ok()?)?,
            Value::Object(o) => o.get(*k)?,
            _ => return None,
        };
    }
    Some(v)
}
