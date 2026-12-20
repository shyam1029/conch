//! Turning libghostty-vt result codes into a Rust error type.

use std::fmt;

use conch_vt_sys as sys;

/// An error reported by libghostty-vt.
///
/// The C library returns plain integer result codes (`0` = success, negative = error). This enum
/// gives each one a name. It is `#[non_exhaustive]` because newer library versions may add codes;
/// any code this version doesn't know becomes [`Error::Unknown`] instead of undefined behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The library could not allocate memory.
    OutOfMemory,
    /// An argument was not valid, for example a terminal size of zero.
    InvalidValue,
    /// A provided buffer was too small.
    OutOfSpace,
    /// The requested item has no value.
    NoValue,
    /// Reading from or writing to external I/O failed.
    Io,
    /// Input exceeded a configured limit.
    LimitExceeded,
    /// The library rejected the request.
    Rejected,
    /// This version or build of the library doesn't support the request.
    Unsupported,
    /// A result code this version of Conch doesn't recognise.
    Unknown(i32),
}

impl Error {
    /// Converts a libghostty-vt result code into `Ok(())` or the matching error.
    pub(crate) fn check(code: sys::GhosttyResult) -> Result<(), Error> {
        match code {
            sys::GHOSTTY_SUCCESS => Ok(()),
            sys::GHOSTTY_OUT_OF_MEMORY => Err(Error::OutOfMemory),
            sys::GHOSTTY_INVALID_VALUE => Err(Error::InvalidValue),
            sys::GHOSTTY_OUT_OF_SPACE => Err(Error::OutOfSpace),
            sys::GHOSTTY_NO_VALUE => Err(Error::NoValue),
            sys::GHOSTTY_IO_ERROR => Err(Error::Io),
            sys::GHOSTTY_LIMIT_EXCEEDED => Err(Error::LimitExceeded),
            sys::GHOSTTY_REJECTED => Err(Error::Rejected),
            sys::GHOSTTY_UNSUPPORTED => Err(Error::Unsupported),
            other => Err(Error::Unknown(other)),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::OutOfMemory => f.write_str("libghostty-vt ran out of memory"),
            Error::InvalidValue => f.write_str("invalid value passed to libghostty-vt"),
            Error::OutOfSpace => f.write_str("buffer too small for libghostty-vt result"),
            Error::NoValue => f.write_str("libghostty-vt has no value for this request"),
            Error::Io => f.write_str("libghostty-vt I/O error"),
            Error::LimitExceeded => f.write_str("input exceeded a libghostty-vt limit"),
            Error::Rejected => f.write_str("libghostty-vt rejected the request"),
            Error::Unsupported => f.write_str("not supported by this libghostty-vt build"),
            Error::Unknown(code) => write!(f, "unknown libghostty-vt result code {code}"),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_is_ok() {
        assert_eq!(Error::check(sys::GHOSTTY_SUCCESS), Ok(()));
    }

    #[test]
    fn known_codes_map_to_variants() {
        assert_eq!(
            Error::check(sys::GHOSTTY_INVALID_VALUE),
            Err(Error::InvalidValue)
        );
        assert_eq!(
            Error::check(sys::GHOSTTY_UNSUPPORTED),
            Err(Error::Unsupported)
        );
    }

    #[test]
    fn unknown_codes_are_kept_not_lost() {
        assert_eq!(Error::check(-99), Err(Error::Unknown(-99)));
        assert_eq!(Error::check(7), Err(Error::Unknown(7)));
    }

    #[test]
    fn display_is_human_readable() {
        assert_eq!(
            Error::Unknown(-99).to_string(),
            "unknown libghostty-vt result code -99"
        );
    }
}
