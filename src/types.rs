use serde_json::Value;
use std::fmt;

/// Which starting point was available in the supplied record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Basis {
    InitialAndLog,
    LogOnly,
}

/// An input or query failure. Errors never echo the supplied JSON.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    InvalidJson,
    DuplicateKey,
    NumberOutOfRange,
    TooDeep,
    InvalidRecord,
    InvalidPath,
    OutOfBounds { after: usize, available: usize },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson => f.write_str("expected UTF-8 JSON"),
            Self::DuplicateKey => f.write_str("duplicate JSON key"),
            Self::NumberOutOfRange => f.write_str("number outside the supported range"),
            Self::TooDeep => f.write_str("JSON nesting exceeds the reader limit"),
            Self::InvalidRecord => {
                f.write_str("expected a commitLog array and optional initialState object")
            }
            Self::InvalidPath => f.write_str("expected separate key segments without U+001F"),
            Self::OutOfBounds { after, available } => {
                write!(f, "requested {after} commits, record contains {available}")
            }
        }
    }
}

impl std::error::Error for Error {}

/// The first issue preventing a whole commit from being replayed.
/// Row numbers within a commit start at zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum GapReason {
    InvalidBundle,
    InvalidStage,
    InvalidTrace,
    InvalidUpdates,
    InvalidOverwrite,
    InvalidRedactedPaths,
    InvalidVerb { row: usize },
    InvalidPath { row: usize },
    MissingPayload { row: usize },
    InvalidAppend { row: usize },
}

/// One skipped commit. Index zero is the first entry in the supplied log.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Gap {
    pub index: usize,
    pub reason: GapReason,
}

/// State after a requested number of commits. Check skipped entries before using it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    /// A detached JSON object. Missing fields and fields set to null are distinct.
    pub state: Value,
    pub basis: Basis,
    pub skipped: Vec<Gap>,
    /// Paths marked through this point, in first-seen order, using U+001F.
    pub redacted_paths: Vec<String>,
}

/// The operation recorded on a trace row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verb {
    Set,
    Merge,
    Append,
    Delete,
}

/// Metadata borrowed from a recorded operation. Contains no payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Write<'a> {
    pub runtime_stage_id: &'a str,
    /// Zero-based position in the supplied array, independent of the stage ID.
    pub index: usize,
    pub verb: Verb,
    /// The actual row path. A child write can affect its parent and vice versa.
    pub path: &'a str,
}

/// The latest recorded operation supported by the visible prefix.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Attribution<'a> {
    /// Absent if no writer is visible or a later gap obscures it.
    pub writer: Option<Write<'a>>,
    pub basis: Basis,
    pub skipped: Vec<Gap>,
    pub redacted_paths: Vec<String>,
}
