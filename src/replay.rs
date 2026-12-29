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
    fn replay<'a>(
        &'a self,
        state: &mut Value,
        query: Option<&str>,
        index: usize,
        writer: &mut Option<Write<'a>>,
    ) {
        // A row on the key or below it is direct evidence. A row above
        // the key counts only if its value changes across the entire commit.
        let mut direct = None;
        let mut changed = None;
        let mut first = None;
        for row in &self.rows {
            let ancestor = query.filter(|q| paths::inside(q, &row.path).is_some());
            let before = ancestor.and_then(|q| paths::get(state, q)).cloned();
            apply(state, row, self.payload(row));
            if let Some(q) = ancestor {
                if paths::get(state, q) != before.as_ref() {
                    changed = Some(row);
                }
                first.get_or_insert((q, before));
            } else if query.is_some_and(|q| q == row.path || paths::inside(&row.path, q).is_some())
            {
                direct = Some(row);
                changed = None;
            }
        }
        // Do this last so overlapping rows in one commit cannot undo a mask.
        for path in &self.masks {
            paths::mask(state, path);
        }
        if let Some((q, before)) = first
            && paths::get(state, q) == before.as_ref()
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
