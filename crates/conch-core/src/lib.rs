//! Conch terminal core.
//!
//! A [`Session`] is one running terminal: a program (usually a shell) in a pseudo-terminal, whose
//! output is fed into a libghostty-vt terminal on a dedicated IO thread (ADR-0001, ADR-0007).
//!
//! ```no_run
//! use std::process::Command;
//! use conch_core::{Event, Session};
//! use conch_vt::GridSize;
//!
//! let session = Session::spawn(Command::new("/bin/zsh"), GridSize { cols: 80, rows: 24 })?;
//! session.write_input("echo hello\r")?;
//! while let Ok(event) = session.events().recv() {
//!     match event {
//!         Event::Output => println!("{}", session.screen_text()?),
//!         Event::Exited(status) => break,
//!         _ => {}
//!     }
//! }
//! # Ok::<(), conch_core::SessionError>(())
//! ```

mod clipboard;
mod commands;
mod error;
mod escape;
mod finder;
mod folder;
mod notices;
mod regex_search;
mod scroll;
mod session;
mod shell;
mod shell_integration;

pub use clipboard::{ClipboardAccess, ClipboardRequest};
pub use commands::{CommandSnapshot, FinishedCommand, Which, format_duration};
pub use error::SessionError;
pub use finder::{HighlightSink, MAX_MARK_ROWS, SearchMarks, SearchState};
pub use scroll::ScrollAccumulator;
pub use session::{
    BlockSink, Event, FrameSink, PasteOutcome, RenderStateReturn, ScrollEvent, Session,
    SessionResizer, TerminalSettings, ViewScroll,
};
pub use shell::{login_shell, login_shell_with, program_with};
pub use shell_integration::inject;

/// The version of the Conch core crate, taken from `Cargo.toml` at compile time.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_matches_cargo_manifest() {
        // The workspace's version (the crate inherits it), so a release only changes Cargo.toml.
        let manifest = include_str!("../../../Cargo.toml");
        let expected = format!("version = \"{VERSION}\"");
        assert!(
            manifest.lines().any(|line| line.trim() == expected),
            "{VERSION} isn't the workspace version"
        );
    }
}
