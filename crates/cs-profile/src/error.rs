//! Load errors. Every problem names the file (asset ID) and, where there is one, the key (ARCH-040).

use std::fmt;

use crate::api::ApiVersionError;
use crate::source::SourceError;
use crate::tables::TableSchemaError;
use crate::value::ValueProblem;

/// What is wrong, without the file and key.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ProblemKind {
    /// The source could not list or read the file.
    #[error("{0}")]
    Source(SourceError),
    /// The file is not UTF-8 or not valid TOML.
    #[error("invalid TOML: {0}")]
    Syntax(String),
    /// A key the schema does not define.
    #[error("unknown key: {0}")]
    UnknownKey(String),
    /// A required key is missing.
    #[error("missing required key")]
    MissingKey,
    /// The value does not fit the entry: wrong type, out of range and so on.
    #[error("{0}")]
    Value(ValueProblem),
    /// A group of entries given as something other than a TOML table.
    #[error("wrong type: expected a table of profile entries, found {0}")]
    ExpectedTable(&'static str),
    /// A manifest value that is not valid.
    #[error("{0}")]
    Invalid(String),
    /// The profile targets a profile API version this engine does not load (ARCH-043).
    #[error("{0}")]
    ApiVersion(ApiVersionError),
    /// A file the manifest does not declare or the layout does not allow.
    #[error("unexpected file: {0}")]
    UnexpectedFile(String),
    /// A file the manifest declares is missing.
    #[error("missing file: {0}")]
    MissingFile(String),
    /// A profile table schema is invalid or breaks an engine table (TBL-011).
    #[error("{0}")]
    TableSchema(TableSchemaError),
}

/// One problem in one file.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    /// The file's asset ID, such as `profile/movement.toml`.
    pub file: String,
    /// The key as written in the file (`walk_speed`, `camera.distance`, `parts.values`), if the problem
    /// is about one key.
    pub key: Option<String>,
    /// What is wrong.
    pub kind: ProblemKind,
}

impl Problem {
    pub(crate) fn file(file: &str, kind: ProblemKind) -> Self {
        Problem {
            file: file.to_owned(),
            key: None,
            kind,
        }
    }

    pub(crate) fn key(file: &str, key: &str, kind: ProblemKind) -> Self {
        Problem {
            file: file.to_owned(),
            key: Some(key.to_owned()),
            kind,
        }
    }
}

impl std::error::Error for Problem {}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.key {
            Some(k) => write!(f, "{}: key `{k}`: {}", self.file, self.kind),
            None => write!(f, "{}: {}", self.file, self.kind),
        }
    }
}

/// A profile that failed to load: every problem found, in file order.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadError {
    /// The problems, at least one.
    pub problems: Vec<Problem>,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.problems.as_slice() {
            [one] => write!(f, "profile not loaded: {one}"),
            many => {
                write!(f, "profile not loaded: {} problems", many.len())?;
                for p in many {
                    write!(f, "\n  {p}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for LoadError {}
