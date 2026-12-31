//! Resolve and validate every operation before a commit can enter replay.
use crate::{GapReason, Verb, paths};
use serde_json::{Map, Value};

pub struct Commit {
    pub stage: String,
    pub rows: Vec<Row>,
    pub masks: Vec<String>,
    overwrite: Value,
    updates: Value,
}

pub struct Row {
    pub path: String,
    pub verb: Verb,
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
    pub fn parse(value: Value) -> Result<Self, GapReason> {
        let Value::Object(mut fields) = value else {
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
            overwrite: object(&mut fields, "overwrite", GapReason::InvalidOverwrite)?,
            updates: object(&mut fields, "updates", GapReason::InvalidUpdates)?,
            masks: masks(fields.remove("redactedPaths"))?,
            rows: Vec::with_capacity(entries.len()),
        };
        for (row, entry) in entries.into_iter().enumerate() {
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
            let operation = Row {
                path: path.into(),
                verb,
            };
            if verb != Verb::Delete {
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
