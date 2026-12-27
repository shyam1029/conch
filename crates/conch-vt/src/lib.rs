//! Safe Rust API over [libghostty-vt](https://lib.ghostty.org/vt/).
//!
//! This is the **only** crate allowed to use `conch-vt-sys` (ADR-0001, ADR-0003). Everything it
//! exposes is safe to call: every `unsafe` FFI call lives in here, each with a `// SAFETY:` comment
//! explaining why it is sound.
//!
//! The API grows feature by feature: M0 covers creating a terminal, feeding it bytes, resizing,
//! and reading basic state. Rendering, input encoding, search and selection come later.

mod block;
mod clipboard;
mod error;
mod key;
mod link;
mod mouse;
mod paste;
mod render;
mod screen_text;
mod search;
mod selection;
mod semantic;
mod terminal;
pub mod unicode;

pub use block::{BlockStatus, CommandBlock};
pub use clipboard::{ClipboardAnswer, ClipboardRead, ClipboardReader, MAX_CLIPBOARD_WRITE_BYTES};
pub use error::Error;
pub use key::{Key, KeyAction, KeyEncoder, KeyEvent, Mods, OptionAsAlt, is_text_char};
pub use link::{Link, Placed};
pub use mouse::{MouseAction, MouseButton, MouseEncoder, MouseEvent, MouseGeometry};
pub use paste::{encode_focus, encode_paste, paste_is_safe};
pub use render::{
    Cell, CellWidth, Cells, Colors, Cursor, CursorCell, CursorStyle, Dirty, MAX_CELL_CODEPOINTS,
    RenderState, Rgb, Row, Rows, Style, Underline, UpdateError, UpdatingRenderState,
};
pub use search::{MatchRows, SearchMatch, SearchMut, SearchStatus};
pub use semantic::{ScreenPoint, SemanticEvent, SemanticKind, TrackedRef};
pub use terminal::{
    CursorPosition, DEFAULT_BACKGROUND, DEFAULT_FOREGROUND, DesktopNotification, GridSize,
    MAX_NOTIFICATIONS, MAX_TITLE_BYTES, SCROLLBACK_MAX_BYTES, ScrollTo, Scrollbar, Terminal,
    TerminalColors,
};

/// The libghostty-vt version Conch is built against.
pub use conch_vt_sys::LIBGHOSTTY_VT_VERSION;
