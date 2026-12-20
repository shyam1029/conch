//! Conch terminal core.
//!
//! This crate will own a terminal *session*: the pseudo-terminal running the shell, the
//! libghostty-vt terminal state, and the IO thread that connects them (see ADR-0001 and
//! ADR-0007). For now it is an empty skeleton so the workspace, lints and CI have something
//! to build.

/// The version of the Conch core crate, taken from `Cargo.toml` at compile time.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_matches_cargo_manifest() {
        assert_eq!(VERSION, "0.0.0");
    }
}
