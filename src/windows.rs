//! Place producer counts in the supplied array. A restart begins a new increasing
//! stretch. Missing indices can have a range of possible positions within it.
use serde_json::Value;
use std::collections::HashSet;
use std::ops::Range;

pub struct Window {
    pub range: Range<usize>,
    pub invalid: bool,
    pub continuation: bool,
}

struct Position {
    stretch: usize,
    earliest: u64,
    // No upper bound when a silent run might belong to either side of a restart.
    latest: Option<u64>,
}

fn index(entry: &Value) -> Option<u64> {
    entry.get("idx")?.as_u64().filter(|&i| i <= 1 << 52)
}

fn layout(log: &[Value]) -> Vec<Position> {
    let mut positions = Vec::with_capacity(log.len());
    let mut stretch = 0;
    let mut next = 0;
    for (at, entry) in log.iter().enumerate() {
        let earliest = index(entry).unwrap_or(next);
        if earliest < next {
            stretch = at;
        }
        positions.push(Position {
            stretch,
            earliest,
            latest: Some(earliest),
        });
        next = earliest + 1;
    }
    // A silent suffix is consecutive. A silent interior must fit before
    // the next known position, unless that position restarts the count.
    for at in (1..positions.len()).rev() {
        if index(&log[at - 1]).is_none() {
            positions[at - 1].latest = if positions[at].stretch == at {
                None
            } else {
                positions[at].latest.and_then(|i| i.checked_sub(1))
            };
        }
    }
    positions
}

fn bounds(positions: &[Position], at: usize, entry: &Value) -> (Range<usize>, bool) {
    let own = &positions[at];
    let low = own.stretch;
    let prior = &positions[low..at];
    let holds = |count| low == 0 || positions[low].earliest <= count;
    let fallback = if holds(0) { low } else { 0 };
    let start = entry.get("beganAt").and_then(Value::as_u64);
    let (Some(start), Some(limit)) = (start, own.latest) else {
        return (fallback..at, true);
    };
    if start >= limit {
        return (fallback..at, true);
    }
    if !holds(start) {
        // A cut-short log and a damaged neighbour can look identical.
        return (0..at, true);
    }

    // Include a write if any plausible position overlaps the read.
    let first = low + prior.partition_point(|p| p.latest.is_some_and(|i| i < start));
    let until = match entry.get("sawUntil") {
        None => start,
        Some(value) => match value.as_u64() {
            Some(end) if start < end && end <= limit => end,
            _ => return (first..at, true),
        },
    };
    let end = low + prior.partition_point(|p| p.earliest < until);
    (first..end, false)
}

pub fn place(log: &[Value]) -> Vec<Window> {
    let mut seen = HashSet::new();
    let mut positions = None;
    log.iter()
        .enumerate()
        .map(|(at, entry)| {
            let continuation = entry
                .get("runtimeStageId")
                .and_then(Value::as_str)
                .is_some_and(|stage| !seen.insert(stage));
            let unstamped = entry.get("beganAt").is_none() && entry.get("sawUntil").is_none();
            let (range, invalid) = if unstamped {
                (at..at, false)
            } else {
                bounds(positions.get_or_insert_with(|| layout(log)), at, entry)
            };
            Window {
                range,
                invalid,
                continuation,
            }
        })
        .collect()
}
