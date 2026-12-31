//! Resolve and validate every operation before a commit can enter replay.
use crate::{GapReason, Verb, paths};
use serde_json::{Map, Value};
use std::collections::HashMap;

pub struct Commit {
    pub stage: String,
    pub rows: Vec<Row>,
    pub masks: Vec<String>,
    pub reads: Vec<String>,
    overwrite: Value,
    updates: Value,
}

pub struct Row {
    pub path: String,
    pub verb: Verb,
    pub superseded: bool,
    pub cleared: bool,
}

// A commit stores a single overwrite tree and a single merge tree.
// Borrow paths for this parse only. Index each tree only when needed.
fn last_positions<'a>(entries: &'a [Value], verbs: &[&str]) -> HashMap<&'a str, usize> {
    let mut latest = HashMap::new();
    for (i, row) in entries.iter().enumerate() {
        if let Some(verb) = row.get("verb").and_then(Value::as_str)
            && verbs.contains(&verb)
            && let Some(path) = row.get("path").and_then(Value::as_str)
        {
            latest.insert(path, i);
        }
    }
    latest
}

fn merge_covered(path: &str, row: usize, updates: &Value, merges: &HashMap<&str, usize>) -> bool {
    path.match_indices(paths::SEP).any(|(end, _)| {
        let parent = &path[..end];
        let relative = &path[end + paths::SEP.len_utf8()..];
        merges.get(parent).is_some_and(|&position| position > row)
            && paths::get(updates, parent)
                .is_some_and(|delta| paths::merge_replaces(delta, relative))
    })
}

fn object(
    fields: &mut Map<String, Value>,
    key: &str,
    error: GapReason,
) -> Result<Value, GapReason> {
    match fields.remove(key) {
        Some(v @ Value::Object(_)) => Ok(v),
        Some(_) => Err(error),
        None => Ok(Value::Null),
    }
}

fn masks(field: Option<Value>) -> Result<Vec<String>, GapReason> {
    let Some(value) = field else {
        return Ok(Vec::new());
    };
    let Value::Array(values) = value else {
        return Err(GapReason::InvalidRedactedPaths);
    };
    values
        .into_iter()
        .map(|v| match v {
            Value::String(path) if paths::supported(&path) => Ok(path),
            _ => Err(GapReason::InvalidRedactedPaths),
        })
        .collect()
}

impl Commit {
    // Move out the replay data. Leave stageId, idx and phase in the
    // original envelope for the subsequent same-scope evidence join.
    pub fn parse(value: &mut Value) -> Result<Self, GapReason> {
        let Value::Object(fields) = value else {
            return Err(GapReason::InvalidBundle);
        };
        let Some(Value::String(stage)) = fields.remove("runtimeStageId") else {
            return Err(GapReason::InvalidStage);
        };
        let Some(Value::Array(entries)) = fields.remove("trace") else {
            return Err(GapReason::InvalidTrace);
        };
        let mut commit = Self {
            stage,
            overwrite: object(fields, "overwrite", GapReason::InvalidOverwrite)?,
            updates: object(fields, "updates", GapReason::InvalidUpdates)?,
            masks: masks(fields.remove("redactedPaths"))?,
            reads: Vec::new(),
            rows: Vec::with_capacity(entries.len()),
        };
        let mut parents = None;
        let mut merges = None;
        for (row, entry) in entries.iter().enumerate() {
            if let Some(keys) = entry.get("readKeys").and_then(Value::as_array) {
                commit
                    .reads
                    .extend(keys.iter().filter_map(Value::as_str).map(str::to_owned));
            }
            let verb = match entry.get("verb").and_then(Value::as_str) {
                Some("set") => Verb::Set,
                Some("merge") => Verb::Merge,
                Some("append") => Verb::Append,
                Some("delete") => Verb::Delete,
                _ => return Err(GapReason::InvalidVerb { row }),
            };
            let path = entry
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| paths::supported(path))
                .ok_or(GapReason::InvalidPath { row })?;
            // Build the index only for a nested overwrite with later rows.
            // The replacing parent must still pass its own validation.
            let superseded = row + 1 < entries.len()
                && matches!(verb, Verb::Set | Verb::Append)
                && path.match_indices(paths::SEP).any(|(end, _)| {
                    parents
                        .get_or_insert_with(|| last_positions(&entries, &["set", "delete"]))
                        .get(&path[..end])
                        .is_some_and(|&position| position > row)
                });
            let cleared = match entry.get("cleared") {
                None => false,
                Some(Value::Bool(true))
                    if verb == Verb::Set && paths::clear_operand(&commit.overwrite, path) =>
                {
                    true
                }
                _ => return Err(GapReason::InvalidOverwrite),
            };
            let mut operation = Row {
                path: path.into(),
                verb,
                superseded,
                cleared,
            };
            // A present merge delta must still be applied. Only a missing
            // one can have been erased by a later replacing ancestor.
            if verb == Verb::Merge {
                if commit.payload(&operation).is_none() {
                    if row + 1 == entries.len()
                        || !path.contains(paths::SEP)
                        || !merge_covered(
                            path,
                            row,
                            &commit.updates,
                            merges.get_or_insert_with(|| last_positions(&entries, &["merge"])),
                        )
                    {
                        return Err(GapReason::MissingPayload { row });
                    }
                    operation.superseded = true;
                }
            } else if verb != Verb::Delete && !superseded && !cleared {
                let data = commit
                    .payload(&operation)
                    .ok_or(GapReason::MissingPayload { row })?;
                if verb == Verb::Append
                    && !data.is_array()
                    && !commit
                        .masks
                        .iter()
                        .any(|mask| mask == path || paths::inside(path, mask).is_some())
                {
                    return Err(GapReason::InvalidAppend { row });
                }
            }
            commit.rows.push(operation);
        }
        Ok(commit)
    }

    // Keep each payload object once, including when several rows share it.
    pub fn payload(&self, row: &Row) -> Option<&Value> {
        let fields = match row.verb {
            Verb::Set | Verb::Append => &self.overwrite,
            Verb::Merge => &self.updates,
            Verb::Delete => return None,
        };
        paths::get(fields, &row.path)
    }
}
