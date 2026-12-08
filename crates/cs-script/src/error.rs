//! Load and call errors.

use std::fmt;

/// One reason a rule set failed to load (ARCH-055).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LoadProblem {
    /// A signature the registry supplied is malformed.
    #[error("rule `{rule}`: invalid signature: {message}")]
    Signature {
        /// The rule.
        rule: String,
        /// What is wrong.
        message: String,
    },
    /// A chunk failed to compile or to run, or ran over its budget or memory limit.
    #[error("{file}: {message}")]
    Chunk {
        /// The chunk's path.
        file: String,
        /// What went wrong.
        message: String,
    },
    /// A chunk returned something other than a table of rules.
    #[error("{file}: the chunk returned {found}; expected a table of rule functions")]
    NotATable {
        /// The chunk's path.
        file: String,
        /// What it returned.
        found: String,
    },
    /// A chunk returned a rule name the schema does not define.
    #[error("{file}: rule `{rule}` is not defined by the schema")]
    UnknownRule {
        /// The chunk's path.
        file: String,
        /// The name.
        rule: String,
    },
    /// Two chunks returned the same rule.
    #[error("{file}: rule `{rule}` is also defined by {first}")]
    DuplicateRule {
        /// The later chunk's path.
        file: String,
        /// The rule.
        rule: String,
        /// The earlier chunk's path.
        first: String,
    },
    /// A rule's value is not a function.
    #[error("{file}: rule `{rule}` is {found}, not a function")]
    NotAFunction {
        /// The chunk's path.
        file: String,
        /// The rule.
        rule: String,
        /// What it is.
        found: String,
    },
    /// A table rules read (`tables.<name>`, TBL-040) could not be opened.
    #[error("rule tables: {0}")]
    Table(String),
    /// The Luau state could not be set up.
    #[error("script host setup failed: {0}")]
    Setup(String),
}

/// Every problem found while loading rule scripts. The load fails if there is at least one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub struct LoadError {
    /// The problems, in chunk order.
    pub problems: Vec<LoadProblem>,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, p) in self.problems.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            write!(f, "{p}")?;
        }
        Ok(())
    }
}

/// A call the caller got wrong. Script failures are never call errors: they fall back to the default
/// (ARCH-052).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CallError {
    /// No signature has this name.
    #[error("unknown rule `{0}`")]
    UnknownRule(String),
    /// The rule is server-only and this host loaded the client's rules (ARCH-054).
    #[error("rule `{0}` is not a client-side rule")]
    NotOnThisSide(String),
    /// The inputs do not match the signature.
    #[error("rule `{rule}`: {message}")]
    BadInput {
        /// The rule.
        rule: String,
        /// What is wrong.
        message: String,
    },
}
