//! A shared, ordered fold for snapshots, last writers and read sources.
use crate::commit::{Commit, Row};
use crate::{Basis, Error, Gap, GapReason, Snapshot, Trace, Verb, Write, paths};
use serde_json::{Map, Value};
use std::collections::HashSet;

pub(crate) enum Effect<'a> {
    Writer(Write<'a>),
    Redacted,
    Gap,
}

fn apply(state: &mut Value, row: &Row, commit: &Commit) -> Option<()> {
    let data = commit.payload(row);
    let Some(data) = data else {
        // Of the rows applied to state, only deletes lack a payload.
        return paths::delete(state, &row.path);
    };
    let dest = paths::target(state, &row.path)?;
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
    Some(())
}

impl Commit {
    // Apply every relevant mask to the same projection, then read the
    // child. A broader mask always wins, regardless of the producer's order.
    fn visible(&self, state: &Value, q: &str) -> Option<Value> {
        let key = paths::top(q);
        let mut masks = self
            .masks
            .iter()
            .filter(|m| paths::top(m) == key)
            .peekable();
        if masks.peek().is_none() {
            return paths::get(state, q).cloned();
        }
        let mut projected = Value::Object(Map::new());
        projected[key] = state.get(key)?.clone();
        for path in masks {
            paths::mask(&mut projected, path);
        }
        paths::get(&projected, q).cloned()
    }

    fn replay<'a>(
        &'a self,
        state: &mut Value,
        query: Option<&str>,
        index: usize,
        observe: &mut impl FnMut(Effect<'a>),
    ) -> Result<(), GapReason> {
        // Nested paths can enter an array. Save only affected top-level
        // values so that an unsupported index cannot leave a partial commit.
        let mut undo = std::collections::HashMap::new();
        if self.rows.iter().any(|row| row.path.contains(paths::SEP)) {
            for row in &self.rows {
                let key = paths::top(&row.path);
                undo.entry(key).or_insert_with(|| state.get(key).cloned());
            }
        }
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
        for (position, row) in self.rows.iter().enumerate() {
            // A superseded row still gives direct evidence at this position.
            // Only its state change belongs to the later parent.
            if !row.superseded && apply(state, row, self).is_none() {
                for (key, old) in undo {
                    if let Some(value) = old {
                        state[key] = value;
                    } else if let Some(fields) = state.as_object_mut() {
                        fields.remove(key);
                    }
                }
                return Err(GapReason::InvalidPath { row: position });
            }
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
                if !crate::clears::same(visible.as_ref(), previous.as_ref()) {
                    changed = Some(row);
                }
                previous = visible;
            }
        }
        // Do this last so overlapping rows in one commit cannot undo a mask.
        for path in &self.masks {
            let hidden = paths::mask(state, path);
            if let Some(q) = query
                && (q == hidden
                    || paths::inside(hidden, q).is_some()
                    || paths::inside(q, hidden).is_some())
            {
                observe(Effect::Redacted);
            }
        }
        if let Some(q) = family
            && crate::clears::same(paths::get(state, q), first.as_ref())
        {
            changed = None;
        }
        if let Some(row) = changed.or(direct) {
            observe(Effect::Writer(Write {
                index,
                verb: row.verb,
                runtime_stage_id: &self.stage,
                path: &row.path,
            }));
        }
        Ok(())
    }
}

impl Trace {
    pub(crate) fn replay(
        &self,
        after: usize,
        query: Option<&str>,
    ) -> Result<(Snapshot, Option<Write<'_>>), Error> {
        let mut writer = None;
        let snapshot = self.replay_with(after, query, |event| match event {
            Effect::Writer(write) => writer = Some(write),
            Effect::Gap => writer = None,
            Effect::Redacted => {}
        })?;
        Ok((snapshot, writer))
    }

    // Report effects only after every row in a commit has succeeded.
    pub(crate) fn replay_with<'a>(
        &'a self,
        after: usize,
        query: Option<&str>,
        mut observe: impl FnMut(Effect<'a>),
    ) -> Result<Snapshot, Error> {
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
        let mut has_clears = false;
        for (index, entry) in prefix.iter().enumerate() {
            let result = entry.as_ref().map_err(|e| *e).and_then(|commit| {
                commit.replay(&mut snapshot.state, query, index, &mut observe)?;
                Ok(commit)
            });
            match result {
                Ok(commit) => {
                    has_clears |= commit.has_clears;
                    for path in &commit.masks {
                        if seen.insert(path.as_str()) {
                            snapshot.redacted_paths.push(path.clone());
                        }
                    }
                }
                Err(reason) => {
                    // The missing operation may have written this path.
                    snapshot.skipped.push(Gap { index, reason });
                    observe(Effect::Gap);
                }
            }
        }
        if has_clears {
            crate::clears::project(&mut snapshot.state);
        }
        Ok(snapshot)
    }
}
