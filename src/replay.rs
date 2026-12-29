//! A shared, ordered fold for snapshots and last-writer queries.
use crate::commit::{Commit, Row};
use crate::{Basis, Error, Gap, Snapshot, Trace, Verb, Write, paths};
use serde_json::{Map, Value};
use std::collections::HashSet;

fn apply(state: &mut Value, row: &Row, data: Option<&Value>) {
    let Some(data) = data else {
        // Commit::parse guarantees that only deletes lack a payload.
        return paths::delete(state, &row.path);
    };
    let dest = paths::target(state, &row.path);
    match row.verb {
        Verb::Set => *dest = data.clone(),
        Verb::Merge => paths::merge(dest, data),
        Verb::Append => match (dest.as_array_mut(), data.as_array()) {
            (Some(list), Some(tail)) => list.extend_from_slice(tail),
            // A marked whole-value append may carry a placeholder instead of an array.
            _ => *dest = data.clone(),
        },
        Verb::Delete => unreachable!("deletes never carry payloads"),
    }
}

impl Commit {
    // Project just the queried subtree. A masked parent hides it entirely.
    // Only compare public values when selecting a row inside a commit.
    fn visible(&self, state: &Value, q: &str) -> Option<Value> {
        let mut value = paths::get(state, q)?.clone();
        for mask in &self.masks {
            if paths::inside(q, mask).is_some() {
                return None;
            }
            if q == mask || (paths::inside(mask, q).is_some() && !value.is_object()) {
                return Some(Value::String("REDACTED".into()));
            }
            if let Some(suffix) = paths::inside(mask, q) {
                paths::mask(&mut value, suffix);
            }
        }
        Some(value)
    }

    fn replay<'a>(
        &'a self,
        state: &mut Value,
        query: Option<&str>,
        index: usize,
        writer: &mut Option<Write<'a>>,
    ) {
        // A row on the key or below it is direct evidence. A row above
        // the key counts only if its value changes across the entire commit.
        let family = query.filter(|q| {
            self.rows
                .iter()
                .any(|row| paths::inside(q, &row.path).is_some())
        });
        let first = family.and_then(|q| paths::get(state, q)).cloned();
        let mut previous = first.clone();
        let mut direct = None;
        let mut changed = None;
        for row in &self.rows {
            apply(state, row, self.payload(row));
            let Some(q) = query else {
                continue;
            };
            if q == row.path || paths::inside(&row.path, q).is_some() {
                direct = Some(row);
                changed = None;
                if family.is_some() {
                    previous = self.visible(state, q);
                }
            } else if paths::inside(q, &row.path).is_some() {
                let visible = self.visible(state, q);
                if visible != previous {
                    changed = Some(row);
                }
                previous = visible;
            }
        }
        // Do this last so overlapping rows in one commit cannot undo a mask.
        for path in &self.masks {
            paths::mask(state, path);
        }
        if let Some(q) = family
            && paths::get(state, q) == first.as_ref()
        {
            changed = None;
        }
        if let Some(row) = changed.or(direct) {
            *writer = Some(Write {
                index,
                verb: row.verb,
                runtime_stage_id: &self.stage,
                path: &row.path,
            });
        }
    }
}

impl Trace {
    pub(crate) fn replay(
        &self,
        after: usize,
        query: Option<&str>,
    ) -> Result<(Snapshot, Option<Write<'_>>), Error> {
        let prefix = self.commits.get(..after).ok_or(Error::OutOfBounds {
            after,
            available: self.commits.len(),
        })?;
        let (state, basis) = match &self.initial {
            Some(base) => (base.clone(), Basis::InitialAndLog),
            None => (Value::Object(Map::new()), Basis::LogOnly),
        };
        let mut snapshot = Snapshot {
            state,
            basis,
            skipped: Vec::new(),
            redacted_paths: Vec::new(),
        };
        let mut seen = HashSet::new();
        let mut writer = None;
        for (index, entry) in prefix.iter().enumerate() {
            match entry {
                Ok(commit) => {
                    commit.replay(&mut snapshot.state, query, index, &mut writer);
                    for path in &commit.masks {
                        if seen.insert(path.as_str()) {
                            snapshot.redacted_paths.push(path.clone());
                        }
                    }
                }
                Err(reason) => {
                    // The missing operation may have written this path.
                    snapshot.skipped.push(Gap {
                        index,
                        reason: *reason,
                    });
                    writer = None;
                }
            }
        }
        Ok((snapshot, writer))
    }
}
