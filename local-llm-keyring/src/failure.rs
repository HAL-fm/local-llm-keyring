//! Why a tool call did not do what it was asked.

use std::fmt;

/// A tool call's failure, said to the caller as the tool's error result. No failure ever carries
/// the API key.
#[derive(Debug)]
pub enum Failure {
    /// The tool's parameters are not what it takes.
    Parameters(String),
    /// The database could not be reached, or refused a statement.
    Store(String),
    /// The call's own task ended before it answered.
    Ended(String),
    /// The model server could not be reached, or refused (or the address is not allowed).
    Remote(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Parameters(why) => {
                write!(f, "the parameters are not what this tool takes: {why}")
            }
            Failure::Store(why) => write!(f, "the connection could not be read or written: {why}"),
            Failure::Ended(why) => write!(f, "the call ended before it answered: {why}"),
            Failure::Remote(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for Failure {}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        Failure::Store(error.to_string())
    }
}
