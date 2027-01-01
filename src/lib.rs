//! Read one scope of a saved Foottrace JSON record without running its stages.
//!
//! Positions count visible commits. Zero is the initial state. Always inspect
//! skipped bundles and the replay basis before drawing conclusions.
//!
//! ## Example
//!
//! ~~~rust
//! use foottrace::Trace;
//!
//! let data = br#"{
//!   "initialState": {},
//!   "commitLog": [{
//!     "runtimeStageId": "load#0",
//!     "trace": [{"path": "units", "verb": "set"}],
//!     "overwrite": {"units": 2}
//!   }]
//! }"#;
//! let trace = Trace::from_slice(data)?;
//! let saved = trace.state_after(1)?;
//! assert!(saved.skipped.is_empty());
//! assert_eq!(saved.state["units"], 2);
//! let result = trace.last_writer(&["units"], 1)?;
//! assert_eq!(result.writer.unwrap().runtime_stage_id, "load#0");
//! # Ok::<(), foottrace::Error>(())
//! ~~~
#![forbid(unsafe_code)]

mod clears;
mod commit;
mod paths;
mod replay;
mod sources;
mod stages;
mod strict;
mod types;
mod unchanged;
mod windows;

pub use sources::{InitialPresence, ReadGap, ReadSources};
pub use types::{Attribution, Basis, Error, Gap, GapReason, Snapshot, Verb, Write};
pub use unchanged::{RetainedWrite, UnchangedWrites, WriteGap, WriteGapReason};

use commit::Commit;
use serde_json::Value;
use std::fmt;

/// A parsed record. The byte buffer can be dropped once decoding succeeds.
pub struct Trace {
    initial: Option<Value>,
    commits: Vec<Result<Commit, GapReason>>,
    windows: Vec<windows::Window>,
    stages: stages::Stages,
}

impl Trace {
    /// Parse one UTF-8 record. Duplicate keys and invalid top-level envelopes
    /// are errors. An unreadable commit is retained as a gap in its position.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, Error> {
        let Value::Object(mut root) = strict::decode(bytes)? else {
            return Err(Error::InvalidRecord);
        };
        let Some(Value::Array(mut log)) = root.remove("commitLog") else {
            return Err(Error::InvalidRecord);
        };
        let initial = root.remove("initialState");
        if initial.as_ref().is_some_and(|value| !value.is_object()) {
            return Err(Error::InvalidRecord);
        }
        let windows = windows::place(&log);
        let commits: Vec<_> = log.iter_mut().map(Commit::parse).collect();
        let stages = stages::join(&root, &log, &commits);
        Ok(Self {
            initial,
            commits,
            windows,
            stages,
        })
    }

    /// Number of visible commits, including empty and skipped positions.
    pub fn commit_count(&self) -> usize {
        self.commits.len()
    }

    /// Replay the first N commits. An out-of-bounds count is an error.
    pub fn state_after(&self, after: usize) -> Result<Snapshot, Error> {
        self.replay(after, None).map(|(snapshot, _)| snapshot)
    }

    /// Find the most recent recorded write affecting the path in the first
    /// requested commits. A dot in a segment is literal. A segment must
    /// not contain U+001F. A gap obscures writers before it.
    ///
    /// A write affecting a value does not necessarily supply all of it or
    /// establish what a concurrent stage read.
    pub fn last_writer(&self, path: &[&str], after: usize) -> Result<Attribution<'_>, Error> {
        let query = paths::encode(path)?;
        let (snapshot, writer) = self.replay(after, Some(&query))?;
        Ok(Attribution {
            writer,
            basis: snapshot.basis,
            skipped: snapshot.skipped,
            redacted_paths: snapshot.redacted_paths,
        })
    }
}

// Generic debug formatting must not reveal raw input values, even from bad rows.
impl fmt::Debug for Trace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Trace")
            .field("commit_count", &self.commit_count())
            .finish_non_exhaustive()
    }
}
