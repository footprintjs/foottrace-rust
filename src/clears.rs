//! Keep a deliberate clear distinct from null until the snapshot boundary.
//! The strict decoder rejects all integers outside the safe JSON range, so
//! this private scalar cannot be supplied by a record. It participates in
//! primitive array unions like any other value and is never exported.
use crate::{GapReason, paths};
use serde_json::Value;

const CLEARED: i64 = i64::MIN;

fn is_clear(value: &Value) -> bool {
    value.as_i64() == Some(CLEARED)
}

// Resolve the shared operand tree first. A later parent set and a duplicate
// set of the same field must both receive the restored slot. Check all
// evidence against the untouched input before filling any of its slots.
pub fn restore(overwrite: &mut Value, entries: &[Value]) -> Result<bool, GapReason> {
    let mut slots = Vec::new();
    for row in entries {
        let Some(mark) = row.get("cleared") else {
            continue;
        };
        let Some(path) = row.get("path").and_then(Value::as_str) else {
            return Err(GapReason::InvalidOverwrite);
        };
        if mark.as_bool() != Some(true)
            || row.get("verb").and_then(Value::as_str) != Some("set")
            || !paths::supported(path)
            || !paths::clear_operand(overwrite, path)
        {
            return Err(GapReason::InvalidOverwrite);
        }
        slots.push(path);
    }
    for path in &slots {
        *paths::target(overwrite, path).ok_or(GapReason::InvalidOverwrite)? = Value::from(CLEARED);
    }
    Ok(!slots.is_empty())
}

// A missing child and a cleared field compare alike. Null is a value.
// Keep positions when comparing lists, even inside another object.
pub fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(Value::Object(left)), Some(Value::Object(right))) => {
            left.iter()
                .all(|(key, value)| same(Some(value), right.get(key)))
                && right
                    .iter()
                    .all(|(key, value)| left.contains_key(key) || is_clear(value))
        }
        (Some(Value::Array(left)), Some(Value::Array(right))) => {
            left.len() == right.len() && left.iter().zip(right).all(|(x, y)| same(Some(x), Some(y)))
        }
        (Some(x), None) | (None, Some(x)) => is_clear(x),
        _ => a == b,
    }
}

pub fn project(value: &mut Value) {
    match value {
        Value::Object(fields) => fields.retain(|_, child| {
            if is_clear(child) {
                return false;
            }
            project(child);
            true
        }),
        Value::Array(items) => items.iter_mut().for_each(project),
        _ if is_clear(value) => *value = Value::Null,
        _ => {}
    }
}
