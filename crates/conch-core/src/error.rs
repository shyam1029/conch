//! Errors from a terminal session.

use std::{fmt, io};

/// An error from a [`Session`](crate::Session).
#[derive(Debug)]
#[non_exhaustive]
pub enum SessionError {
    /// The pseudo-terminal or the program in it failed (spawning, reading, writing, resizing).
    Io(io::Error),
    /// libghostty-vt reported an error (for example, a zero terminal size).
    Vt(conch_vt::Error),
    /// The session's IO thread has stopped, so it can't take requests any more.
    Closed,
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionError::Io(err) => write!(f, "terminal I/O error: {err}"),
            SessionError::Vt(err) => write!(f, "terminal emulation error: {err}"),
            SessionError::Closed => f.write_str("the terminal session has stopped"),
        }
    }
}

impl std::error::Error for SessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SessionError::Io(err) => Some(err),
            SessionError::Vt(err) => Some(err),
            SessionError::Closed => None,
        }
    }
}

impl From<io::Error> for SessionError {
    fn from(err: io::Error) -> Self {
        SessionError::Io(err)
    }
}

impl From<conch_vt::Error> for SessionError {
    fn from(err: conch_vt::Error) -> Self {
        SessionError::Vt(err)
    }
}
