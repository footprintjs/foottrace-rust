//! Candidates and explicit read evidence are separate questions.
use crate::{Error, Trace, paths, replay::Effect};

/// Whether the queried path occurs in the supplied initial state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InitialPresence {
    /// Includes explicit JSON null.
    Present,
    Absent,
    /// No initial state was supplied.
    Unknown,
}

/// A limit on the evidence available for a read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ReadGap {
    CommitGap,
    Continuation,
    InvalidWindow,
    Redacted,
    UnconfirmedRead,
}

/// Candidate sources in the supplied log, without any payload values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadSources {
    /// Last relevant writer strictly before the window, if visible.
    pub before: Option<usize>,
    /// Candidate writers in chronological order, excluding the end boundary.
    pub during: Vec<usize>,
    pub initial: InitialPresence,
    /// The first bundle named this exact path in its recorded reads.
    pub recorded: bool,
    pub gaps: Vec<ReadGap>,
}

impl Trace {
    /// Describe sources at a zero-based commit position. With no timing
    /// stamps the window falls back to commit order, which cannot establish
    /// what a concurrent stage actually saw. Check both recorded and gaps.
    pub fn read_sources(&self, path: &[&str], at: usize) -> Result<ReadSources, Error> {
        let window = self.windows.get(at).ok_or(Error::OutOfBounds {
            after: at,
            available: self.commit_count(),
        })?;
        let query = paths::encode(path)?;
        let initial = match &self.initial {
            None => InitialPresence::Unknown,
            Some(state) if paths::get(state, &query).is_some() => InitialPresence::Present,
            Some(_) => InitialPresence::Absent,
        };
        let mut before = None;
        let mut during = Vec::new();
        let mut redacted = false;
        let snapshot = self.replay_with(window.range.end, Some(&query), |event| match event {
            Effect::Writer(write) if write.index < window.range.start => before = Some(write.index),
            Effect::Writer(write) => during.push(write.index),
            Effect::Redacted => redacted = true,
            Effect::Gap => {
                before = None;
                during.clear();
            }
        })?;
        let reader = &self.commits[at];
        let recorded = !window.continuation
            && reader
                .as_ref()
                .is_ok_and(|commit| commit.reads.contains(&query));
        let mut gaps = Vec::new();
        if !snapshot.skipped.is_empty() || reader.is_err() {
            gaps.push(ReadGap::CommitGap);
        }
        if window.continuation {
            gaps.push(ReadGap::Continuation);
        }
        if window.invalid {
            gaps.push(ReadGap::InvalidWindow);
        }
        if redacted {
            gaps.push(ReadGap::Redacted);
        }
        if !recorded {
            gaps.push(ReadGap::UnconfirmedRead);
        }
        Ok(ReadSources {
            before,
            during,
            initial,
            recorded,
            gaps,
        })
    }
}
