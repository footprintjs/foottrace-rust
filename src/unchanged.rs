//! A retained stage key with no corresponding logged change is evidence of
//! an attempted write. The stage's value and arithmetic are never compared.
use crate::{Error, Trace, paths};
use WriteGapReason as Reason;

/// One stage that kept a write to the requested key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetainedWrite<'a> {
    pub index: usize,
    pub runtime_stage_id: &'a str,
    pub stage_id: &'a str,
    /// Names in UTF-8 order, including missing reads. No values are returned.
    pub read_keys: &'a [String],
}

/// Why the available log and stage tree cannot establish a retained write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum WriteGapReason {
    AmbiguousKey,
    ChildNamespace,
    CommitGap,
    Malformed,
    Redacted,
    RepeatedStage,
    ScopeMismatch,
    TrackingDisabled,
    TrackingUnverified,
    WriteBagMissing,
}

/// The first occurrence of a limitation. A scope-wide issue has no position.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteGap {
    pub reason: WriteGapReason,
    pub index: Option<usize>,
}

/// Retained stage keys and limitations in the requested interval.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UnchangedWrites<'a> {
    pub writes: Vec<RetainedWrite<'a>>,
    pub gaps: Vec<WriteGap>,
}

impl UnchangedWrites<'_> {
    fn unavailable(reason: Reason, index: Option<usize>) -> Self {
        Self {
            writes: Vec::new(),
            gaps: vec![WriteGap { reason, index }],
        }
    }

    fn note(&mut self, reason: Reason, position: usize) {
        if !self.gaps.iter().any(|gap| gap.reason == reason) {
            self.gaps.push(WriteGap {
                reason,
                index: Some(position),
            });
        }
    }
}

impl Trace {
    /// Find retained root writes after the last logged change to this key
    /// and strictly before the supplied count. A saved stage can provide
    /// positive evidence even when full tracking cannot be verified.
    pub fn unchanged_writes(&self, key: &str, before: usize) -> Result<UnchangedWrites<'_>, Error> {
        if before > self.commit_count() {
            return Err(Error::OutOfBounds {
                after: before,
                available: self.commit_count(),
            });
        }
        let stages = match &self.stages {
            Ok(stages) => stages,
            Err(reason) => return Ok(UnchangedWrites::unavailable(*reason, None)),
        };
        if key.contains(['.', paths::SEP]) {
            return Ok(UnchangedWrites::unavailable(Reason::AmbiguousKey, None));
        }
        let (snapshot, last) = self.replay(before, Some(key))?;
        if !snapshot.skipped.is_empty() {
            return Ok(UnchangedWrites::unavailable(Reason::CommitGap, None));
        }

        // Masks cover the last change itself as well as later observations.
        let start = last.map_or(0, |write| write.index);
        let mut result = UnchangedWrites::default();
        for (index, stage) in stages.iter().enumerate().take(before).skip(start) {
            let Ok(commit) = &self.commits[index] else {
                return Ok(UnchangedWrites::unavailable(Reason::CommitGap, None));
            };
            if commit.masks.iter().any(|path| paths::top(path) == key) {
                return Ok(UnchangedWrites::unavailable(Reason::Redacted, Some(index)));
            }
            if last.is_some_and(|write| write.index == index) {
                continue;
            }
            match stage {
                Ok(stage) if stage.keys.contains(key) => result.writes.push(RetainedWrite {
                    index,
                    runtime_stage_id: &commit.stage,
                    stage_id: &stage.id,
                    read_keys: &stage.reads,
                }),
                Ok(_) => result.note(Reason::TrackingUnverified, index),
                Err(Reason::Malformed) => {
                    // The present bag cannot be validated or prove key coverage.
                    result.note(Reason::TrackingUnverified, index);
                    result.note(Reason::Malformed, index);
                }
                Err(reason) => result.note(*reason, index),
            }
        }
        if result.gaps.iter().any(|gap| gap.reason == Reason::Redacted) {
            result.writes.clear();
        }
        Ok(result)
    }
}
