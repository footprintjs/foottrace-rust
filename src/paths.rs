//! Foottrace paths address object keys and dense array indices. Dots and empty keys are ordinary data.
use crate::strict::MAX_DEPTH;
use serde_json::{Map, Value};
use std::collections::HashSet;

pub const SEP: char = '\u{1f}';

pub fn encode(path: &[&str]) -> Result<String, crate::Error> {
    if path.is_empty() || path.len() > MAX_DEPTH || path.iter().any(|key| key.contains(SEP)) {
        return Err(crate::Error::InvalidPath);
    }
    Ok(path.join("\u{1f}"))
}

pub fn supported(path: &str) -> bool {
    path.split(SEP).take(MAX_DEPTH + 1).count() <= MAX_DEPTH
}

fn index(key: &str) -> Option<usize> {
    if key.is_empty() || key.starts_with('+') || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    // A Rust collection and a Swift Int index both need a signed offset.
    key.parse::<usize>()
        .ok()
        .filter(|&i| i <= isize::MAX as usize)
}

pub fn top(path: &str) -> &str {
    path.split_once(SEP).map_or(path, |(first, _)| first)
}

pub fn get<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    path.split(SEP).try_fold(root, |node, key| match node {
        Value::Array(items) => items.get(index(key)?),
        _ => node.get(key),
    })
}

// A JS clear drops only the last object field. An array must still
// contain its slot, serialized as null. Missing parents prove nothing.
pub fn clear_operand(patch: &Value, path: &str) -> bool {
    if path
        .split(SEP)
        .any(|k| matches!(k, "__proto__" | "prototype" | "constructor"))
    {
        return false;
    }
    let (parent, name) = match path.rsplit_once(SEP) {
        Some((prefix, name)) => (get(patch, prefix), name),
        None => (Some(patch), path),
    };
    match parent {
        Some(Value::Object(fields)) => !fields.contains_key(name),
        Some(Value::Array(items)) => index(name)
            .and_then(|i| items.get(i))
            .is_some_and(Value::is_null),
        _ => false,
    }
}

// A set creates the enclosing containers, even when its JSON field is
// omitted. Clearing a list item retains its position and never makes holes.
pub fn clear(state: &mut Value, path: &str) -> Option<()> {
    let (parent, name) = match path.rsplit_once(SEP) {
        Some((prefix, name)) => (target(state, prefix)?, name),
        None => (state, path),
    };
    if parent.is_array() {
        *target(parent, name)? = Value::Null;
    } else if let Some(fields) = parent.as_object_mut() {
        fields.remove(name);
    } else {
        *parent = Value::Object(Map::new());
    }
    Some(())
}

/// The relative path if the descendant is strictly inside the parent.
pub fn inside<'a>(descendant: &'a str, parent: &str) -> Option<&'a str> {
    descendant.strip_prefix(parent)?.strip_prefix(SEP)
}

/// Does this merge necessarily erase a missing descendant's contribution?
/// An omitted object field survives. A nonempty list can keep prior items
/// through a union, so its recorded positions cannot prove a replacement.
pub fn merge_replaces(mut delta: &Value, relative: &str) -> bool {
    for key in relative.split(SEP) {
        match delta {
            Value::Object(fields) => match fields.get(key) {
                Some(child) => delta = child,
                None => return false,
            },
            Value::Array(items) => return items.is_empty() || index(key).is_none(),
            _ => return true,
        }
    }
    false
}

// Only dense arrays have a JSON representation. Never turn a hole into null.
pub fn target<'a>(mut root: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    for key in path.split(SEP) {
        root = match root {
            Value::Array(items) => {
                let i = index(key)?;
                if i == items.len() {
                    items.push(Value::Null);
                }
                items.get_mut(i)?
            }
            other => {
                if !other.is_object() {
                    *other = Value::Object(Map::new());
                }
                &mut other[key]
            }
        };
    }
    Some(root)
}

pub fn delete(mut root: &mut Value, path: &str) -> Option<()> {
    let mut keys = path.split(SEP).peekable();
    while let Some(key) = keys.next() {
        let child = match root {
            Value::Array(items) => {
                let i = index(key)?;
                if keys.peek().is_none() {
                    return (i >= items.len()).then_some(());
                }
                items.get_mut(i)
            }
            Value::Object(fields) => {
                if keys.peek().is_none() {
                    fields.remove(key);
                    return Some(());
                }
                fields.get_mut(key)
            }
            _ => None,
        };
        let Some(next) = child else {
            return Some(());
        };
        root = next;
    }
    Some(())
}

/// A mask must never expose the original value. If a malformed path crosses
/// a scalar or array, hide the whole obstructing value and report that broader
/// path to read queries. Keep the producer's declared path on snapshots.
pub fn mask<'a>(mut root: &mut Value, path: &'a str) -> &'a str {
    let mut offset = 0usize;
    for key in path.split(SEP) {
        if !root.is_object() {
            *root = Value::String("REDACTED".into());
            return &path[..offset.saturating_sub(SEP.len_utf8())];
        }
        let Some(child) = root.get_mut(key) else {
            return path;
        };
        root = child;
        offset += key.len() + SEP.len_utf8();
    }
    *root = Value::String("REDACTED".into());
    path
}

pub fn merge(dest: &mut Value, patch: &Value) {
    match patch {
        Value::Object(fields) => {
            if !dest.is_object() {
                let mut object = Map::new();
                if let Value::Array(items) = dest {
                    for (index, value) in items.drain(..).enumerate() {
                        object.insert(index.to_string(), value);
                    }
                }
                *dest = Value::Object(object);
            }
            for (key, child) in fields {
                merge(&mut dest[key], child);
            }
        }
        Value::Array(added) if dest.is_array() && !added.is_empty() => {
            // Objects and arrays are distinct occurrences, even if structurally equal.
            let mut seen = HashSet::new();
            let prior = dest.as_array().into_iter().flatten();
            let mut result = Vec::new();
            for value in prior.chain(added) {
                if value.is_array() || value.is_object() || seen.insert(value) {
                    result.push(value.clone());
                }
            }
            *dest = Value::Array(result);
        }
        _ => *dest = patch.clone(),
    }
}
