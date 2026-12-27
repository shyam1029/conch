//! A terminal session: a program in a pseudo-terminal, connected to a libghostty-vt terminal.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::panic::{self, AssertUnwindSafe};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use conch_pty::{ForegroundProbe, Pty, WindowSize};

use crate::finder::{Finder, HighlightSink, SearchMarks, SearchState};
use conch_vt::{
    ClipboardAnswer, CommandBlock, CursorStyle, DesktopNotification, GridSize, Key, KeyAction,
    KeyEncoder, KeyEvent, Link, Mods, MouseAction, MouseButton, MouseEncoder, MouseEvent,
    MouseGeometry, OptionAsAlt, RenderState, ScrollTo, Scrollbar, Terminal, TerminalColors,
    UpdatingRenderState, encode_focus, encode_paste, paste_is_safe,
};

use crate::SessionError;
use crate::clipboard::{Clipboard, ClipboardAccess, ClipboardRequest};
use crate::commands::{CommandLog, CommandSnapshot, FinishedCommand, Layout, Which};
use crate::escape::Tail;
use crate::notices::Notices;

/// Cell size in pixels passed to libghostty-vt on resize. Placeholder until the renderer (M1)
/// knows the real font metrics; it only matters for image protocols and pixel size reports.
const CELL_WIDTH_PX: u32 = 8;
const CELL_HEIGHT_PX: u32 = 16;

/// Bytes read from the pseudo-terminal at most per read.
const READ_BUFFER_SIZE: usize = 64 * 1024;

/// Longest a synchronized-output hold (mode 2026) can keep the screen without a new frame,
/// measured from the later of the hold's start and the last frame. Programs end a hold within
/// milliseconds; one that crashed mid-update, or one that never stops holding, would otherwise
/// freeze the screen. So a program that is always mid-update gets at most one frame per timeout.
const RENDER_HOLD_TIMEOUT: Duration = Duration::from_secs(1);

/// Wait before retrying a failed render-state update (it can only fail by running out of memory).
const RETRY_DELAY: Duration = Duration::from_millis(100);

/// Receives frames from a session: called **on the session's IO thread** with the render state
/// half-way through an update. Do as little as possible here — typically send it to the render
/// thread, which calls [`UpdatingRenderState::end_update`], reads what it needs and hands the
/// state back with [`RenderStateReturn::give_back`].
///
/// It **must not block** (send into an unbounded channel, for example): while it runs the session
/// handles no output, input or shutdown. If it panics, that's reported as an [`Event::Error`] and
/// no further frames are published; the session itself keeps working. If the renderer drops a
/// state instead of giving it back, the session takes a new one at the next change.
pub type FrameSink = Box<dyn FnMut(UpdatingRenderState) + Send>;

/// Receives the command blocks in the viewport whenever they change: called **on the session's
/// IO thread**, before the frame they belong to is handed to the [`FrameSink`]. It must not
/// block or panic.
pub type BlockSink = Box<dyn FnMut(Vec<CommandBlock>) + Send>;

/// Resizes a session from any thread. Cheap to clone; see [`Session::resizer`].
#[derive(Clone)]
pub struct SessionResizer(Sender<Message>);

impl std::fmt::Debug for SessionResizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionResizer").finish_non_exhaustive()
    }
}

impl SessionResizer {
    /// Resizes the terminal and the pseudo-terminal; the program gets `SIGWINCH`.
    ///
    /// # Errors
    ///
    /// [`SessionError::Vt`] with [`conch_vt::Error::InvalidValue`] if a dimension is zero;
    /// [`SessionError::Closed`] if the session has stopped.
    pub fn resize(&self, size: GridSize) -> Result<(), SessionError> {
        // Checked here so the caller gets the error directly instead of as a later event.
        if size.cols == 0 || size.rows == 0 {
            return Err(SessionError::Vt(conch_vt::Error::InvalidValue));
        }
        self.0
            .send(Message::Resize(size))
            .map_err(|_| SessionError::Closed)
    }
}

/// The config file's settings that the terminal itself applies (see [`Session::configure`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSettings {
    /// About how many lines of history to keep; 0 keeps none.
    pub scrollback_lines: u32,
    /// The cursor shown until a program picks one.
    pub cursor_style: CursorStyle,
    /// Whether that cursor blinks.
    pub cursor_blink: bool,
    /// Which Option keys act as Alt.
    pub option_as_alt: OptionAsAlt,
    /// The theme's colours (default foreground, background, cursor, palette).
    pub colors: TerminalColors,
    /// Whether command blocks are worked out for the renderer (see
    /// [`Session::set_block_sink`]).
    pub command_blocks: bool,
    /// Whether programs may put text on the clipboard (`clipboard-write`).
    pub clipboard_write: bool,
    /// What programs may do when they ask to read it (`clipboard-read`).
    pub clipboard_read: ClipboardAccess,
}

/// What happened to a paste (see [`Session::paste`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteOutcome {
    /// Written to the program.
    Pasted,
    /// Not written: it has line breaks and the program doesn't use bracketed paste, so each
    /// line would run as a command. Ask the person, then paste again allowing it.
    NeedsConfirmation,
    /// Nothing to paste.
    Empty,
    /// Not written: a program's clipboard read is waiting for an answer.
    Busy,
    /// Not written: the program hasn't read its earlier input for so long that more can't be
    /// queued, or the text couldn't be encoded.
    Failed,
}

/// Scrolling from a wheel or trackpad: whole lines (see [`crate::ScrollAccumulator`]) at a
/// pointer position in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollEvent {
    /// Lines to scroll: negative up (towards older output), positive down.
    pub lines: i32,
    /// Pointer position in pixels from the drawable's top-left (where wheel events are reported).
    pub x: f32,
    /// Pointer position in pixels.
    pub y: f32,
    /// Modifiers held.
    pub mods: Mods,
    /// Momentum after the fingers left the trackpad. It moves the scrollback like any scroll,
    /// but isn't sent to programs (it would flood them with wheel events or arrows after the
    /// gesture ended).
    pub momentum: bool,
}

/// Scrolling asked for by a key or menu (see [`Session::scroll_view`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewScroll {
    /// So that this row (counted from the oldest) is the top one.
    Row(u64),
    /// The oldest history.
    Top,
    /// The live screen.
    Bottom,
    /// Rows: negative up (towards older output), positive down.
    Lines(i32),
    /// Screens less one row, so a line stays for the eye to follow: negative up.
    Pages(i32),
}

/// Hands a render state back to its session's IO thread, so the next frame can be prepared.
/// Cheap to clone; giving a state back after the session has stopped does nothing.
#[derive(Clone)]
pub struct RenderStateReturn(Sender<Message>);

impl RenderStateReturn {
    /// Gives the render state back. Do it as soon as the frame's data is copied out (before any
    /// GPU work): while the renderer holds it, no new frame can be prepared.
    pub fn give_back(&self, state: RenderState) {
        // Fails only if the session is gone; then nobody needs the state.
        let _ = self.0.send(Message::RenderStateReturned(state));
    }
}

impl fmt::Debug for RenderStateReturn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderStateReturn").finish_non_exhaustive()
    }
}

/// Something that happened in a session. Read them from [`Session::events`].
#[derive(Debug)]
#[non_exhaustive]
pub enum Event {
    /// The program printed something and the terminal state changed. Several outputs may arrive
    /// before you look; read the screen once for all of them.
    Output,
    /// The program exited (and all its output has been processed).
    Exited(ExitStatus),
    /// Sending input to or resizing the pseudo-terminal failed. The session keeps running.
    Error(io::Error),
}

/// A question about the command log; it sends its own answer.
type CommandQuestion = Box<dyn FnOnce(&CommandLog, &Terminal) + Send>;

/// A message to the IO thread. Everything the IO thread does starts with one of these, from the
/// [`Session`] handle or from the reader thread, and they're handled strictly in arrival order.
enum Message {
    /// Output read from the pseudo-terminal (from the reader thread).
    Output(Vec<u8>),
    /// The pseudo-terminal's program side has closed: all programs exited (from the reader thread).
    OutputClosed,
    /// Reading from the pseudo-terminal failed unexpectedly (from the reader thread).
    ReadFailed(io::Error),
    /// Keyboard input for the program.
    Input(Vec<u8>),
    /// A key event, encoded on the IO thread for the program's current input modes.
    Key(KeyEvent),
    /// New Option-key behaviour for key events.
    OptionAsAlt(OptionAsAlt),
    /// A mouse event to encode.
    Mouse(MouseEvent, MouseGeometry),
    /// Select everything (Edit > Select All).
    SelectAll,
    /// Erase the history, and with `true` the screen above the line being typed too.
    Clear(bool),
    /// Scroll the view from a key or menu.
    ScrollView(ViewScroll),
    /// The pointer is held past the top or bottom while selecting: scroll by this many rows
    /// and extend the selection to the (clamped) position.
    Autoscroll(i32, MouseEvent, MouseGeometry),
    /// A sideways scroll (columns in `lines`), for a program tracking the mouse.
    ScrollSideways(ScrollEvent, MouseGeometry),
    /// Scroll to an earlier (negative) or later prompt.
    JumpToPrompt(isize),
    /// Select a command's output.
    SelectOutput(Which),
    /// A question about the commands run; it sends its own answer.
    ReadCommands(CommandQuestion),
    /// Scrolling to route (wheel events, arrow keys or the scrollback).
    Scroll(ScrollEvent, MouseGeometry),
    /// A request for the viewport's place in the scrollback.
    Scrollbar(Sender<Scrollbar>),
    /// Forget held mouse buttons (focus was lost; their releases won't arrive).
    ResetMouse,
    /// Text to paste; `true` allows a paste that needs confirmation. Skipped if the flag is
    /// already set (the requester gave up). The outcome is replied.
    Paste(String, bool, Arc<AtomicBool>, Sender<PasteOutcome>),
    /// The window gained or lost keyboard focus.
    Focus(bool),
    /// A request for the selected text.
    SelectionText(Sender<Option<String>>),
    /// New settings from the config file (boxed: the palette makes them large).
    Configure(Box<TerminalSettings>),
    /// New window size.
    Resize(GridSize),
    /// Request for the screen text; the answer goes back on the included channel.
    ScreenText(Sender<Result<String, conch_vt::Error>>),
    /// Where to send search highlights.
    HighlightSink(HighlightSink),
    /// Where to send command blocks.
    BlockSink(BlockSink),
    /// Find this (the find bar's field changed); `true` reads it as a regular expression.
    Find(String, bool),
    /// Select the next (older) match.
    FindNext,
    /// Select the previous (newer) match.
    FindPrevious,
    /// Close the search.
    EndFind,
    /// The renderer is done with the render state (from a [`RenderStateReturn`]).
    RenderStateReturned(RenderState),
    /// Stop the IO thread (sent when the `Session` is dropped).
    Shutdown,
}

/// A running terminal session: a program (usually a shell) in a pseudo-terminal, whose output is
/// fed into a libghostty-vt [`Terminal`].
///
/// # Threads
///
/// Each session runs two threads:
///
/// - the **IO thread** owns the `Terminal` and the `Pty`, and is the only thread that ever touches
///   them (ADR-0003, ADR-0007). It handles one message at a time, in order.
/// - the **reader thread** blocks on reading the pseudo-terminal and forwards each chunk of output
///   to the IO thread.
///
/// The `Session` value itself is just a handle: its methods send messages to the IO thread.
/// Dropping it stops the IO thread, which kills the program if it's still running.
#[derive(Debug)]
pub struct Session {
    messages: Sender<Message>,
    events: Receiver<Event>,
    io_thread: Option<JoinHandle<()>>,
    /// Whether anything is selected, kept current by the IO thread (read without waiting).
    selected: Arc<AtomicBool>,
    /// Whether the program tracks the mouse, kept current by the IO thread.
    mouse_tracking: Arc<AtomicBool>,
    /// Whether there are commands to act on, kept current by the IO thread.
    has_commands: Arc<AtomicBool>,
    /// Whether the cursor is at the shell's prompt, kept current by the IO thread.
    at_prompt: Arc<AtomicBool>,
    /// The kitty keyboard protocol flags the program set, kept current by the IO thread.
    kitty_flags: Arc<AtomicU8>,
    /// Whether the alternate screen is showing, kept current by the IO thread.
    alternate_screen: Arc<AtomicBool>,
    /// The title a program set, kept current by the IO thread (read without waiting).
    title: Arc<Mutex<Option<String>>>,
    /// The working folder the shell last reported, kept current by the IO thread.
    pwd: Arc<Mutex<Option<String>>>,
    /// The find bar's state, kept current by the IO thread.
    search: Arc<Mutex<SearchState>>,
    /// Where all the matches are, kept current by the IO thread.
    marks: Arc<Mutex<SearchMarks>>,
    /// The viewport's place in the history, kept current by the IO thread.
    position: Arc<Mutex<Scrollbar>>,
    /// Finished commands and notifications, filled by the IO thread.
    notices: Arc<Mutex<Notices>>,
    /// Programs' clipboard writes and reads, shared with the IO and reader threads.
    clipboard: Arc<Clipboard>,
    /// Tells which program is in the foreground, without the IO thread (dropped before the
    /// pseudo-terminal, so the program still gets its hang-up signal right away).
    foreground: Option<ForegroundProbe>,
}

impl Session {
    /// Starts `command` in a new pseudo-terminal of `size` cells and begins processing its output.
    ///
    /// # Errors
    ///
    /// [`SessionError::Vt`] if the terminal can't be created (for example, a zero size);
    /// [`SessionError::Io`] if the pseudo-terminal or program can't be started.
    pub fn spawn(command: Command, size: GridSize) -> Result<Self, SessionError> {
        Self::start(command, size, None)
    }

    /// Like [`spawn`](Self::spawn), and also prepares frames for a renderer.
    ///
    /// Whenever the screen changed, the renderer has handed the render state back, and the
    /// program isn't in the middle of a synchronized update (mode 2026, at most
    /// one second), the IO thread starts an update and passes the state to `sink`. Output that
    /// arrives while the renderer holds the state is collected into the next frame, so frames
    /// never queue up and nothing happens while the screen doesn't change.
    ///
    /// # Errors
    ///
    /// As [`spawn`](Self::spawn).
    pub fn spawn_with_renderer(
        command: Command,
        size: GridSize,
        sink: FrameSink,
    ) -> Result<(Self, RenderStateReturn), SessionError> {
        let session = Self::start(command, size, Some(sink))?;
        let give_back = RenderStateReturn(session.messages.clone());
        Ok((session, give_back))
    }

    fn start(
        command: Command,
        size: GridSize,
        sink: Option<FrameSink>,
    ) -> Result<Self, SessionError> {
        let mut terminal = Terminal::new(size.cols, size.rows)?;
        // Wide characters made of several codepoints (emoji sequences) take the cells they show
        // in; the input method's preedit overlay measures text the same way.
        terminal.enable_grapheme_clustering();
        let renderer = sink.map(|sink| Renderer::new(sink, &mut terminal));
        let clipboard = Arc::new(Clipboard::default());
        terminal.set_clipboard_reader(Some(Box::new({
            let clipboard = Arc::clone(&clipboard);
            move |read| clipboard.read(read)
        })));
        let pty = Pty::spawn(command, window_size(size))?;
        let reader = pty.reader()?;

        let (messages, inbox) = mpsc::channel();
        let (event_sender, events) = mpsc::channel();
        let writer = Writer::spawn(pty.writer()?, event_sender.clone())?;
        let selected = Arc::new(AtomicBool::new(false));
        let mouse_tracking = Arc::new(AtomicBool::new(false));
        let has_commands = Arc::new(AtomicBool::new(false));
        let at_prompt = Arc::new(AtomicBool::new(false));
        let kitty_flags = Arc::new(AtomicU8::new(0));
        let alternate_screen = Arc::new(AtomicBool::new(false));
        let title = Arc::new(Mutex::new(None));
        let pwd = Arc::new(Mutex::new(None));
        let search = Arc::new(Mutex::new(SearchState::default()));
        let marks = Arc::new(Mutex::new(SearchMarks::default()));
        let position = Arc::new(Mutex::new(Scrollbar::default()));
        let notices = Arc::new(Mutex::new(Notices::default()));
        let foreground = Some(pty.foreground_probe()?);

        let reader_messages = messages.clone();
        let reader_clipboard = Arc::clone(&clipboard);
        // The reader thread is detached on purpose: it stops by itself once the program side of
        // the pseudo-terminal closes, and joining it could hang if some background process kept
        // the terminal open.
        thread::Builder::new()
            .name("conch-pty-reader".into())
            .spawn(move || read_loop(reader, &reader_messages, &reader_clipboard))?;

        let io_thread = thread::Builder::new().name("conch-io".into()).spawn({
            let shared = Shared {
                selected: Arc::clone(&selected),
                mouse_tracking: Arc::clone(&mouse_tracking),
                has_commands: Arc::clone(&has_commands),
                at_prompt: Arc::clone(&at_prompt),
                kitty_flags: Arc::clone(&kitty_flags),
                alternate_screen: Arc::clone(&alternate_screen),
                title: Arc::clone(&title),
                pwd: Arc::clone(&pwd),
                search: Arc::clone(&search),
                marks: Arc::clone(&marks),
                position: Arc::clone(&position),
                notices: Arc::clone(&notices),
                clipboard: Arc::clone(&clipboard),
            };
            move || {
                io_loop(
                    terminal,
                    pty,
                    &writer,
                    renderer,
                    &inbox,
                    &event_sender,
                    &shared,
                );
            }
        })?;

        Ok(Self {
            messages,
            events,
            io_thread: Some(io_thread),
            selected,
            mouse_tracking,
            has_commands,
            at_prompt,
            kitty_flags,
            alternate_screen,
            title,
            pwd,
            search,
            marks,
            position,
            notices,
            clipboard,
            foreground,
        })
    }

    /// Sends keyboard input to the program, as if typed (`b"ls\r"` runs `ls` in a shell).
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped. A failed write is reported later as
    /// [`Event::Error`].
    pub fn write_input(&self, bytes: impl Into<Vec<u8>>) -> Result<(), SessionError> {
        self.send(Message::Input(bytes.into()))
    }

    /// Sends a key press (or repeat/release) to the program. It's encoded on the IO thread with
    /// the terminal's input modes at that moment (cursor-key mode, kitty keyboard protocol, …),
    /// so keys and output stay in order.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped. A failed write is reported later as
    /// [`Event::Error`].
    pub fn send_key(&self, event: KeyEvent) -> Result<(), SessionError> {
        self.send(Message::Key(event))
    }

    /// Sets whether the Option key acts as Alt for later key events (default: it types
    /// characters, as everywhere else on macOS).
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn set_option_as_alt(&self, option_as_alt: OptionAsAlt) -> Result<(), SessionError> {
        self.send(Message::OptionAsAlt(option_as_alt))
    }

    /// Resizes the terminal and the pseudo-terminal; the program gets `SIGWINCH`.
    ///
    /// # Errors
    ///
    /// [`SessionError::Vt`] with [`conch_vt::Error::InvalidValue`] if a dimension is zero;
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn resize(&self, size: GridSize) -> Result<(), SessionError> {
        self.resizer().resize(size)
    }

    /// A handle that resizes this session from any thread (the render thread reports new grid
    /// sizes; `Session` itself stays on its owner's thread).
    pub fn resizer(&self) -> SessionResizer {
        SessionResizer(self.messages.clone())
    }

    /// A mouse button or motion event, encoded on the IO thread for the program's mouse
    /// tracking mode. Programs that didn't ask for mouse events get nothing.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn send_mouse(
        &self,
        event: MouseEvent,
        geometry: MouseGeometry,
    ) -> Result<(), SessionError> {
        self.send(Message::Mouse(event, geometry))
    }

    /// Selects everything: the scrollback and the screen.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn select_all(&self) -> Result<(), SessionError> {
        self.send(Message::SelectAll)
    }

    /// Edit > Clear Buffer: keeps the line being typed (the whole prompt, if the shell marked
    /// it) at the top and erases everything above, history included. Nothing is sent to the
    /// program. On the alternate screen, or with scroll margins set, only the history goes.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn clear_buffer(&self) -> Result<(), SessionError> {
        self.send(Message::Clear(true))
    }

    /// Erases the history; the screen stays.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn clear_scrollback(&self) -> Result<(), SessionError> {
        self.send(Message::Clear(false))
    }

    /// Scrolls the view through the history. Nothing moves on the alternate screen, which has
    /// none.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn scroll_view(&self, scroll: ViewScroll) -> Result<(), SessionError> {
        self.send(Message::ScrollView(scroll))
    }

    /// Whether the alternate screen (vim, less…) is showing, as of the output processed so far.
    pub fn alternate_screen(&self) -> bool {
        self.alternate_screen.load(Ordering::Relaxed)
    }

    /// Scrolls up to the previous prompt (`by` -1) or down to the next (1), as far as the shell
    /// marked its prompts. Nothing on the alternate screen.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn jump_to_prompt(&self, by: isize) -> Result<(), SessionError> {
        self.send(Message::JumpToPrompt(by))
    }

    /// Selects the output of a command, if it printed anything.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn select_output(&self, which: Which) -> Result<(), SessionError> {
        self.send(Message::SelectOutput(which))
    }

    /// The text a command printed; `None` if there's no such command or it printed nothing.
    /// Waits briefly for the IO thread's answer, as [`selection_text`](Self::selection_text) does.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn output_text(&self, which: Which) -> Result<Option<String>, SessionError> {
        self.read_commands(move |log, terminal| log.output_text(terminal, which))
    }

    /// The command line of a command (see [`output_text`](Self::output_text) for the rest).
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn command_text(&self, which: Which) -> Result<Option<String>, SessionError> {
        self.read_commands(move |log, terminal| log.command_text(terminal, which))
    }

    /// The [`id`](CommandSnapshot::id) of the command that has run at (`x`, `y`) pixels from the
    /// view's top-left.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn command_at(
        &self,
        x: f32,
        y: f32,
        geometry: MouseGeometry,
    ) -> Result<Option<u64>, SessionError> {
        let which = Which::At { x, y, geometry };
        self.read_commands(move |log, terminal| log.id(terminal, which))
    }

    /// The commands still in the history, oldest first.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn commands(&self) -> Result<Vec<CommandSnapshot>, SessionError> {
        self.read_commands(|log, terminal| Some(log.snapshot(terminal)))
            .map(Option::unwrap_or_default)
    }

    /// Whether a command has run that can be acted on (not on the alternate screen), without
    /// waiting for the IO thread (for enabling menu items).
    pub fn has_commands(&self) -> bool {
        self.has_commands.load(Ordering::Relaxed)
    }

    /// Whether the cursor is at the shell's prompt (from its OSC 133 marks), as of the output
    /// processed so far: then the shell, not a program it started, is reading the keyboard.
    pub fn at_prompt(&self) -> bool {
        self.at_prompt.load(Ordering::Relaxed)
    }

    /// Asks the IO thread about the command log; `None` also if it doesn't answer in time.
    fn read_commands<T: Send + 'static>(
        &self,
        ask: impl FnOnce(&CommandLog, &Terminal) -> Option<T> + Send + 'static,
    ) -> Result<Option<T>, SessionError> {
        // Held by a clipboard read: no answer would come in time.
        if self.clipboard.pending() {
            return Ok(None);
        }
        let (reply, answer) = mpsc::channel();
        self.send(Message::ReadCommands(Box::new(move |log, terminal| {
            // The requester may have given up waiting; then the answer is simply dropped.
            let _ = reply.send(ask(log, terminal));
        })))?;
        self.clipboard
            .wait_unless_held(&answer, SELECTION_WAIT)
            .map(Option::flatten)
            .map_err(|_| SessionError::Closed)
    }

    /// The link under (`x`, `y`) pixels from the view's top-left (see
    /// [`Terminal::link_at`]). Waits briefly for the IO thread's answer.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn link_at(
        &self,
        x: f32,
        y: f32,
        geometry: MouseGeometry,
    ) -> Result<Option<Link>, SessionError> {
        self.read_commands(move |_, terminal| terminal.link_at(geometry, x, y))
    }

    /// While a selection is being dragged with the pointer past the top or bottom: scrolls by
    /// `lines` (negative: up) and extends the selection to `event`'s position (clamped to the
    /// view). Does nothing unless the left button is selecting.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn autoscroll(
        &self,
        lines: i32,
        event: MouseEvent,
        geometry: MouseGeometry,
    ) -> Result<(), SessionError> {
        self.send(Message::Autoscroll(lines, event, geometry))
    }

    /// Scrolls sideways by `event.lines` columns (negative: left): wheel-left and wheel-right
    /// events for a program tracking the mouse; nothing otherwise (the terminal doesn't scroll
    /// sideways).
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn scroll_sideways(
        &self,
        event: ScrollEvent,
        geometry: MouseGeometry,
    ) -> Result<(), SessionError> {
        self.send(Message::ScrollSideways(event, geometry))
    }

    /// Whether the program tracks the mouse (then clicks, including right-clicks, are its), as
    /// of the output processed so far.
    pub fn mouse_tracking(&self) -> bool {
        self.mouse_tracking.load(Ordering::Relaxed)
    }

    /// The kitty keyboard protocol flags the program set (0 if it isn't using the protocol), as
    /// of the output processed so far.
    pub fn kitty_keyboard_flags(&self) -> u8 {
        self.kitty_flags.load(Ordering::Relaxed)
    }

    /// Scrolls by `event.lines` (negative: up, towards older output), the way the program
    /// expects: as wheel events if it tracks the mouse, as Up/Down arrow keys on the alternate
    /// screen with alternate scroll (mode 1007, on by default) so `less` and `vim` scroll, and
    /// otherwise through the scrollback.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn scroll(&self, event: ScrollEvent, geometry: MouseGeometry) -> Result<(), SessionError> {
        self.send(Message::Scroll(event, geometry))
    }

    /// Pastes `text` the way the program expects: marked as a paste (bracketed, mode 2004) if
    /// it asked, with newlines as Return otherwise, and without control characters either way
    /// (so a paste can't carry escape sequences). A paste with line breaks into a program that
    /// doesn't use bracketed paste would run each line as a command, so unless `allow_unsafe`
    /// it isn't written and [`PasteOutcome::NeedsConfirmation`] comes back. Returns the view to
    /// the bottom. A program that asked for paste events (mode 5522) is told of the paste
    /// instead and reads it, unless reads are denied: for a few seconds that read gets `text`
    /// without asking. Waits for the IO
    /// thread's answer, but not while a clipboard read holds it ([`PasteOutcome::Busy`]).
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn paste(&self, text: String, allow_unsafe: bool) -> Result<PasteOutcome, SessionError> {
        if self.clipboard.pending() {
            return Ok(PasteOutcome::Busy);
        }
        let (reply, answer) = mpsc::channel();
        // Set by whichever comes first: the IO thread doing the paste, or this giving up on it.
        let claimed = Arc::new(AtomicBool::new(false));
        self.send(Message::Paste(
            text,
            allow_unsafe,
            Arc::clone(&claimed),
            reply,
        ))?;
        loop {
            match answer.recv_timeout(PASTE_CHECK) {
                Ok(outcome) => return Ok(outcome),
                Err(RecvTimeoutError::Disconnected) => return Err(SessionError::Closed),
                // A read arrived before the paste's turn: waiting would hold up the main
                // thread, which has to answer it.
                Err(RecvTimeoutError::Timeout) => {
                    if self.clipboard.pending() && !claimed.swap(true, Ordering::SeqCst) {
                        return Ok(PasteOutcome::Busy);
                    }
                }
            }
        }
    }

    /// The selected text, if anything is selected (wrapped lines joined, trailing spaces
    /// trimmed). Waits for the IO thread's answer.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn selection_text(&self) -> Result<Option<String>, SessionError> {
        if self.clipboard.pending() {
            return Ok(None);
        }
        let (reply, answer) = mpsc::channel();
        self.send(Message::SelectionText(reply))?;
        // Bounded: under a flood of output the IO thread may be far behind, and the caller is
        // usually the main thread. No answer in time means nothing to copy this time.
        self.clipboard
            .wait_unless_held(&answer, SELECTION_WAIT)
            .map(Option::flatten)
            .map_err(|_| SessionError::Closed)
    }

    /// Whether anything is selected, without waiting for the IO thread (for enabling Edit >
    /// Copy). Current as of the last message the IO thread handled.
    pub fn has_selection(&self) -> bool {
        self.selected.load(Ordering::Relaxed)
    }

    /// Applies settings from the config file to the running terminal: scrollback size (lowering it
    /// drops the oldest history at once), the default cursor, and Option-as-Alt.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn configure(&self, settings: TerminalSettings) -> Result<(), SessionError> {
        self.send(Message::Configure(Box::new(settings)))
    }

    /// Tells programs that asked for focus reports (mode 1004) that the window gained or lost
    /// keyboard focus.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn set_focused(&self, focused: bool) -> Result<(), SessionError> {
        self.send(Message::Focus(focused))
    }

    /// Forgets which mouse buttons are held, for when their releases can't arrive (the window
    /// lost focus mid-drag).
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn reset_mouse_buttons(&self) -> Result<(), SessionError> {
        self.send(Message::ResetMouse)
    }

    /// Where the viewport is in the scrollback. Waits for the IO thread's answer.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped.
    pub fn scrollbar(&self) -> Result<Scrollbar, SessionError> {
        let (reply, answer) = mpsc::channel();
        self.send(Message::Scrollbar(reply))?;
        answer.recv().map_err(|_| SessionError::Closed)
    }

    /// The visible screen as plain text (see [`Terminal::screen_text`]), including all output
    /// the IO thread has processed so far.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the IO thread has stopped; [`SessionError::Vt`] if formatting
    /// fails.
    pub fn screen_text(&self) -> Result<String, SessionError> {
        let (reply, answer) = mpsc::channel();
        self.send(Message::ScreenText(reply))?;
        let text = answer.recv().map_err(|_| SessionError::Closed)??;
        Ok(text)
    }

    /// The title a program set (OSC 0 or 2), as of the output processed so far; `None` if none.
    pub fn title(&self) -> Option<String> {
        self.title
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The folder the terminal is in: the foreground program's or the shell's, as the system
    /// reports it. Only if that can't be read (the shell has exited) the folder the shell last
    /// reported itself (OSC 7 and friends), if it's on this machine and exists: any program's
    /// output can contain such a report, so it never overrides the real one.
    pub fn working_directory(&self) -> Option<std::path::PathBuf> {
        if let Some(folder) = self.foreground.as_ref().and_then(ForegroundProbe::folder) {
            return Some(folder);
        }
        let report = self
            .pwd
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        let host = conch_pty::host_name().unwrap_or_default();
        crate::folder::folder_from_report(&report, &host).filter(|folder| folder.is_dir())
    }

    /// The program in the foreground if it isn't the shell (see [`ForegroundProbe::program`]):
    /// whether closing the terminal would interrupt something. Answered right away, however busy
    /// the terminal is.
    pub fn foreground_program(&self) -> Option<String> {
        self.foreground.as_ref().and_then(ForegroundProbe::program)
    }

    /// Where to send the search matches on screen whenever they change (a renderer's
    /// highlight sink).
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the session has stopped.
    pub fn set_highlight_sink(&self, sink: HighlightSink) -> Result<(), SessionError> {
        self.send(Message::HighlightSink(sink))
    }

    /// Where to send the command blocks on screen (from the shell's marks) whenever they change.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the session has stopped.
    pub fn set_block_sink(&self, sink: BlockSink) -> Result<(), SessionError> {
        self.send(Message::BlockSink(sink))
    }

    /// The commands that finished since the last call (at most the 10 newest), without waiting.
    pub fn take_finished_commands(&self) -> Vec<FinishedCommand> {
        self.notices().take_finished()
    }

    /// The notifications programs asked for since the last call (at most one a second and 10
    /// waiting), without waiting.
    pub fn take_notifications(&self) -> Vec<DesktopNotification> {
        self.notices().take_notifications()
    }

    fn notices(&self) -> std::sync::MutexGuard<'_, Notices> {
        self.notices.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Finds `text` on screen and in the scrollback (ASCII letters in any case), opening the
    /// search if needed; matches are counted ([`search_state`](Self::search_state)) and
    /// highlighted. Empty text finds nothing but keeps the search open.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the session has stopped.
    pub fn find(&self, text: impl Into<String>) -> Result<(), SessionError> {
        self.send(Message::Find(text.into(), false))
    }

    /// [`find`](Self::find) with a regular expression (the `regex` crate's syntax), matched
    /// against each line with wrapped rows joined; case is ignored unless the pattern says
    /// `(?-i)`. An invalid one finds nothing and is reported
    /// ([`SearchState::invalid`]).
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the session has stopped.
    pub fn find_regex(&self, pattern: impl Into<String>) -> Result<(), SessionError> {
        self.send(Message::Find(pattern.into(), true))
    }

    /// Where the matches are, as of the IO thread's last look (read without waiting).
    pub fn search_marks(&self) -> SearchMarks {
        self.marks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// [`scrollbar`](Self::scrollbar) as of the IO thread's last pass, without waiting.
    pub fn scroll_position(&self) -> Scrollbar {
        *self.position.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Selects the next match, toward older output (wrapping), and scrolls to it.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the session has stopped.
    pub fn find_next(&self) -> Result<(), SessionError> {
        self.send(Message::FindNext)
    }

    /// Selects the previous match, toward newer output (wrapping), and scrolls to it.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the session has stopped.
    pub fn find_previous(&self) -> Result<(), SessionError> {
        self.send(Message::FindPrevious)
    }

    /// Closes the search: no more highlights.
    ///
    /// # Errors
    ///
    /// [`SessionError::Closed`] if the session has stopped.
    pub fn end_find(&self) -> Result<(), SessionError> {
        self.send(Message::EndFind)
    }

    /// The find bar's state as of the IO thread's last pass (read without waiting).
    pub fn search_state(&self) -> SearchState {
        *self.search.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The text programs last put on the clipboard since this was last called, without waiting;
    /// the app puts it there.
    pub fn take_clipboard_write(&self) -> Option<String> {
        self.clipboard.take_write()
    }

    /// The program's read of the clipboard waiting for an answer, without waiting. While there
    /// is one, the IO thread is held: nothing else it's asked is answered.
    pub fn clipboard_request(&self) -> Option<ClipboardRequest> {
        self.clipboard.request()
    }

    /// Answers the request called `id` ([`ClipboardRequest::id`]); nothing if it has gone
    /// (refused after 60 seconds).
    pub fn answer_clipboard(&self, id: u64, answer: ClipboardAnswer) {
        self.clipboard.answer(id, answer);
    }

    /// Events from the session: output, exit, errors. Use `recv`, `recv_timeout` or `try_recv`.
    pub fn events(&self) -> &Receiver<Event> {
        &self.events
    }

    fn send(&self, message: Message) -> Result<(), SessionError> {
        self.messages
            .send(message)
            .map_err(|_| SessionError::Closed)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Before the IO thread closes the pseudo-terminal: the last handle to it closing is what
        // sends the program its hang-up signal.
        self.foreground = None;
        // The IO thread may be waiting for a clipboard answer that won't come.
        self.clipboard.close();
        // If the IO thread already stopped, the send fails; nothing to do then.
        let _ = self.messages.send(Message::Shutdown);
        if let Some(io_thread) = self.io_thread.take() {
            // A panic on the IO thread would be a bug; don't panic again while dropping.
            let _ = io_thread.join();
        }
    }
}

fn window_size(size: GridSize) -> WindowSize {
    WindowSize {
        cols: size.cols,
        rows: size.rows,
    }
}

/// Reader thread: forwards pseudo-terminal output to the IO thread until the program side closes.
fn read_loop(mut reader: File, messages: &Sender<Message>, clipboard: &Clipboard) {
    let mut buf = vec![0_u8; READ_BUFFER_SIZE];
    loop {
        clipboard.wait_until_idle();
        let message = match reader.read(&mut buf) {
            Ok(0) => Message::OutputClosed,
            Ok(n) => Message::Output(buf[..n].to_vec()),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            // The handle is non-blocking (see `Writer::spawn`): wait for output.
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                match conch_pty::wait_readable(&reader) {
                    Ok(()) => continue,
                    Err(err) => Message::ReadFailed(err),
                }
            }
            Err(err) if conch_pty::is_closed(&err) => Message::OutputClosed,
            Err(err) => Message::ReadFailed(err),
        };
        let last = !matches!(message, Message::Output(_));
        // A failed send means the IO thread has stopped; then nobody needs the output.
        if messages.send(message).is_err() || last {
            return;
        }
    }
}

/// Writes the terminal's answers to the program's queries (cursor position, device attributes,
/// …) back to the program as input. Programs that ask usually wait for the answer: fish, for
/// example, won't draw its prompt until it gets one.
fn send_replies(terminal: &mut Terminal, writer: &Writer, events: &Sender<Event>) {
    let _ = writer.send(&terminal.take_replies(), events);
}

/// How often a waiting paste looks whether a clipboard read got in its way.
const PASTE_CHECK: Duration = Duration::from_millis(20);

/// How long `Session::selection_text` waits for the IO thread.
const SELECTION_WAIT: Duration = Duration::from_millis(500);

/// Chunks of input waiting for the program; beyond this, more input is dropped.
const WRITE_QUEUE_CHUNKS: usize = 256;

/// Bytes of input waiting for the program (a paste, typically); beyond this, more is refused.
const WRITE_QUEUE_BYTES: usize = 4 << 20;

/// How long the writer waits for room before checking whether its session has ended.
const WRITE_WAIT: Duration = Duration::from_millis(250);

/// The program's input, written on a thread of its own, so a program that stops reading never
/// holds up the IO thread (which keeps processing output, resizes and frames). Writes don't
/// block: the thread waits for room in short steps, so once the session has ended it stops
/// even if some process keeps the terminal open and never reads.
struct Writer {
    queue: SyncSender<Vec<u8>>,
    /// Bytes queued or being written.
    pending: Arc<AtomicUsize>,
    /// Set when the session is done with the writer: the thread stops instead of waiting.
    stopped: Arc<AtomicBool>,
}

impl Writer {
    /// Starts the writer thread with `file` (a handle to the pseudo-terminal), making it
    /// non-blocking (which the reader, sharing the open file, handles too). The thread is
    /// detached: it ends when the session drops the writer, or a write fails (the program side
    /// closed).
    fn spawn(mut file: File, events: Sender<Event>) -> io::Result<Self> {
        conch_pty::set_nonblocking(&file)?;
        let (queue, chunks) = mpsc::sync_channel::<Vec<u8>>(WRITE_QUEUE_CHUNKS);
        let pending = Arc::new(AtomicUsize::new(0));
        let stopped = Arc::new(AtomicBool::new(false));
        thread::Builder::new()
            .name("conch-pty-writer".into())
            .spawn({
                let pending = Arc::clone(&pending);
                let stopped = Arc::clone(&stopped);
                move || {
                    for chunk in chunks {
                        if !write_chunk(&mut file, &chunk, &stopped, &events) {
                            break;
                        }
                        pending.fetch_sub(chunk.len(), Ordering::SeqCst);
                    }
                    // Nothing will be written any more: later input is refused as undeliverable
                    // (disconnected), not as "the program isn't reading".
                    pending.store(0, Ordering::SeqCst);
                }
            })?;
        Ok(Self {
            queue,
            pending,
            stopped,
        })
    }

    /// Counts `len` bytes as waiting, unless that would pass [`WRITE_QUEUE_BYTES`].
    fn reserve(&self, len: usize) -> bool {
        let before = self.pending.fetch_add(len, Ordering::SeqCst);
        if before.saturating_add(len) > WRITE_QUEUE_BYTES {
            self.pending.fetch_sub(len, Ordering::SeqCst);
            return false;
        }
        true
    }

    /// Queues `bytes` within the limits; whether they were queued.
    fn try_queue(&self, bytes: &[u8]) -> Result<(), TrySendError<Vec<u8>>> {
        if !self.reserve(bytes.len()) {
            return Err(TrySendError::Full(Vec::new()));
        }
        self.queue.try_send(bytes.to_vec()).inspect_err(|_| {
            self.pending.fetch_sub(bytes.len(), Ordering::SeqCst);
        })
    }

    /// Typed input and query replies. If the program has stopped reading for so long that the
    /// queue is full, the input is dropped with an error rather than freezing the terminal.
    /// Returns whether the bytes were queued (empty bytes count as queued).
    fn send(&self, bytes: &[u8], events: &Sender<Event>) -> bool {
        if bytes.is_empty() {
            return true;
        }
        match self.try_queue(bytes) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                let reason = if bytes.len() > WRITE_QUEUE_BYTES {
                    "input over 4 MB at once: input dropped"
                } else {
                    "the program isn't reading its input: input dropped"
                };
                let _ = events.send(Event::Error(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    reason,
                )));
                false
            }
            // The writer thread ended (the program side closed): nothing can be written.
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Mouse reports and scroll events: dropped quietly when the program isn't keeping up
    /// (they're lossy by nature).
    fn send_droppable(&self, bytes: &[u8]) {
        if !bytes.is_empty() {
            let _ = self.try_queue(bytes);
        }
    }
}

impl Writer {
    /// Stops writing: input still queued is dropped, and the thread ends.
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Writes all of `chunk` to the non-blocking `file`, waiting for room as needed. Returns false
/// (the writer should stop) once `stopped` is set or writing fails (reported in `events`).
fn write_chunk(
    file: &mut File,
    chunk: &[u8],
    stopped: &AtomicBool,
    events: &Sender<Event>,
) -> bool {
    let mut rest = chunk;
    while !rest.is_empty() {
        if stopped.load(Ordering::SeqCst) {
            return false;
        }
        let problem = match file.write(rest) {
            Ok(0) => io::Error::from(io::ErrorKind::WriteZero),
            Ok(written) => {
                rest = &rest[written..];
                continue;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                match conch_pty::wait_writable(file, WRITE_WAIT) {
                    Ok(_) => continue,
                    Err(err) => err,
                }
            }
            Err(err) => err,
        };
        let _ = events.send(Event::Error(problem));
        return false;
    }
    true
}

/// The IO thread's side of the render-state hand-off (see [`Session::spawn_with_renderer`]).
struct Renderer {
    sink: FrameSink,
    /// `Some` while the IO thread holds the render state; `None` while the renderer has it.
    state: Option<RenderState>,
    /// The screen changed since the last frame was published.
    needs_update: bool,
    /// When a render hold was first seen active, since the last time none was.
    hold_since: Option<Instant>,
    /// When the last frame was handed to the sink.
    last_published: Option<Instant>,
    /// After a failed update, don't retry before this.
    retry_at: Option<Instant>,
    /// The sink panicked; it isn't called again.
    sink_failed: bool,
    /// Where command blocks go, and what was last sent there.
    block_sink: Option<BlockSink>,
    blocks: Vec<CommandBlock>,
    /// Whether to work them out (`command-blocks`), and what they were last worked out from.
    show_blocks: bool,
    block_layout: Option<Layout>,
}

impl Renderer {
    fn new(sink: FrameSink, terminal: &mut Terminal) -> Self {
        Self {
            sink,
            state: terminal.take_render_state(),
            // The first frame is published as soon as the IO thread starts.
            needs_update: true,
            hold_since: None,
            last_published: None,
            retry_at: None,
            sink_failed: false,
            block_sink: None,
            blocks: Vec::new(),
            show_blocks: true,
            block_layout: None,
        }
    }

    /// The screen changed: publish a frame if possible.
    fn changed(&mut self, terminal: &mut Terminal, commands: &CommandLog, events: &Sender<Event>) {
        self.needs_update = true;
        self.publish_if_due(terminal, commands, events);
    }

    /// Starts an update and hands the state to the sink if the screen changed, the state is
    /// available, no render hold is active (or it has timed out), and no retry is pending.
    fn publish_if_due(
        &mut self,
        terminal: &mut Terminal,
        commands: &CommandLog,
        events: &Sender<Event>,
    ) {
        self.track_hold(terminal);
        if self.state.is_none() {
            // Normally the renderer still has it and this returns `None`. If the renderer dropped
            // it instead of giving it back, the terminal hands out a new one. (That allocation
            // panics only on out-of-memory, like any allocation.)
            self.state = terminal.take_render_state();
        }
        let retry_pending = self.retry_at.is_some_and(|at| Instant::now() < at);
        if self.sink_failed || !self.needs_update || self.held_back() || retry_pending {
            return;
        }
        let Some(state) = self.state.take() else {
            return; // the renderer has it; publishing resumes when it comes back
        };
        match state.begin_update(terminal) {
            Ok(updating) => {
                self.needs_update = false;
                self.retry_at = None;
                self.last_published = Some(Instant::now());
                // Before the frame, so both are drawn together.
                self.publish_blocks(terminal, commands);
                let sink = &mut self.sink;
                // A panicking sink must not take the IO thread (and the session) down with it.
                if panic::catch_unwind(AssertUnwindSafe(|| sink(updating))).is_err() {
                    self.sink_failed = true;
                    let _ = events.send(Event::Error(io::Error::other(
                        "the frame sink panicked; no more frames are published",
                    )));
                }
            }
            Err(err) => {
                self.retry_at = Some(Instant::now() + RETRY_DELAY);
                let _ = events.send(Event::Error(io::Error::other(err.error())));
                self.state = Some(err.into_state());
            }
        }
    }

    /// Sends the command blocks in the viewport (none when turned off) if they changed.
    fn publish_blocks(&mut self, terminal: &Terminal, commands: &CommandLog) {
        let Some(sink) = &mut self.block_sink else {
            return;
        };
        let layout = self.show_blocks.then(|| commands.layout(terminal));
        // Turned off: `None` both times once the empty list has gone.
        if layout == self.block_layout && (layout.is_some() || self.blocks.is_empty()) {
            return;
        }
        self.block_layout = layout;
        let blocks = if layout.is_some() {
            commands.blocks(terminal)
        } else {
            Vec::new()
        };
        if blocks != self.blocks {
            self.blocks.clone_from(&blocks);
            sink(blocks);
        }
    }

    /// The renderer gave a render state back.
    fn returned(
        &mut self,
        state: RenderState,
        terminal: &mut Terminal,
        commands: &CommandLog,
        events: &Sender<Event>,
    ) {
        if !state.is_from(terminal) {
            // Only possible by misusing `RenderStateReturn` across sessions; installing it would
            // make every update fail.
            let _ = events.send(Event::Error(io::Error::other(
                "a render state from another session was given back; ignored",
            )));
            return;
        }
        self.state = Some(state);
        self.publish_if_due(terminal, commands, events);
    }

    /// Updates `hold_since` from the terminal.
    fn track_hold(&mut self, terminal: &Terminal) {
        if terminal.render_hold() {
            self.hold_since.get_or_insert_with(Instant::now);
        } else {
            self.hold_since = None;
        }
    }

    /// When the current hold stops delaying frames: one timeout after the later of its start and
    /// the last frame. So a hold is honoured in full after an idle screen, yet no program can keep
    /// the screen without a frame for longer than the timeout.
    fn hold_end(&self) -> Option<Instant> {
        self.hold_since.map(|since| {
            let from = self.last_published.map_or(since, |last| since.max(last));
            from + RENDER_HOLD_TIMEOUT
        })
    }

    /// A render hold is active and hasn't timed out yet.
    fn held_back(&self) -> bool {
        self.hold_end().is_some_and(|end| Instant::now() < end)
    }

    /// When a frame that's waiting only for time (a render hold to time out, a retry) is due.
    fn deadline(&self) -> Option<Instant> {
        if self.sink_failed || !self.needs_update || self.state.is_none() {
            return None;
        }
        match (self.hold_end(), self.retry_at) {
            (Some(hold_end), Some(retry_at)) => Some(hold_end.max(retry_at)),
            (hold_end, retry_at) => hold_end.or(retry_at),
        }
    }
}

/// Marks the screen as changed for the renderer, if there is one.
fn changed(
    renderer: &mut Option<Renderer>,
    terminal: &mut Terminal,
    commands: &CommandLog,
    events: &Sender<Event>,
) {
    if let Some(renderer) = renderer {
        renderer.changed(terminal, commands, events);
    }
}

/// Where the left button's press went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grab {
    None,
    Program,
    Select,
}

/// Where a mouse event goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Program,
    Select,
    Nowhere,
}

/// Programs that track the mouse get it, unless Shift is held at the press (Shift-drag selects
/// in every terminal); otherwise the left button selects text. A left drag and release follow
/// their press.
fn route_mouse(terminal: &Terminal, grab: &mut Grab, event: &MouseEvent) -> Route {
    let program = terminal.mouse_tracking();
    let left = event.button == Some(MouseButton::Left);
    match (event.action, left) {
        (MouseAction::Press, true) => {
            *grab = if program && !event.mods.contains(Mods::SHIFT) {
                Grab::Program
            } else {
                Grab::Select
            };
        }
        (MouseAction::Motion | MouseAction::Release, true) if *grab != Grab::None => {}
        // Other buttons, plain motion, or a left event without its press: the program's, if
        // it tracks the mouse.
        _ => {
            return if program {
                Route::Program
            } else {
                Route::Nowhere
            };
        }
    }
    let route = if *grab == Grab::Program {
        Route::Program
    } else {
        Route::Select
    };
    if event.action == MouseAction::Release {
        *grab = Grab::None;
    }
    route
}

/// Applies a left-button event (already routed to selection) to the selection.
fn select(terminal: &mut Terminal, event: &MouseEvent, geometry: MouseGeometry, started: Instant) {
    match event.action {
        MouseAction::Press => {
            // Nanoseconds since the session started; wraps after centuries.
            let now = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
            terminal.select_press(geometry, event.x, event.y, now);
        }
        MouseAction::Motion => terminal.select_drag(geometry, event.x, event.y),
        MouseAction::Release => terminal.select_release(geometry, event.x, event.y),
    }
}

/// Writes a paste the way the program expects (see [`Session::paste`]).
fn paste(
    terminal: &mut Terminal,
    writer: &Writer,
    text: &str,
    allow_unsafe: bool,
    clipboard: &Clipboard,
    events: &Sender<Event>,
) -> PasteOutcome {
    if text.is_empty() {
        return PasteOutcome::Empty;
    }
    // A program that asked for paste events is told, and reads the clipboard itself: no text
    // is typed into it, so there's nothing to confirm. Not with reads denied: it couldn't.
    if clipboard.access() != ClipboardAccess::Deny && terminal.paste_event() {
        // Before the program can answer the event with its read.
        clipboard.pasted(text.to_owned());
        return if writer.send(&terminal.take_replies(), events) {
            PasteOutcome::Pasted
        } else {
            PasteOutcome::Failed
        };
    }
    let bracketed = terminal.dec_mode(2004);
    // Inside a bracketed paste, line breaks are safe and the end marker can't be injected (the
    // encoder strips ESC); outside one, each line break runs a command.
    if !bracketed && !allow_unsafe && !paste_is_safe(text) {
        return PasteOutcome::NeedsConfirmation;
    }
    match encode_paste(text, bracketed) {
        Ok(bytes) if writer.send(&bytes, events) => PasteOutcome::Pasted,
        _ => PasteOutcome::Failed,
    }
}

/// Typing returns the view to the live screen, as in every terminal, and clears the selection
/// (as in Ghostty).
fn scroll_to_bottom(
    terminal: &mut Terminal,
    renderer: &mut Option<Renderer>,
    commands: &CommandLog,
    events: &Sender<Event>,
) {
    let bar = terminal.scrollbar();
    let scrolled = bar.offset + bar.len < bar.total;
    if scrolled {
        terminal.scroll_viewport(ScrollTo::Bottom);
    }
    let selected = terminal.has_selection();
    if selected {
        terminal.clear_selection();
    }
    if scrolled || selected {
        changed(renderer, terminal, commands, events);
    }
}

/// At most this many wheel events or arrow keys for one scroll event, however fast the flick.
const MAX_SCROLL_LINES: u32 = 100;

/// Where a scroll went.
#[derive(Debug, Clone, Copy)]
enum Scrolled {
    /// Wheel events or arrow keys for the program (in the output buffer).
    ToProgram,
    /// The viewport should move this many rows.
    Viewport(isize),
}

/// Decides where scrolling goes: wheel events for a program tracking the mouse, Up/Down arrows
/// on the alternate screen with alternate scroll (mode 1007), otherwise the scrollback.
fn route_scroll(
    terminal: &Terminal,
    keys: &mut KeyEncoder,
    mouse: &mut MouseEncoder,
    event: ScrollEvent,
    geometry: MouseGeometry,
    out: &mut Vec<u8>,
) -> Scrolled {
    let count = event.lines.unsigned_abs().min(MAX_SCROLL_LINES);
    let up = event.lines < 0;
    // Momentum moves the scrollback, but never reaches programs.
    let count = if event.momentum { 0 } else { count };
    if terminal.mouse_tracking() {
        let wheel = MouseEvent {
            action: MouseAction::Press,
            button: Some(if up {
                MouseButton::WheelUp
            } else {
                MouseButton::WheelDown
            }),
            mods: event.mods,
            x: event.x,
            y: event.y,
        };
        for _ in 0..count {
            mouse.encode(terminal, geometry, &wheel, out);
        }
        Scrolled::ToProgram
    } else if terminal.alternate_screen() && terminal.dec_mode(1007) {
        // macOS virtual key codes for Up and Down (Carbon kVK_UpArrow / kVK_DownArrow).
        let arrow = KeyEvent {
            action: KeyAction::Press,
            key: Key::from_macos_keycode(if up { 0x7E } else { 0x7D }),
            mods: Mods::NONE,
            consumed_mods: Mods::NONE,
            text: String::new(),
            unshifted: None,
            composing: false,
        };
        for _ in 0..count {
            keys.encode(terminal, &arrow, out);
        }
        Scrolled::ToProgram
    } else {
        // No further than the scrollback reaches, however large the request.
        let total = isize::try_from(terminal.scrollbar().total).unwrap_or(isize::MAX);
        let rows = isize::try_from(event.lines)
            .unwrap_or(0)
            .clamp(-total, total);
        Scrolled::Viewport(rows)
    }
}

/// Carries out a routed scroll: bytes for the program, or a viewport move (and a new frame).
fn apply_scroll(
    target: Scrolled,
    bytes: &[u8],
    terminal: &mut Terminal,
    writer: &Writer,
    renderer: &mut Option<Renderer>,
    commands: &CommandLog,
    events: &Sender<Event>,
) {
    match target {
        Scrolled::ToProgram => writer.send_droppable(bytes),
        Scrolled::Viewport(rows) => {
            terminal.scroll_viewport(ScrollTo::Delta(rows));
            changed(renderer, terminal, commands, events);
        }
    }
}

/// What the IO thread keeps current for the `Session` to read without waiting.
struct Shared {
    selected: Arc<AtomicBool>,
    mouse_tracking: Arc<AtomicBool>,
    has_commands: Arc<AtomicBool>,
    at_prompt: Arc<AtomicBool>,
    kitty_flags: Arc<AtomicU8>,
    alternate_screen: Arc<AtomicBool>,
    title: Arc<Mutex<Option<String>>>,
    pwd: Arc<Mutex<Option<String>>>,
    search: Arc<Mutex<SearchState>>,
    marks: Arc<Mutex<SearchMarks>>,
    position: Arc<Mutex<Scrollbar>>,
    notices: Arc<Mutex<Notices>>,
    clipboard: Arc<Clipboard>,
}

/// How long output has to stop before a clear goes ahead although it ends inside an escape
/// sequence. Longer in tests, so a busy machine can't be slower than it with the rest.
const CLEAR_QUIET: Duration = Duration::from_millis(if cfg!(test) { 2000 } else { 50 });

/// Whether scrolling moves the whole screen: no program set margins. libghostty-vt has no getter
/// for them, so it's asked as a program would ask (DECRQSS), and the answer taken back.
fn scrolls_whole_screen(terminal: &mut Terminal) -> bool {
    terminal.write(b"\x1bP$qr\x1b\\");
    let whole = format!("\x1bP1$r1;{}r\x1b\\", terminal.size().rows);
    // 69: left and right margins.
    terminal.take_replies() == whole.as_bytes() && !terminal.dec_mode(69)
}

/// Erases the history, and with `screen` also the rows above the line being typed (the whole
/// prompt, if the shell marked it), as iTerm2 and Terminal.app do: that moves to the top and
/// nothing is sent to the program. On the alternate screen, or with scroll margins set, what's
/// on screen is the program's and stays.
///
/// libghostty-vt has no call for this, so the terminal (not the program) is fed the escape
/// sequences, between two chunks of output.
fn clear(terminal: &mut Terminal, commands: &mut CommandLog, screen: bool) {
    terminal.clear_selection();
    if terminal.alternate_screen() {
        // Each screen erases only its own history: switch to the primary one (mode 47 keeps
        // both screens' contents) and back.
        terminal.write(b"\x1b[?47l\x1b[3J\x1b[?47h");
    } else {
        if screen && scrolls_whole_screen(terminal) {
            let cursor = terminal.cursor().y;
            let above = commands
                .prompt_row(terminal)
                .filter(|_| terminal.cursor_at_prompt())
                .map_or(cursor, |prompt| prompt.min(cursor));
            // A count of 0 would mean 1.
            if above > 0 {
                // Scrolls the rows above into the history, and the cursor up with the rest.
                terminal.write(format!("\x1b[{above}S\x1b[{above}A").as_bytes());
            }
        }
        terminal.write(b"\x1b[3J");
    }
    commands.drop_cleared(terminal);
}

/// Moves the view as a key or menu asked.
fn scroll_view(terminal: &mut Terminal, scroll: ViewScroll) {
    let page = isize::try_from(terminal.size().rows.saturating_sub(1).max(1)).unwrap_or(1);
    // No further than the history reaches, however large the request.
    let total = isize::try_from(terminal.scrollbar().total).unwrap_or(isize::MAX);
    let rows = |by: i32, each: isize| {
        let by = isize::try_from(by).unwrap_or(0);
        ScrollTo::Delta(by.saturating_mul(each).clamp(-total, total))
    };
    terminal.scroll_viewport(match scroll {
        ViewScroll::Top => ScrollTo::Top,
        ViewScroll::Bottom => ScrollTo::Bottom,
        ViewScroll::Lines(by) => rows(by, 1),
        ViewScroll::Pages(by) => rows(by, page),
        ViewScroll::Row(row) => {
            let offset = terminal.scrollbar().offset;
            let delta = i128::from(row) - i128::from(offset);
            let delta = isize::try_from(delta).unwrap_or(0).clamp(-total, total);
            ScrollTo::Delta(delta)
        }
    });
}

/// Moves what the last output finished or asked to notify into the queues the app takes from.
fn collect_notices(terminal: &mut Terminal, commands: &mut CommandLog, shared: &Shared) {
    if let Some(text) = terminal.take_clipboard_write() {
        shared.clipboard.wrote(text);
    }
    let finished = commands.take_finished();
    let notifications = terminal.take_notifications();
    if finished.is_empty() && notifications.is_empty() {
        return;
    }
    let mut notices = shared
        .notices
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for command in finished {
        notices.finished(command);
    }
    for notification in notifications {
        notices.notify(notification, Instant::now());
    }
}

/// Publishes a search's state and highlights if they changed.
fn publish_search(
    finder: &mut Finder,
    terminal: &mut Terminal,
    shared: &Shared,
    sink: Option<&mut HighlightSink>,
) {
    if let Some(state) = finder.changed_state(terminal) {
        *shared.search.lock().unwrap_or_else(PoisonError::into_inner) = state;
    }
    if let Some(sink) = sink
        && let Some(matches) = finder.changed_highlights(terminal)
    {
        sink(matches);
    }
    if let Some(marks) = finder.changed_marks(terminal) {
        *shared.marks.lock().unwrap_or_else(PoisonError::into_inner) = marks;
    }
}

/// Bracketed paste and the kitty protocol's paste events.
const PASTE_MODES: [u16; 2] = [2004, 5522];

/// IO thread: the only code that touches the `Terminal` and the `Pty`.
#[allow(
    clippy::too_many_lines,
    reason = "one message dispatch loop with a short arm per message"
)]
fn io_loop(
    mut terminal: Terminal,
    mut pty: Pty,
    writer: &Writer,
    mut renderer: Option<Renderer>,
    inbox: &Receiver<Message>,
    events: &Sender<Event>,
    shared: &Shared,
) {
    // Sending an event fails only if the `Session` (and its receiver) is gone, in which case
    // nobody is listening and the Shutdown message is on its way, so those errors are ignored.
    let mut keys = KeyEncoder::new();
    let mut mouse = MouseEncoder::new();
    let mut last_focus: Option<bool> = None;
    // Who's in front, to reset what a program left on once the shell is back (see Output).
    let foreground = pty.foreground_probe().ok();
    let mut shell_was_in_front = true;
    // Which paste modes were already on (the shell's own) when a program took the front.
    let mut modes_before_program = [false; PASTE_MODES.len()];
    // The config settings applied so far (see `Message::Configure`).
    let mut applied: Option<TerminalSettings> = None;
    // Where the left button's press went, so its drags and release follow it whatever Shift or
    // the program's mouse mode do meanwhile.
    let mut grab = Grab::None;
    // The commands the shell ran.
    let mut commands = CommandLog::default();
    // Where the output so far stops, and a clear waiting for it to finish a sequence (with
    // `true` for the screen too, and when it goes ahead regardless).
    let mut tail = Tail::default();
    let mut clear_due: Option<(bool, Instant)> = None;
    // The clock for telling double and triple clicks apart.
    let started = Instant::now();
    let mut key_bytes = Vec::new();
    // The open search (find bar) and where its highlights go.
    let mut finder: Option<Finder> = None;
    let mut highlight_sink: Option<HighlightSink> = None;
    if let Some(renderer) = renderer.as_mut() {
        renderer.publish_if_due(&mut terminal, &commands, events); // the first frame
    }
    loop {
        if let Some((screen, by)) = clear_due
            && (tail == Tail::Clean || Instant::now() >= by)
        {
            clear_due = None;
            // The program's own answers go out first: the clear asks the terminal a question of
            // its own and takes that answer back.
            send_replies(&mut terminal, writer, events);
            clear(&mut terminal, &mut commands, screen);
            if let Some(finder) = finder.as_mut() {
                finder.mark_dirty();
            }
            changed(&mut renderer, &mut terminal, &commands, events);
        }
        shared
            .selected
            .store(terminal.has_selection(), Ordering::Relaxed);
        shared
            .mouse_tracking
            .store(terminal.mouse_tracking(), Ordering::Relaxed);
        shared
            .has_commands
            .store(commands.has_command(&terminal), Ordering::Relaxed);
        shared
            .at_prompt
            .store(terminal.cursor_at_prompt(), Ordering::Relaxed);
        shared
            .kitty_flags
            .store(terminal.kitty_keyboard_flags(), Ordering::Relaxed);
        shared
            .alternate_screen
            .store(terminal.alternate_screen(), Ordering::Relaxed);
        let title = terminal.title();
        let mut shared_title = shared.title.lock().unwrap_or_else(PoisonError::into_inner);
        if *shared_title != title {
            *shared_title = title;
        }
        drop(shared_title);
        let pwd = terminal.pwd();
        let mut shared_pwd = shared.pwd.lock().unwrap_or_else(PoisonError::into_inner);
        if *shared_pwd != pwd {
            *shared_pwd = pwd;
        }
        drop(shared_pwd);
        if let Some(finder) = finder.as_mut() {
            finder.work(&mut terminal);
            publish_search(finder, &mut terminal, shared, highlight_sink.as_mut());
        }
        *shared
            .position
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = terminal.scrollbar();
        // Normally wait for the next message; while a frame waits only for time (a render hold to
        // time out, a retry) or a search has work left, wake up then.
        let deadline = [
            renderer.as_ref().and_then(Renderer::deadline),
            finder
                .as_ref()
                .and_then(|finder| finder.deadline(&mut terminal)),
            clear_due.map(|(_, by)| by),
        ]
        .into_iter()
        .flatten()
        .min();
        let message = match deadline {
            Some(deadline) => {
                match inbox.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Timeout) => {
                        if let Some(renderer) = renderer.as_mut() {
                            renderer.publish_if_due(&mut terminal, &commands, events);
                        }
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match inbox.recv() {
                Ok(message) => message,
                Err(_) => break,
            },
        };
        // Anything that can change what's on screen: the search reads the terminal again.
        let changes_screen = !matches!(
            message,
            Message::RenderStateReturned(_)
                | Message::Scrollbar(_)
                | Message::SelectionText(_)
                | Message::ReadCommands(_)
                | Message::ScreenText(_)
                | Message::Focus(_)
                | Message::HighlightSink(_)
                | Message::BlockSink(_)
                | Message::Find(..)
                | Message::FindNext
                | Message::FindPrevious
                | Message::EndFind
        );
        if changes_screen && let Some(finder) = finder.as_mut() {
            finder.mark_dirty();
        }
        match message {
            Message::Output(bytes) => {
                // A program that turned a paste mode on and ended without turning it off (it
                // crashed, say) would leave pastes wrapped in markers, or sent as paste events,
                // that the shell may not expect. Once the shell is back in front, before its
                // output (whose prompt turns it on again if the shell uses it), it's turned
                // off: only if it was off when the program took the front (a shell such as zsh
                // keeps bracketed paste on while a key binding runs a program).
                let shell_in_front = foreground
                    .as_ref()
                    .is_none_or(ForegroundProbe::shell_in_front);
                if !shell_in_front && shell_was_in_front {
                    modes_before_program = PASTE_MODES.map(|mode| terminal.dec_mode(mode));
                }
                if shell_in_front && !shell_was_in_front {
                    for (mode, before) in PASTE_MODES.into_iter().zip(modes_before_program) {
                        if !before && terminal.dec_mode(mode) {
                            terminal.write(format!("\x1b[?{mode}l").as_bytes());
                        }
                    }
                }
                shell_was_in_front = shell_in_front;
                commands.write(&mut terminal, &bytes);
                tail = tail.after(&bytes);
                if let Some((_, by)) = &mut clear_due {
                    *by = Instant::now() + CLEAR_QUIET;
                }
                collect_notices(&mut terminal, &mut commands, shared);
                send_replies(&mut terminal, writer, events);
                changed(&mut renderer, &mut terminal, &commands, events);
                let _ = events.send(Event::Output);
            }
            Message::OutputClosed => {
                let event = match pty.wait() {
                    Ok(status) => Event::Exited(status),
                    Err(err) => Event::Error(err),
                };
                let _ = events.send(event);
            }
            Message::ReadFailed(err) => {
                let _ = events.send(Event::Error(err));
            }
            Message::Input(bytes) => {
                if !bytes.is_empty() {
                    scroll_to_bottom(&mut terminal, &mut renderer, &commands, events);
                }
                let _ = writer.send(&bytes, events);
            }
            Message::Key(event) => {
                key_bytes.clear();
                keys.encode(&terminal, &event, &mut key_bytes);
                // Only keys that send something return to the live screen (not releases,
                // shortcuts the program never sees, or modifiers alone, even when a program
                // asked the kitty protocol for them).
                if !key_bytes.is_empty() && !event.key.is_modifier() {
                    scroll_to_bottom(&mut terminal, &mut renderer, &commands, events);
                }
                let _ = writer.send(&key_bytes, events);
            }
            Message::OptionAsAlt(option_as_alt) => keys.set_option_as_alt(option_as_alt),
            Message::Mouse(event, geometry) => match route_mouse(&terminal, &mut grab, &event) {
                Route::Program => {
                    // A click for the program ends any selection (so releasing it doesn't copy
                    // an old one again).
                    if event.action == MouseAction::Press && terminal.has_selection() {
                        terminal.clear_selection();
                        changed(&mut renderer, &mut terminal, &commands, events);
                    }
                    key_bytes.clear();
                    mouse.encode(&terminal, geometry, &event, &mut key_bytes);
                    writer.send_droppable(&key_bytes);
                }
                Route::Select => {
                    select(&mut terminal, &event, geometry, started);
                    changed(&mut renderer, &mut terminal, &commands, events);
                }
                Route::Nowhere => {}
            },
            Message::SelectAll => {
                terminal.select_all();
                changed(&mut renderer, &mut terminal, &commands, events);
            }
            // Done at the top of the loop.
            Message::Clear(screen) => {
                let screen = screen || clear_due.is_some_and(|(screen, _)| screen);
                clear_due = Some((screen, Instant::now() + CLEAR_QUIET));
            }
            Message::ScrollView(scroll) => {
                scroll_view(&mut terminal, scroll);
                changed(&mut renderer, &mut terminal, &commands, events);
            }
            Message::JumpToPrompt(by) => {
                terminal.scroll_viewport(ScrollTo::Prompt(by));
                changed(&mut renderer, &mut terminal, &commands, events);
            }
            Message::SelectOutput(which) => {
                if commands.select_output(&mut terminal, which) {
                    changed(&mut renderer, &mut terminal, &commands, events);
                }
            }
            Message::ReadCommands(ask) => ask(&commands, &terminal),
            Message::Autoscroll(lines, event, geometry) => {
                if grab == Grab::Select && lines != 0 {
                    let rows = isize::try_from(lines).unwrap_or(0);
                    terminal.scroll_viewport(ScrollTo::Delta(rows));
                    terminal.select_drag(geometry, event.x, event.y);
                    changed(&mut renderer, &mut terminal, &commands, events);
                }
            }
            Message::ScrollSideways(event, geometry) => {
                if terminal.mouse_tracking() && !event.momentum {
                    let wheel = MouseEvent {
                        action: MouseAction::Press,
                        button: Some(if event.lines < 0 {
                            MouseButton::WheelLeft
                        } else {
                            MouseButton::WheelRight
                        }),
                        mods: event.mods,
                        x: event.x,
                        y: event.y,
                    };
                    key_bytes.clear();
                    for _ in 0..event.lines.unsigned_abs().min(MAX_SCROLL_LINES) {
                        mouse.encode(&terminal, geometry, &wheel, &mut key_bytes);
                    }
                    writer.send_droppable(&key_bytes);
                }
            }
            Message::ResetMouse => {
                mouse.reset_buttons();
                terminal.select_reset();
                grab = Grab::None;
            }
            Message::Configure(settings) => {
                let settings = *settings;
                // Only what changed: re-applying the default cursor would undo a program's
                // cursor-blink choice, and re-applying scrollback is pointless.
                let before = applied.replace(settings);
                if before.is_none_or(|b| b.scrollback_lines != settings.scrollback_lines) {
                    terminal.set_scrollback_lines(settings.scrollback_lines);
                    // A lower limit drops history at once: a scrolled-up view must redraw.
                    changed(&mut renderer, &mut terminal, &commands, events);
                }
                let cursor = (settings.cursor_style, settings.cursor_blink);
                if before.is_none_or(|b| (b.cursor_style, b.cursor_blink) != cursor) {
                    terminal.set_default_cursor(settings.cursor_style, settings.cursor_blink);
                    changed(&mut renderer, &mut terminal, &commands, events);
                }
                keys.set_option_as_alt(settings.option_as_alt);
                terminal.set_clipboard_write(settings.clipboard_write);
                shared.clipboard.set_access(settings.clipboard_read);
                if let Some(renderer) = renderer.as_mut()
                    && renderer.show_blocks != settings.command_blocks
                {
                    renderer.show_blocks = settings.command_blocks;
                    renderer.changed(&mut terminal, &commands, events);
                }
                if before.is_none_or(|b| b.colors != settings.colors) {
                    terminal.set_colors(&settings.colors);
                    changed(&mut renderer, &mut terminal, &commands, events);
                }
            }
            Message::SelectionText(reply) => {
                // The requester may have given up waiting; then the answer is simply dropped.
                let _ = reply.send(terminal.selection_text().ok().flatten());
            }
            Message::Paste(text, allow_unsafe, claimed, reply) => {
                if claimed.swap(true, Ordering::SeqCst) {
                    continue;
                }
                let reads = &shared.clipboard;
                let outcome = paste(&mut terminal, writer, &text, allow_unsafe, reads, events);
                if outcome == PasteOutcome::Pasted {
                    scroll_to_bottom(&mut terminal, &mut renderer, &commands, events);
                }
                // The requester may have given up waiting; then the answer is simply dropped.
                let _ = reply.send(outcome);
            }
            Message::Focus(focused) => {
                // Programs that asked hear about changes only, not repeats.
                if last_focus != Some(focused) {
                    last_focus = Some(focused);
                    if terminal.dec_mode(1004) {
                        let _ = writer.send(&encode_focus(focused), events);
                    }
                }
            }
            Message::Scroll(event, geometry) => {
                key_bytes.clear();
                let target = route_scroll(
                    &terminal,
                    &mut keys,
                    &mut mouse,
                    event,
                    geometry,
                    &mut key_bytes,
                );
                apply_scroll(
                    target,
                    &key_bytes,
                    &mut terminal,
                    writer,
                    &mut renderer,
                    &commands,
                    events,
                );
            }
            Message::Scrollbar(reply) => {
                let _ = reply.send(terminal.scrollbar());
            }
            Message::Resize(size) => {
                // `Session::resize` already rejected zero sizes, the only documented failure.
                if let Err(err) = terminal.resize(size, CELL_WIDTH_PX, CELL_HEIGHT_PX) {
                    let _ = events.send(Event::Error(io::Error::other(err)));
                }
                // A program that asked for size reports (mode 2048) gets one on resize.
                send_replies(&mut terminal, writer, events);
                if let Err(err) = pty.resize(window_size(size)) {
                    let _ = events.send(Event::Error(err));
                }
                changed(&mut renderer, &mut terminal, &commands, events);
            }
            Message::HighlightSink(sink) => {
                highlight_sink = Some(sink);
            }
            Message::BlockSink(sink) => {
                if let Some(renderer) = renderer.as_mut() {
                    renderer.block_sink = Some(sink);
                    renderer.blocks = Vec::new();
                    renderer.block_layout = None;
                    // Anything already marked shows right away.
                    renderer.changed(&mut terminal, &commands, events);
                }
            }
            Message::Find(text, regex) => {
                if finder.is_none() {
                    let marks = shared.marks.lock().unwrap_or_else(PoisonError::into_inner);
                    let generation = marks.generation;
                    drop(marks);
                    // Fails only on out-of-memory: then there's no search.
                    finder = Finder::new(&mut terminal, generation).ok();
                }
                if let Some(finder) = finder.as_mut() {
                    finder.find(&mut terminal, &text, regex);
                }
            }
            Message::FindNext | Message::FindPrevious => {
                if let Some(finder) = finder.as_mut() {
                    if matches!(message, Message::FindNext) {
                        finder.next(&mut terminal);
                    } else {
                        finder.previous(&mut terminal);
                    }
                    // It may have scrolled to the match: the highlights go before that frame.
                    publish_search(finder, &mut terminal, shared, highlight_sink.as_mut());
                    changed(&mut renderer, &mut terminal, &commands, events);
                }
            }
            Message::EndFind => {
                finder = None;
                terminal.end_search();
                *shared.search.lock().unwrap_or_else(PoisonError::into_inner) =
                    SearchState::default();
                let mut marks = shared.marks.lock().unwrap_or_else(PoisonError::into_inner);
                *marks = SearchMarks {
                    generation: marks.generation + 1,
                    ..SearchMarks::default()
                };
                drop(marks);
                if let Some(sink) = highlight_sink.as_mut() {
                    sink(Vec::new());
                }
            }
            Message::ScreenText(reply) => {
                // The requester may have given up waiting; then the answer is simply dropped.
                let _ = reply.send(terminal.screen_text());
            }
            Message::RenderStateReturned(state) => {
                if let Some(renderer) = renderer.as_mut() {
                    renderer.returned(state, &mut terminal, &commands, events);
                }
            }
            Message::Shutdown => break,
        }
    }
    // Nothing more is written to the program, even input still queued, before it's ended.
    writer.stop();
    // Dropping `pty` here kills the program if it's still running and reaps it; dropping
    // `terminal` frees the libghostty-vt terminal. A render state still held by the renderer
    // stays valid on its own (it's a copy).
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const SIZE: GridSize = GridSize { cols: 80, rows: 24 };
    const TIMEOUT: Duration = Duration::from_secs(10);

    fn sh(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    /// Waits for the `Exited` event, skipping `Output` events. Panics on errors or timeout.
    fn wait_for_exit(session: &Session) -> ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match session.events().recv_timeout(left) {
                Ok(Event::Output) => {}
                Ok(Event::Exited(status)) => return status,
                Ok(Event::Error(err)) => panic!("session error: {err}"),
                Err(err) => panic!("no exit within {TIMEOUT:?}: {err}"),
            }
        }
    }

    #[test]
    fn program_output_ends_up_on_the_screen() {
        let session = Session::spawn(sh("echo hello; echo world"), SIZE).expect("spawn");
        assert!(wait_for_exit(&session).success());
        assert_eq!(session.screen_text().expect("text"), "hello\nworld");
    }

    #[test]
    fn escape_sequences_are_interpreted() {
        let session =
            Session::spawn(sh(r"printf '\033[1;31mred\033[0m plain'"), SIZE).expect("spawn");
        wait_for_exit(&session);
        assert_eq!(session.screen_text().expect("text"), "red plain");
    }

    #[test]
    fn exit_status_is_reported() {
        let session = Session::spawn(sh("exit 7"), SIZE).expect("spawn");
        assert_eq!(wait_for_exit(&session).code(), Some(7));
    }

    #[test]
    fn input_reaches_the_program() {
        let session = Session::spawn(sh(r#"read line; echo "got:$line""#), SIZE).expect("spawn");
        session.write_input("abc\n").expect("input");
        wait_for_exit(&session);
        let text = session.screen_text().expect("text");
        assert!(text.contains("got:abc"), "{text:?}");
    }

    #[test]
    fn resize_reaches_the_program_and_the_terminal() {
        let session = Session::spawn(sh("read go; stty size"), SIZE).expect("spawn");
        session
            .resize(GridSize {
                cols: 100,
                rows: 30,
            })
            .expect("resize");
        session.write_input("\n").expect("input");
        wait_for_exit(&session);
        let text = session.screen_text().expect("text");
        assert!(text.contains("30 100"), "{text:?}");
    }

    #[test]
    fn zero_size_is_rejected() {
        assert!(matches!(
            Session::spawn(sh("true"), GridSize { cols: 0, rows: 24 }),
            Err(SessionError::Vt(conch_vt::Error::InvalidValue))
        ));
        let session = Session::spawn(sh("read x"), SIZE).expect("spawn");
        assert!(matches!(
            session.resize(GridSize { cols: 80, rows: 0 }),
            Err(SessionError::Vt(conch_vt::Error::InvalidValue))
        ));
    }

    #[test]
    fn missing_program_is_an_io_error() {
        let result = Session::spawn(Command::new("/nonexistent/conch-test-program"), SIZE);
        assert!(
            matches!(&result, Err(SessionError::Io(err)) if err.kind() == io::ErrorKind::NotFound),
            "{result:?}"
        );
    }

    #[test]
    fn screen_text_still_works_after_exit() {
        let session = Session::spawn(sh("echo done"), SIZE).expect("spawn");
        wait_for_exit(&session);
        assert_eq!(session.screen_text().expect("first"), "done");
        assert_eq!(session.screen_text().expect("second"), "done");
    }

    #[test]
    fn dropping_a_running_session_stops_it_quickly() {
        let session = Session::spawn(sh("sleep 30"), SIZE).expect("spawn");
        let start = Instant::now();
        drop(session);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "drop took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn lots_of_output_is_all_processed() {
        // 2,000 lines is far more than one read. After the last line's newline the cursor sits on
        // an empty bottom row, so the 24-row screen shows the last 23 lines: 1978 to 2000.
        let session = Session::spawn(
            sh("i=1; while [ $i -le 2000 ]; do echo line $i; i=$((i+1)); done"),
            SIZE,
        )
        .expect("spawn");
        wait_for_exit(&session);
        let text = session.screen_text().expect("text");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 23);
        assert_eq!(lines.first(), Some(&"line 1978"));
        assert_eq!(lines.last(), Some(&"line 2000"));
    }

    #[test]
    fn programs_get_answers_to_their_queries() {
        // The program asks for the cursor position (ESC[6n) and reads the 6-byte answer
        // (ESC[1;1R) from its input, with echo off so the answer isn't drawn on screen.
        let script = r#"stty -echo -icanon min 1
printf '\033[6n'
reply=$(dd bs=1 count=6 2>/dev/null)
stty sane
echo "got:${reply#?}""#;
        let session = Session::spawn(sh(script), SIZE).expect("spawn");
        assert!(wait_for_exit(&session).success());
        assert_eq!(session.screen_text().expect("text"), "got:[1;1R");
    }
}

#[cfg(test)]
mod handoff_tests {
    use std::process::Command;
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
    use std::time::{Duration, Instant};

    use conch_vt::{Dirty, GridSize, RenderState, UpdatingRenderState};

    use super::{Event, RenderStateReturn, Session};

    const SIZE: GridSize = GridSize { cols: 80, rows: 24 };
    const WAIT: Duration = Duration::from_secs(10);

    fn sh(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    /// A session whose frames arrive on a channel, like a render thread would get them.
    fn session_with_renderer(
        command: Command,
    ) -> (Session, RenderStateReturn, Receiver<UpdatingRenderState>) {
        let (frames_tx, frames) = mpsc::channel();
        let (session, give_back) = Session::spawn_with_renderer(
            command,
            SIZE,
            Box::new(move |updating| {
                let _ = frames_tx.send(updating);
            }),
        )
        .expect("spawn");
        (session, give_back, frames)
    }

    /// Finishes an update and returns the state plus its visible text (rows joined by `\n`).
    fn finish(updating: UpdatingRenderState) -> (RenderState, String) {
        let mut state = updating.end_update();
        let mut text = String::new();
        let mut buf = Vec::new();
        let mut rows = state.rows();
        while let Some(mut row) = rows.next() {
            let mut cells = row.cells();
            while let Some(cell) = cells.next() {
                cell.codepoints(&mut buf);
                text.extend(buf.iter().filter_map(|&cp| char::from_u32(cp)));
            }
            text.push('\n');
        }
        (state, text)
    }

    fn wait_for_exit(session: &Session) {
        let deadline = Instant::now() + WAIT;
        loop {
            match session
                .events()
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Event::Exited(_)) => return,
                Ok(_) => {}
                Err(err) => panic!("no exit: {err}"),
            }
        }
    }

    /// Acts as a renderer: takes frames, hands each back at once, until `done` says stop.
    fn render_until(
        frames: &Receiver<UpdatingRenderState>,
        give_back: &RenderStateReturn,
        mut done: impl FnMut(&str) -> bool,
    ) -> Vec<String> {
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        loop {
            let updating = frames
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("a frame before the deadline");
            let (state, text) = finish(updating);
            give_back.give_back(state);
            let stop = done(&text);
            seen.push(text);
            if stop {
                return seen;
            }
        }
    }

    #[test]
    fn program_output_arrives_as_frames() {
        let (_session, give_back, frames) = session_with_renderer(sh("echo hello"));
        render_until(&frames, &give_back, |text| text.contains("hello"));
    }

    #[test]
    fn no_frames_while_nothing_changes() {
        let (_session, give_back, frames) = session_with_renderer(sh("echo ready; read x"));
        render_until(&frames, &give_back, |text| text.contains("ready"));
        // Idle: the shell waits for input, so no new frame (and no busy loop).
        assert!(matches!(
            frames.recv_timeout(Duration::from_millis(300)),
            Err(RecvTimeoutError::Timeout)
        ));
    }

    #[test]
    fn output_while_the_renderer_holds_the_state_coalesces_into_one_frame() {
        let script = "i=1; while [ $i -le 2000 ]; do echo line $i; i=$((i+1)); done";
        let (session, give_back, frames) = session_with_renderer(sh(script));
        // Take the first frame but don't give it back until all output has been processed.
        let first = frames.recv_timeout(WAIT).expect("first frame");
        wait_for_exit(&session);
        let (state, _) = finish(first);
        give_back.give_back(state);
        // Exactly one more frame, already showing the end.
        let (state, text) = finish(frames.recv_timeout(WAIT).expect("catch-up frame"));
        assert!(text.contains("line 2000"), "{text}");
        give_back.give_back(state);
        assert!(matches!(
            frames.recv_timeout(Duration::from_millis(300)),
            Err(RecvTimeoutError::Timeout)
        ));
    }

    #[test]
    fn synchronized_output_hides_half_drawn_frames() {
        let script = r"printf '\033[?2026h'; printf hidden; sleep 0.3; printf ' shown'; printf '\033[?2026l'";
        let (_session, give_back, frames) = session_with_renderer(sh(script));
        let seen = render_until(&frames, &give_back, |text| text.contains("shown"));
        for text in &seen {
            assert!(
                !text.contains("hidden") || text.contains("shown"),
                "a frame showed the half-drawn update: {text:?}"
            );
        }
    }

    #[test]
    fn a_hold_that_never_ends_times_out() {
        let script = r"printf '\033[?2026h'; printf stuck; sleep 5";
        let (_session, give_back, frames) = session_with_renderer(sh(script));
        let start = Instant::now();
        render_until(&frames, &give_back, |text| text.contains("stuck"));
        let waited = start.elapsed();
        assert!(
            waited >= Duration::from_millis(800),
            "hold not respected: {waited:?}"
        );
        assert!(
            waited < Duration::from_secs(4),
            "hold timeout too slow: {waited:?}"
        );
    }

    #[test]
    fn resize_publishes_a_full_frame_at_the_new_size() {
        let (session, give_back, frames) = session_with_renderer(sh("echo ready; read x"));
        render_until(&frames, &give_back, |text| text.contains("ready"));
        let bigger = GridSize {
            cols: 100,
            rows: 30,
        };
        session.resize(bigger).expect("resize");
        let state = frames
            .recv_timeout(WAIT)
            .expect("frame after resize")
            .end_update();
        assert_eq!(state.dirty(), Dirty::Full);
        assert_eq!(state.size(), bigger);
    }

    #[test]
    fn a_silent_program_still_gets_a_first_frame() {
        let (_session, _give_back, frames) = session_with_renderer(sh("read x"));
        let state = frames.recv_timeout(WAIT).expect("first frame").end_update();
        assert_eq!(state.dirty(), Dirty::Full);
    }

    #[test]
    fn a_resize_ends_a_hold_at_once() {
        // One printf: the hold and the text arrive together, so the hold is surely active.
        let script = r"printf '\033[?2026hheld'; sleep 5";
        let (session, give_back, frames) = session_with_renderer(sh(script));
        // Wait until the output (and so the hold) has been processed.
        while !matches!(
            session.events().recv_timeout(WAIT).expect("output"),
            Event::Output
        ) {}
        let start = Instant::now();
        session
            .resize(GridSize {
                cols: 100,
                rows: 30,
            })
            .expect("resize");
        render_until(&frames, &give_back, |text| text.contains("held"));
        assert!(
            start.elapsed() < Duration::from_millis(800),
            "resize didn't end the hold: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn dropping_the_session_while_the_renderer_holds_the_state_is_fine() {
        let (session, give_back, frames) = session_with_renderer(sh("echo hi; sleep 30"));
        let held = frames.recv_timeout(WAIT).expect("first frame");
        let start = Instant::now();
        drop(session);
        assert!(start.elapsed() < Duration::from_secs(5));
        // Giving the state back after the session is gone is harmless.
        let (state, _) = finish(held);
        give_back.give_back(state);
    }
}

#[cfg(test)]
mod renderer_tests {
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use conch_vt::{GridSize, Terminal};

    use super::{Event, FrameSink, RENDER_HOLD_TIMEOUT, RETRY_DELAY, Renderer, Session};
    use crate::commands::CommandLog;

    /// A sink that counts frames and drops each state (like a renderer that has gone away).
    fn dropping_sink() -> (FrameSink, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let sink: FrameSink = Box::new(move |updating| {
            counter.fetch_add(1, Ordering::SeqCst);
            drop(updating);
        });
        (sink, count)
    }

    fn long_ago() -> Instant {
        Instant::now()
            .checked_sub(RENDER_HOLD_TIMEOUT * 2)
            .expect("clock far enough from its start")
    }

    #[test]
    fn a_failed_update_backs_off_instead_of_spinning() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        let mut other = Terminal::new(10, 3).expect("terminal");
        let (sink, frames) = dropping_sink();
        // A render state from another terminal: every update fails.
        let mut renderer = Renderer::new(sink, &mut other);
        let (events, received) = mpsc::channel();
        renderer.publish_if_due(&mut terminal, &CommandLog::default(), &events);
        assert!(matches!(received.try_recv(), Ok(Event::Error(_))));
        renderer.publish_if_due(&mut terminal, &CommandLog::default(), &events);
        assert!(received.try_recv().is_err(), "retried at once");
        let wake = renderer.deadline().expect("wakes up later to retry");
        assert!(wake > Instant::now() + RETRY_DELAY / 2);
        assert_eq!(frames.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_hold_after_an_idle_screen_is_honoured_up_to_the_timeout() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        let (sink, frames) = dropping_sink();
        let mut renderer = Renderer::new(sink, &mut terminal);
        let (events, _received) = mpsc::channel();
        renderer.publish_if_due(&mut terminal, &CommandLog::default(), &events); // first frame
        renderer.last_published = Some(long_ago()); // then the screen was idle for a while

        terminal.write(b"\x1b[?2026hA");
        renderer.changed(&mut terminal, &CommandLog::default(), &events);
        assert_eq!(frames.load(Ordering::SeqCst), 1, "a fresh hold is honoured");

        renderer.hold_since = Some(long_ago()); // the hold has now lasted too long
        terminal.write(b"B");
        renderer.changed(&mut terminal, &CommandLog::default(), &events);
        assert_eq!(frames.load(Ordering::SeqCst), 2, "a hold times out");
    }

    #[test]
    fn endless_holds_can_not_freeze_the_screen() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        let (sink, frames) = dropping_sink();
        let mut renderer = Renderer::new(sink, &mut terminal);
        let (events, _received) = mpsc::channel();
        renderer.publish_if_due(&mut terminal, &CommandLog::default(), &events); // first frame
        terminal.write(b"\x1b[?2026hA");
        renderer.changed(&mut terminal, &CommandLog::default(), &events);
        assert_eq!(frames.load(Ordering::SeqCst), 1);

        // A program that ends and restarts its hold inside every chunk is never seen unheld.
        // Once the timeout has passed since the last frame, a frame is shown anyway...
        renderer.last_published = Some(long_ago());
        renderer.hold_since = Some(long_ago());
        terminal.write(b"\x1b[?2026l\x1b[?2026hB");
        renderer.changed(&mut terminal, &CommandLog::default(), &events);
        assert_eq!(
            frames.load(Ordering::SeqCst),
            2,
            "the screen must not freeze"
        );

        // ...but then it's held again for another timeout: at most one torn frame per second.
        terminal.write(b"\x1b[?2026l\x1b[?2026hC");
        renderer.changed(&mut terminal, &CommandLog::default(), &events);
        assert_eq!(frames.load(Ordering::SeqCst), 2);
        assert!(renderer.deadline().is_some_and(|at| at > Instant::now()));
    }

    #[test]
    fn a_render_state_from_another_session_is_rejected() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        let mut other = Terminal::new(10, 3).expect("terminal");
        let (sink, _frames) = dropping_sink();
        let mut renderer = Renderer::new(sink, &mut terminal);
        let (events, received) = mpsc::channel();
        renderer.publish_if_due(&mut terminal, &CommandLog::default(), &events); // our state is now out (and dropped)
        let foreign = other.take_render_state().expect("other state");
        renderer.returned(foreign, &mut terminal, &CommandLog::default(), &events);
        assert!(matches!(received.try_recv(), Ok(Event::Error(_))));
        assert!(renderer.state.is_none(), "foreign state not installed");
    }

    #[test]
    fn a_dropped_render_state_is_replaced() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        let (sink, frames) = dropping_sink();
        let mut renderer = Renderer::new(sink, &mut terminal);
        let (events, _received) = mpsc::channel();
        renderer.publish_if_due(&mut terminal, &CommandLog::default(), &events);
        terminal.write(b"x");
        renderer.changed(&mut terminal, &CommandLog::default(), &events);
        assert_eq!(
            frames.load(Ordering::SeqCst),
            2,
            "frames continue after a dropped state"
        );
    }

    #[test]
    fn a_panicking_sink_is_reported_and_not_called_again() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let sink: FrameSink = Box::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            panic!("renderer bug");
        });
        let mut renderer = Renderer::new(sink, &mut terminal);
        let (events, received) = mpsc::channel();
        renderer.publish_if_due(&mut terminal, &CommandLog::default(), &events);
        assert!(matches!(received.try_recv(), Ok(Event::Error(_))));
        terminal.write(b"x");
        renderer.changed(&mut terminal, &CommandLog::default(), &events);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_panicking_sink_leaves_the_session_working() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "echo still here; read x"]);
        let (session, _give_back) = Session::spawn_with_renderer(
            command,
            GridSize { cols: 80, rows: 24 },
            Box::new(|_| panic!("renderer bug")),
        )
        .expect("spawn");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if session
                .screen_text()
                .expect("session alive")
                .contains("still here")
            {
                break;
            }
            assert!(Instant::now() < deadline, "no output");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod key_tests {
    use std::process::Command;
    use std::time::{Duration, Instant};

    use conch_vt::{GridSize, Key, KeyAction, KeyEvent, Mods, OptionAsAlt};

    use super::Session;

    fn key(keycode: u16, flags: u64, text: &str) -> KeyEvent {
        KeyEvent {
            action: KeyAction::Press,
            key: Key::from_macos_keycode(keycode),
            mods: Mods::from_macos_flags(flags),
            text: text.to_owned(),
            ..KeyEvent::default()
        }
    }

    fn wait_for_text(session: &Session, wanted: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let text = session.screen_text().expect("session alive");
            if text.contains(wanted) {
                return text;
            }
            assert!(
                Instant::now() < deadline,
                "never saw {wanted:?} in:\n{text}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn sh(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn typed_keys_reach_the_program() {
        let session = Session::spawn(
            sh("echo ready; read line; echo \"got:$line\""),
            GridSize { cols: 80, rows: 24 },
        )
        .expect("spawn");
        wait_for_text(&session, "ready");
        session.send_key(key(0x04, 0, "h")).expect("h"); // kVK_ANSI_H
        session.send_key(key(0x22, 0, "i")).expect("i"); // kVK_ANSI_I
        session.send_key(key(0x24, 0, "\r")).expect("return"); // kVK_Return
        wait_for_text(&session, "got:hi");
    }

    #[test]
    fn option_as_alt_applies_to_typed_keys() {
        // `od -tx1` shows the raw bytes a key produced, in hex.
        let session = Session::spawn(
            sh("stty raw -echo; echo ready; dd bs=1 count=2 2>/dev/null | od -An -tx1 | tr -s ' '"),
            GridSize { cols: 80, rows: 24 },
        )
        .expect("spawn");
        wait_for_text(&session, "ready");
        session
            .set_option_as_alt(OptionAsAlt::Both)
            .expect("option as alt");
        let mut alt_b = key(0x0B, 1 << 19, "b"); // kVK_ANSI_B + Option
        alt_b.unshifted = Some('b');
        session.send_key(alt_b).expect("alt-b");
        wait_for_text(&session, "1b 62"); // ESC b
    }

    #[test]
    fn keys_and_raw_input_arrive_in_the_order_sent() {
        let session = Session::spawn(
            sh("stty raw -echo; echo ready; dd bs=1 count=3 2>/dev/null | od -An -tx1 | tr -s ' '"),
            GridSize { cols: 80, rows: 24 },
        )
        .expect("spawn");
        wait_for_text(&session, "ready");
        session.write_input(b"x".to_vec()).expect("input");
        session.send_key(key(0x00, 0, "a")).expect("key"); // kVK_ANSI_A
        session.write_input(b"y".to_vec()).expect("input");
        wait_for_text(&session, "78 61 79"); // x a y
    }

    #[test]
    fn a_resizer_resizes_from_another_thread() {
        let session =
            Session::spawn(sh("sleep 5"), GridSize { cols: 80, rows: 24 }).expect("spawn");
        let resizer = session.resizer();
        std::thread::spawn(move || {
            resizer.resize(GridSize {
                cols: 100,
                rows: 30,
            })
        })
        .join()
        .expect("thread")
        .expect("resize");
        let resizer = session.resizer();
        assert!(
            resizer.resize(GridSize { cols: 0, rows: 5 }).is_err(),
            "zero is rejected"
        );
        drop(session);
        // After the session is gone, resizing just reports it.
        assert!(matches!(
            resizer.resize(GridSize { cols: 10, rows: 5 }),
            Err(crate::SessionError::Closed)
        ));
    }

    use conch_vt::{MouseAction, MouseButton, MouseEvent, MouseGeometry};

    use std::fmt::Write as _;
    use std::fs::File;
    use std::sync::mpsc;

    use super::ViewScroll;
    use super::{
        PasteOutcome, ScrollEvent, TerminalSettings, WRITE_QUEUE_BYTES, WRITE_QUEUE_CHUNKS, Writer,
    };

    const SIZE: GridSize = GridSize { cols: 80, rows: 24 };
    const TIMEOUT: Duration = Duration::from_secs(10);

    const GEOMETRY: MouseGeometry = MouseGeometry {
        width: 800,
        height: 480,
        cell_width: 10,
        cell_height: 20,
        padding: 0,
    };

    /// A scroll of `lines` at the top-left cell.
    fn scroll(lines: i32) -> ScrollEvent {
        ScrollEvent {
            lines,
            x: 5.0,
            y: 10.0,
            mods: conch_vt::Mods::NONE,
            momentum: false,
        }
    }

    /// Polls `screen_text` until it contains `text`.
    fn wait_for_screen(session: &Session, text: &str) -> String {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let screen = session.screen_text().expect("screen");
            if screen.contains(text) || Instant::now() > deadline {
                return screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits until `ready`, else fails with the screen.
    fn until(session: &Session, what: &str, ready: impl Fn() -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !ready() {
            assert!(
                Instant::now() < deadline,
                "no {what}:\n{}",
                session.screen_text().expect("screen")
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Rows of history above the screen.
    fn history(session: &Session) -> u64 {
        let bar = session.scrollbar().expect("scrollbar");
        bar.total - bar.len
    }

    /// A command and its 100 lines of output, marked as a shell's integration does.
    const RAN: &str = "printf '\\033]133;A\\007$ \\033]133;B\\007seq\\r\\n\\033]133;C\\007'; \
        seq 1 100; printf '\\033]133;D;0\\007'; ";

    #[test]
    fn clearing_keeps_the_line_being_typed_and_sends_the_program_nothing() {
        // No shell integration (ssh, plain sh): the first byte the program gets is shown.
        let script = "stty raw -echo; seq 1 100 | sed 's/$/\\r/'; printf '$ typed'; \\
            dd bs=1 count=1 2>/dev/null | od -An -tx1; sleep 5";
        let session = Session::spawn(sh(script), SIZE).expect("spawn");
        wait_for_screen(&session, "typed");
        until(&session, "history", || history(&session) > 0);
        session.find("100").expect("find");
        until(&session, "match", || session.search_state().total == 1);
        session.clear_buffer().expect("clear");
        until(&session, "no history", || history(&session) == 0);
        until(&session, "no match", || session.search_state().total == 0);
        assert_eq!(session.screen_text().expect("screen").trim_end(), "$ typed");
        session.write_input("x").expect("input");
        // Right after the typed text, so the cursor moved with it.
        let screen = wait_for_screen(&session, "78");
        let line = screen.trim_end();
        assert_eq!(line.lines().count(), 1, "{screen:?}");
        assert!(line.starts_with("$ typed "), "{screen:?}");
        assert_eq!(line.split_whitespace().last(), Some("78"), "{screen:?}");
    }

    #[test]
    fn clearing_keeps_a_prompt_of_two_lines_whole() {
        let script = format!(
            "stty -echo; {RAN} printf '\\033]133;A\\007top\\r\\n$ \\033]133;B\\007typed'; cat"
        );
        let session = Session::spawn(sh(&script), SIZE).expect("spawn");
        wait_for_screen(&session, "typed");
        until(&session, "prompt", || session.at_prompt());
        session.clear_buffer().expect("clear");
        until(&session, "no history", || history(&session) == 0);
        assert_eq!(
            session.screen_text().expect("screen").trim_end(),
            "top\n$ typed"
        );
        assert!(session.at_prompt());
        let commands = session.commands().expect("commands");
        assert_eq!(commands.len(), 1, "the prompt being typed at: {commands:?}");
        assert_eq!((commands[0].prompt_row, commands[0].output_row), (0, None));
        assert!(!session.has_commands());
    }

    #[test]
    fn clearing_while_a_program_runs_keeps_the_cursors_line() {
        // Not at the prompt: the command is still running.
        let script = "stty -echo; printf '\\033]133;A\\007$ \\033]133;B\\007\\r\\n\\033]133;C\\007'; \\
            seq 1 100; printf 'working'; read go; printf '\\033]133;D;0\\007'; sleep 5";
        let session = Session::spawn(sh(script), SIZE).expect("spawn");
        wait_for_screen(&session, "working");
        session.clear_buffer().expect("clear");
        until(&session, "no history", || history(&session) == 0);
        assert_eq!(session.screen_text().expect("screen").trim_end(), "working");
        assert_eq!(
            session.commands().expect("commands"),
            [],
            "its prompt is gone"
        );
        // It still finishes: the app hears about it.
        session.write_input("\n").expect("input");
        until(&session, "finished", || {
            !session.take_finished_commands().is_empty()
        });
    }

    #[test]
    fn clearing_leaves_a_screen_with_scroll_margins_alone() {
        // A status line kept below the scrolling part: moving rows would tear it apart.
        let script =
            "stty -echo; seq 1 100; printf '\\033[1;20r\\033[24;1Hstatus\\033[5;1H'; sleep 5";
        let session = Session::spawn(sh(script), SIZE).expect("spawn");
        let screen = wait_for_screen(&session, "status");
        until(&session, "history", || history(&session) > 0);
        session.clear_buffer().expect("clear");
        until(&session, "no history", || history(&session) == 0);
        assert_eq!(session.screen_text().expect("screen"), screen);
    }

    /// A command still running whose output stops inside its end mark, then `rest`.
    fn half_a_mark(rest: &str) -> Command {
        sh(&format!(
            "stty -echo; printf '\\033]133;A\\007$ \\033]133;B\\007\\r\\n\\033]133;C\\007'; \
             seq 1 100; printf 'working\\033]133;D'; {rest}; sleep 5"
        ))
    }

    #[test]
    fn a_clear_waits_for_the_end_of_an_escape_sequence() {
        let session =
            Session::spawn(half_a_mark("read go; printf ';0\\007'"), SIZE).expect("spawn");
        wait_for_screen(&session, "working");
        session.clear_buffer().expect("clear");
        session.write_input("\n").expect("input");
        until(&session, "finished", || {
            !session.take_finished_commands().is_empty()
        });
        until(&session, "no history", || history(&session) == 0);
        assert_eq!(session.screen_text().expect("screen").trim_end(), "working");
    }

    #[test]
    fn a_clear_happens_once_output_goes_quiet_even_inside_a_sequence() {
        let session = Session::spawn(half_a_mark("true"), SIZE).expect("spawn");
        wait_for_screen(&session, "working");
        session.clear_buffer().expect("clear");
        until(&session, "no history", || history(&session) == 0);
    }

    #[test]
    fn clearing_the_scrollback_keeps_the_screen_and_the_commands_on_it() {
        let script = format!(
            "stty -echo; {RAN} printf '\\033]133;A\\007$ \\033]133;B\\007true\\r\\n\\033]133;C\\007\\033]133;D;0\\007'; \
             printf '\\033]133;A\\007$ \\033]133;B\\007'; cat"
        );
        let session = Session::spawn(sh(&script), SIZE).expect("spawn");
        until(&session, "prompt", || {
            session.at_prompt() && session.commands().expect("commands").len() == 3
        });
        session.clear_scrollback().expect("clear");
        until(&session, "no history", || history(&session) == 0);
        assert!(
            session
                .screen_text()
                .expect("screen")
                .contains("100\n$ true")
        );
        let commands = session.commands().expect("commands");
        assert_eq!(commands.len(), 2, "`seq` scrolled off: {commands:?}");
        // Nothing was typed at the program: `cat` would have echoed it.
        session.write_input("x\n").expect("input");
        assert!(wait_for_screen(&session, "$ x").trim_end().ends_with("$ x"));
    }

    #[test]
    fn clearing_on_the_alternate_screen_drops_the_history_behind_it() {
        let script = "stty -echo; seq 1 100; printf '\\033[?1049h\\033[2J\\033[HFULL SCREEN'; \
            read go; printf '\\033[?1049lback'; sleep 5";
        let session = Session::spawn(sh(script), SIZE).expect("spawn");
        wait_for_screen(&session, "FULL SCREEN");
        until(&session, "alternate screen", || session.alternate_screen());
        session.clear_buffer().expect("clear");
        session.clear_scrollback().expect("clear");
        assert_eq!(session.screen_text().expect("screen").trim(), "FULL SCREEN");
        session.write_input("\n").expect("input");
        let screen = wait_for_screen(&session, "back");
        assert!(
            screen.contains("100\nback"),
            "the primary screen is as it was: {screen}"
        );
        until(&session, "primary screen", || !session.alternate_screen());
        assert_eq!(history(&session), 0);
    }

    #[test]
    fn a_regex_find_publishes_marks_and_the_view_scrolls_to_a_row() {
        let session = Session::spawn(sh("seq 1 200; printf ready; sleep 5"), SIZE).expect("spawn");
        wait_for_screen(&session, "ready");
        session.find_regex("^1(0|9)0$").expect("find");
        until(&session, "matches", || {
            session.search_marks().rows.len() == 2
        });
        let marks = session.search_marks();
        assert_eq!((&*marks.rows, marks.total_rows), (&vec![99, 189], 201));
        assert_eq!(session.search_state().total, 2);
        session.scroll_view(ViewScroll::Row(99)).expect("scroll");
        until(&session, "row 99 at the top", || {
            session.scroll_position().offset == 99
        });
        session.find_regex("(").expect("find");
        until(&session, "invalid", || session.search_state().invalid);
        until(&session, "no marks", || {
            session.search_marks().rows.is_empty()
        });
        session.find("19").expect("find");
        until(&session, "literal marks", || {
            !session.search_marks().rows.is_empty()
        });
        let before = session.search_marks().generation;
        session.end_find().expect("end");
        until(&session, "cleared", || {
            let marks = session.search_marks();
            marks.rows.is_empty() && marks.generation > before
        });
    }

    #[test]
    fn keys_can_scroll_by_lines_pages_and_to_either_end() {
        let session = Session::spawn(sh("seq 1 100; cat >/dev/null"), SIZE).expect("spawn");
        wait_for_screen(&session, "100");
        let offset = || session.scrollbar().expect("scrollbar").offset;
        until(&session, "history", || offset() > 0);
        let bottom = offset();
        for (scroll, expected) in [
            (ViewScroll::Lines(-1), bottom - 1),
            (ViewScroll::Pages(-1), bottom - 24),
            (ViewScroll::Pages(1), bottom - 1),
            (ViewScroll::Lines(1), bottom),
            (ViewScroll::Top, 0),
            (ViewScroll::Pages(i32::MIN), 0),
            (ViewScroll::Bottom, bottom),
        ] {
            session.scroll_view(scroll).expect("scroll");
            assert_eq!(offset(), expected, "{scroll:?}");
        }
    }

    #[test]
    fn scrolling_moves_through_scrollback_and_typing_returns_to_the_bottom() {
        let session = Session::spawn(sh("seq 1 100; cat >/dev/null"), SIZE).expect("spawn");
        wait_for_screen(&session, "100");
        let bottom = session.scrollbar().expect("scrollbar");
        assert!(bottom.total > bottom.len, "there is scrollback: {bottom:?}");
        session.scroll(scroll(-10), GEOMETRY).expect("scroll");
        let scrolled = session.scrollbar().expect("scrollbar");
        assert_eq!(scrolled.offset, bottom.offset - 10);
        session.write_input(b"x".to_vec()).expect("input");
        assert_eq!(
            session.scrollbar().expect("scrollbar"),
            bottom,
            "back at the bottom"
        );
    }

    #[test]
    fn scrolling_sends_wheel_events_to_a_program_tracking_the_mouse() {
        let session = Session::spawn(
            sh("printf '\\033[?1000h\\033[?1006h'; stty raw -echo; printf READY; dd bs=1 count=10 2>/dev/null | od -An -tx1 | tr -s ' '; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY"); // modes set, stty done
        session.scroll(scroll(-1), GEOMETRY).expect("scroll");
        // ESC [ < 6 4 ; 1 ; 1 M
        let screen = wait_for_screen(&session, "1b 5b 3c 36 34 3b 31 3b 31 4d");
        assert!(screen.contains("1b 5b 3c 36 34 3b 31 3b 31 4d"), "{screen}");
    }

    #[test]
    fn scrolling_sends_arrow_keys_on_the_alternate_screen() {
        // less, man and vim without mouse support: the wheel moves through the text.
        let session = Session::spawn(
            sh("printf '\\033[?1049h'; stty raw -echo; printf READY; dd bs=1 count=6 2>/dev/null | od -An -tx1 | tr -s ' '; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        session.scroll(scroll(-2), GEOMETRY).expect("scroll");
        let screen = wait_for_screen(&session, "1b 5b 41 1b 5b 41");
        assert!(
            screen.contains("1b 5b 41 1b 5b 41"),
            "two Up arrows: {screen}"
        );
    }

    #[test]
    fn mouse_clicks_reach_a_program_tracking_the_mouse() {
        let session = Session::spawn(
            sh("printf '\\033[?1000h\\033[?1006h'; stty raw -echo; printf READY; dd bs=1 count=9 2>/dev/null | od -An -tx1 | tr -s ' '; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        let click = MouseEvent {
            action: MouseAction::Press,
            button: Some(MouseButton::Left),
            mods: conch_vt::Mods::NONE,
            x: 25.0, // column 2
            y: 70.0, // row 3
        };
        session.send_mouse(click, GEOMETRY).expect("mouse");
        // ESC [ < 0 ; 3 ; 4 M
        let screen = wait_for_screen(&session, "1b 5b 3c 30 3b 33 3b 34 4d");
        assert!(screen.contains("1b 5b 3c 30 3b 33 3b 34 4d"), "{screen}");
    }

    #[test]
    fn key_releases_and_unsent_keys_leave_the_view_scrolled_up() {
        let session = Session::spawn(sh("seq 1 100; cat >/dev/null"), SIZE).expect("spawn");
        wait_for_screen(&session, "100");
        session.scroll(scroll(-10), GEOMETRY).expect("scroll");
        let scrolled = session.scrollbar().expect("scrollbar");
        // A release (nothing is sent outside the kitty protocol) doesn't jump to the bottom.
        let release = KeyEvent {
            action: conch_vt::KeyAction::Release,
            key: conch_vt::Key::from_macos_keycode(0x00), // A
            mods: conch_vt::Mods::NONE,
            consumed_mods: conch_vt::Mods::NONE,
            text: String::new(),
            unshifted: Some('a'),
            composing: false,
        };
        session.send_key(release.clone()).expect("key");
        assert_eq!(session.scrollbar().expect("scrollbar"), scrolled);
        let press = KeyEvent {
            action: conch_vt::KeyAction::Press,
            text: "a".to_owned(),
            ..release
        };
        session.send_key(press).expect("key");
        let bar = session.scrollbar().expect("scrollbar");
        assert_eq!(
            bar.offset + bar.len,
            bar.total,
            "typing returns to the bottom"
        );
    }

    #[test]
    fn a_lone_modifier_key_keeps_a_scrolled_up_view_in_place() {
        // With "report all keys", Shift alone is sent to the program, but it isn't typing.
        let session = Session::spawn(sh("printf '\\033[>9u'; seq 1 100; cat >/dev/null"), SIZE)
            .expect("spawn");
        wait_for_screen(&session, "100");
        session.scroll(scroll(-10), GEOMETRY).expect("scroll");
        let scrolled = session.scrollbar().expect("scrollbar");
        let shift = KeyEvent {
            action: conch_vt::KeyAction::Press,
            key: conch_vt::Key::from_macos_keycode(0x38), // left Shift
            mods: conch_vt::Mods::SHIFT,
            consumed_mods: conch_vt::Mods::NONE,
            text: String::new(),
            unshifted: None,
            composing: false,
        };
        session.send_key(shift).expect("key");
        assert_eq!(session.scrollbar().expect("scrollbar"), scrolled);
    }

    #[test]
    fn new_output_keeps_a_scrolled_up_view_in_place() {
        // More output a second later, without any typing (typing would return to the bottom).
        let session = Session::spawn(
            sh("seq 1 100; printf MORE; sleep 1; seq 101 150; cat >/dev/null"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "MORE");
        session.scroll(scroll(-10), GEOMETRY).expect("scroll");
        let before = session.scrollbar().expect("scrollbar");
        wait_for_screen(&session, "150");
        let after = session.scrollbar().expect("scrollbar");
        assert!(
            after.total > before.total,
            "more output arrived: {before:?} -> {after:?}"
        );
        assert_eq!(
            after.offset, before.offset,
            "the view stayed on the same rows"
        );
    }

    #[test]
    fn momentum_scrolling_does_not_reach_programs() {
        let session = Session::spawn(
            sh("printf '\\033[?1000h\\033[?1006h'; stty raw -echo; printf READY; dd bs=1 count=10 2>/dev/null | od -An -tx1 | tr -s ' '; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        let momentum = ScrollEvent {
            momentum: true,
            ..scroll(-1)
        };
        session.scroll(momentum, GEOMETRY).expect("scroll");
        // A real wheel event at column 2: the first bytes the program reads must be these.
        let real = ScrollEvent {
            x: 15.0,
            ..scroll(-1)
        };
        session.scroll(real, GEOMETRY).expect("scroll");
        let screen = wait_for_screen(&session, "1b 5b 3c 36 34 3b 32 3b 31 4d");
        assert!(screen.contains("1b 5b 3c 36 34 3b 32 3b 31 4d"), "{screen}");
    }

    /// A program that stops reading its input must not freeze the session: writes to it happen
    /// on their own thread, and input beyond what's queued is dropped with an error.
    #[test]
    fn a_program_that_stops_reading_does_not_freeze_the_session() {
        // Run on a worker thread: if the IO thread blocks, the worker hangs and the test fails
        // on the timeout below instead of hanging too.
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let session =
                Session::spawn(sh("stty raw -echo; printf READY; sleep 30"), SIZE).expect("spawn");
            wait_for_screen(&session, "READY");
            let chunk = vec![b'x'; 16 * 1024];
            for _ in 0..64 {
                session.write_input(chunk.clone()).expect("input");
            }
            for _ in 0..200 {
                session.scroll(scroll(-1), GEOMETRY).expect("scroll");
            }
            // Only answered once the IO thread got through everything above.
            let _ = done.send(session.screen_text().is_ok());
        });
        assert_eq!(
            finished.recv_timeout(Duration::from_secs(10)),
            Ok(true),
            "the session stopped responding"
        );
    }

    /// A program that prints the hex of the first `n` bytes it reads, after `setup` (escape
    /// sequences turning modes on).
    fn hex_reader(setup: &str, n: u32) -> Command {
        sh(&format!(
            "printf '{setup}'; stty raw -echo; printf READY; \
             dd bs=1 count={n} 2>/dev/null | od -An -tx1 | tr -s ' '; sleep 5"
        ))
    }

    #[test]
    fn a_paste_is_bracketed_for_programs_that_asked() {
        let session = Session::spawn(hex_reader("\\033[?2004h", 15), SIZE).expect("spawn");
        wait_for_screen(&session, "READY");
        // Line breaks are fine inside a bracketed paste: no confirmation needed.
        let outcome = session.paste("a\nb".to_owned(), false).expect("paste");
        assert_eq!(outcome, PasteOutcome::Pasted);
        // ESC[200~ a \n b ESC[201~
        let expected = "1b 5b 32 30 30 7e 61 0a 62 1b 5b 32 30 31 7e";
        let screen = wait_for_screen(&session, expected);
        assert!(screen.contains(expected), "{screen}");
    }

    #[test]
    fn a_multi_line_paste_into_a_plain_program_needs_confirmation() {
        let session = Session::spawn(
            sh("printf READY; read line; echo \"got:[$line]\"; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        assert_eq!(
            session
                .paste("echo one\necho two".to_owned(), false)
                .expect("paste"),
            PasteOutcome::NeedsConfirmation,
            "each line would run as a command"
        );
        assert_eq!(
            session
                .paste("echo one\necho two".to_owned(), true)
                .expect("paste"),
            PasteOutcome::Pasted
        );
        let screen = wait_for_screen(&session, "got:[echo one]");
        assert!(screen.contains("got:[echo one]"), "{screen}");
        assert_eq!(
            session.paste(String::new(), false).expect("paste"),
            PasteOutcome::Empty
        );
    }

    #[test]
    fn focus_changes_are_reported_to_programs_that_asked() {
        let session = Session::spawn(hex_reader("\\033[?1004h", 3), SIZE).expect("spawn");
        wait_for_screen(&session, "READY");
        session.set_focused(false).expect("focus");
        let screen = wait_for_screen(&session, "1b 5b 4f");
        assert!(screen.contains("1b 5b 4f"), "ESC [ O: {screen}");
    }

    #[test]
    fn repeated_focus_changes_are_reported_once() {
        let session = Session::spawn(hex_reader("\\033[?1004h", 6), SIZE).expect("spawn");
        wait_for_screen(&session, "READY");
        session.set_focused(false).expect("focus");
        session.set_focused(false).expect("focus");
        session.set_focused(true).expect("focus");
        // ESC [ O  then  ESC [ I, nothing for the repeat.
        let screen = wait_for_screen(&session, "1b 5b 4f 1b 5b 49");
        assert!(screen.contains("1b 5b 4f 1b 5b 49"), "{screen}");
    }

    #[test]
    fn the_writer_reports_input_it_had_to_drop() {
        // A pipe nobody reads: the writer thread blocks, then the queue fills.
        let (_reader, pipe) = std::io::pipe().expect("pipe");
        let file = File::from(std::os::fd::OwnedFd::from(pipe));
        let (events, _received) = mpsc::channel();
        let writer = Writer::spawn(file, events).expect("writer");
        let chunk = vec![b'x'; 64 * 1024];
        let accepted = (0..WRITE_QUEUE_CHUNKS * 2)
            .take_while(|_| writer.send(&chunk, &mpsc::channel().0))
            .count();
        assert!(accepted < WRITE_QUEUE_CHUNKS * 2, "the queue never filled");
        assert!(!writer.send(&chunk, &mpsc::channel().0), "still full");
    }

    #[test]
    fn the_kitty_keyboard_flags_are_known() {
        let session = Session::spawn(sh("printf '\\033[>9uREADY'; sleep 5"), SIZE).expect("spawn");
        wait_for_screen(&session, "READY");
        let deadline = Instant::now() + TIMEOUT;
        while session.kitty_keyboard_flags() != 9 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(session.kitty_keyboard_flags(), 9);
    }

    #[test]
    fn the_session_knows_when_the_cursor_is_at_the_prompt() {
        let wait = |session: &Session, want: bool| {
            let deadline = Instant::now() + TIMEOUT;
            while session.at_prompt() != want && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(session.at_prompt(), want);
        };
        let session = Session::spawn(
            sh("printf '\\033]133;A\\007$ \\033]133;B\\007'; sleep 1; \
                printf '\\033]133;C\\007\\r\\nout\\r\\n'; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait(&session, true);
        wait(&session, false);
    }

    #[test]
    fn bracketed_paste_is_reset_when_the_shell_is_back_in_front() {
        // A program (here a job of a shell with job control) turns bracketed paste on and exits
        // without turning it off; once the shell is in front again, pastes are plain again.
        let session = Session::spawn(
            sh(
                "set -m; sh -c 'printf \"\\033[?2004h\"; sleep 0.5'; printf READY; read x; \
                stty raw -echo; printf GO; dd bs=1 count=2 2>/dev/null | od -An -tx1; sleep 5",
            ),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        session.write_input(b"\r".to_vec()).expect("input");
        wait_for_screen(&session, "GO");
        assert_eq!(
            session.paste("hi".to_owned(), false).expect("paste"),
            PasteOutcome::Pasted
        );
        // `od` prints the two bytes it read: "68 69" ("hi"), not "1b 5b" (a paste marker).
        let deadline = Instant::now() + TIMEOUT;
        let mut dump = String::new();
        while Instant::now() < deadline && !dump.contains("GO6869") && !dump.contains("GO1b5b") {
            dump = session
                .screen_text()
                .expect("screen")
                .split_whitespace()
                .collect();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            dump.contains("GO6869"),
            "pasted without the markers: {dump}"
        );
    }

    #[test]
    fn bracketed_paste_the_shell_set_survives_a_job() {
        // The shell itself has it on (as zsh does) and runs a job that leaves it alone: it
        // stays on afterwards.
        let session = Session::spawn(
            sh(
                "printf '\\033[?2004hUP'; read x; set -m; sh -c 'printf job; sleep 0.5'; \
                printf READY; read x; stty raw -echo; printf GO; \
                dd bs=1 count=2 2>/dev/null | od -An -tx1; sleep 5",
            ),
            SIZE,
        )
        .expect("spawn");
        // The job starts only once the shell's own output has been processed: otherwise, on a
        // busy machine, it could already be in front when the mode is read, which looks like
        // the job turned it on (and so it would be turned off after it).
        wait_for_screen(&session, "UP");
        session.write_input(b"\r".to_vec()).expect("input");
        wait_for_screen(&session, "READY");
        session.write_input(b"\r".to_vec()).expect("input");
        wait_for_screen(&session, "GO");
        assert_eq!(
            session.paste("hi".to_owned(), false).expect("paste"),
            PasteOutcome::Pasted
        );
        // The first two bytes are the paste marker's: "1b 5b".
        let deadline = Instant::now() + TIMEOUT;
        let mut dump = String::new();
        while Instant::now() < deadline && !dump.contains("GO6869") && !dump.contains("GO1b5b") {
            dump = session
                .screen_text()
                .expect("screen")
                .split_whitespace()
                .collect();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(dump.contains("GO1b5b"), "still bracketed: {dump}");
    }

    #[test]
    fn the_writer_thread_ends_with_its_session_even_if_nobody_reads() {
        // A pipe nobody reads: the writer has to wait for room that never comes.
        let (_reader, pipe) = std::io::pipe().expect("pipe");
        let file = File::from(std::os::fd::OwnedFd::from(pipe));
        let (events, received) = mpsc::channel();
        let writer = Writer::spawn(file, events).expect("writer");
        let chunk = vec![b'x'; 64 * 1024];
        while writer.send(&chunk, &mpsc::channel().0) {}
        drop(writer);
        // The writer thread holds the only sender: the channel disconnects once it has ended
        // (and closed its handle, dropping what was still queued).
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match received.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!("the writer thread is still blocked")
                }
            }
        }
    }

    /// `count` numbered words starting at `first`: any lost or reordered byte shows.
    fn numbered(first: usize, count: usize) -> String {
        (first..first + count).fold(String::new(), |mut words, n| {
            let _ = write!(words, "{n:07},");
            words
        })
    }

    #[test]
    fn large_pastes_arrive_whole_and_in_order_at_a_program_slow_to_read() {
        let file = std::env::temp_dir().join(format!("conch-paste-{}", std::process::id()));
        // 3 MiB in three pastes, within what may wait for the program.
        let pastes: Vec<String> = (0..3).map(|i| numbered(i << 17, 1 << 17)).collect();
        let total: usize = pastes.iter().map(String::len).sum();
        let mut command = sh(&format!(
            "stty raw -echo; printf READY; sleep 1; head -c {total} > \"$0\"; printf DONE; sleep 30"
        ));
        command.arg(&file);
        let session = Session::spawn(command, SIZE).expect("spawn");
        wait_for_screen(&session, "READY");
        for paste in &pastes {
            assert_eq!(
                session.paste(paste.clone(), false).expect("paste"),
                PasteOutcome::Pasted
            );
        }
        wait_for_screen(&session, "DONE");
        let read = std::fs::read(&file).expect("what the program read");
        let _ = std::fs::remove_file(&file);
        assert_eq!(read.len(), total);
        assert!(read == pastes.concat().into_bytes(), "out of order");
    }

    #[test]
    fn what_the_program_has_read_no_longer_counts_against_the_limit() {
        let session = Session::spawn(sh("stty raw -echo; printf READY; cat >/dev/null"), SIZE)
            .expect("spawn");
        wait_for_screen(&session, "READY");
        // As much as may wait at all: accepted again only once nothing is counted any more.
        let all = "x".repeat(WRITE_QUEUE_BYTES);
        for round in 0..3 {
            // Long: megabytes go through a pseudo-terminal a kilobyte at a time, and on a
            // loaded machine that takes a while.
            let deadline = Instant::now() + 6 * TIMEOUT;
            while session.paste(all.clone(), false).expect("paste") != PasteOutcome::Pasted {
                assert!(Instant::now() < deadline, "round {round}: still counted");
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }

    #[test]
    fn the_writer_keeps_at_most_four_megabytes_waiting() {
        let (_reader, pipe) = std::io::pipe().expect("pipe");
        let file = File::from(std::os::fd::OwnedFd::from(pipe));
        let writer = Writer::spawn(file, mpsc::channel().0).expect("writer");
        let none = mpsc::channel().0;
        assert!(
            !writer.send(&vec![b'x'; WRITE_QUEUE_BYTES + 1], &none),
            "too big at once"
        );
        // The pipe takes a little of the first megabyte; the rest waits, up to the limit.
        let megabyte = vec![b'x'; 1 << 20];
        let accepted = (0..8).take_while(|_| writer.send(&megabyte, &none)).count();
        assert_eq!(accepted, WRITE_QUEUE_BYTES >> 20);
    }

    fn left(action: MouseAction, x: f32, y: f32, mods: conch_vt::Mods) -> MouseEvent {
        MouseEvent {
            action,
            button: Some(MouseButton::Left),
            mods,
            x,
            y,
        }
    }

    #[test]
    fn select_all_selects_the_scrollback_and_the_screen() {
        let session = Session::spawn(sh("seq 1 100; printf END; sleep 5"), SIZE).expect("spawn");
        wait_for_screen(&session, "END");
        session.select_all().expect("select all");
        let text = session.selection_text().expect("text").expect("selected");
        assert!(
            text.starts_with("1\n2\n") && text.trim_end().ends_with("END"),
            "{text:?}"
        );
    }

    #[test]
    fn dragging_past_the_top_scrolls_back_and_extends_the_selection() {
        let session =
            Session::spawn(sh("seq 1 100 | sed 's/^/line/'; sleep 5"), SIZE).expect("spawn");
        wait_for_screen(&session, "line100");
        let before = session.scrollbar().expect("scrollbar");
        let none = conch_vt::Mods::NONE;
        session
            .send_mouse(left(MouseAction::Press, 5.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        // Held above the view: each step scrolls back and the selection follows the top row.
        let above = left(MouseAction::Motion, 5.0, 0.0, none);
        session.autoscroll(-5, above, GEOMETRY).expect("autoscroll");
        let after = session.scrollbar().expect("scrollbar");
        assert_eq!(after.offset, before.offset - 5, "{before:?} -> {after:?}");
        let text = session.selection_text().expect("text").expect("selected");
        let first = before.offset - 5 + 1; // rows are lines 1..=100 from the top
        assert!(text.starts_with(&format!("line{first}\n")), "{text:?}");
    }

    #[test]
    fn autoscroll_without_a_selection_drag_does_nothing() {
        let session = Session::spawn(sh("seq 1 100; sleep 5"), SIZE).expect("spawn");
        wait_for_screen(&session, "100");
        let before = session.scrollbar().expect("scrollbar");
        let above = left(MouseAction::Motion, 5.0, 0.0, conch_vt::Mods::NONE);
        session.autoscroll(-5, above, GEOMETRY).expect("autoscroll");
        assert_eq!(session.scrollbar().expect("scrollbar"), before);
    }

    #[test]
    fn whether_the_program_tracks_the_mouse_is_known() {
        let session = Session::spawn(
            sh("printf READY; read x; printf '\\033[?1000hON'; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        assert!(!session.mouse_tracking());
        session.write_input(b"\r".to_vec()).expect("input");
        wait_for_screen(&session, "ON");
        let deadline = Instant::now() + TIMEOUT;
        while !session.mouse_tracking() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(session.mouse_tracking());
    }

    #[test]
    fn sideways_scrolling_goes_only_to_a_program_tracking_the_mouse() {
        let session = Session::spawn(
            sh("printf '\\033[?1000h\\033[?1006h'; stty raw -echo; printf READY; dd bs=1 count=20 2>/dev/null | od -An -tx1 | tr -s ' '; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        // Left, then momentum (which doesn't reach the program), then right.
        session
            .scroll_sideways(scroll(-1), GEOMETRY)
            .expect("scroll");
        let mut flick = scroll(-2);
        flick.momentum = true;
        session.scroll_sideways(flick, GEOMETRY).expect("scroll");
        session
            .scroll_sideways(scroll(1), GEOMETRY)
            .expect("scroll");
        // ESC [ < 6 6 ; 1 ; 1 M (button 6, wheel left), then ESC [ < 6 7 ; 1 ; 1 M (wheel
        // right), nothing between them. Compared without whitespace (the dump wraps).
        let deadline = Instant::now() + TIMEOUT;
        let mut dump = String::new();
        while Instant::now() < deadline {
            dump = session
                .screen_text()
                .expect("screen")
                .split_whitespace()
                .collect();
            if dump.matches("3b314d").count() >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            dump.contains("1b5b3c36363b313b314d1b5b3c36373b313b314d"),
            "{dump}"
        );
        // Without mouse tracking it changes nothing.
        let plain = Session::spawn(sh("seq 1 100; sleep 5"), SIZE).expect("spawn");
        wait_for_screen(&plain, "100");
        let before = plain.scrollbar().expect("scrollbar");
        plain.scroll_sideways(scroll(-3), GEOMETRY).expect("scroll");
        assert_eq!(plain.scrollbar().expect("scrollbar"), before);
    }

    #[test]
    fn dragging_selects_text_when_the_program_does_not_track_the_mouse() {
        let session = Session::spawn(sh("printf 'hello world'; sleep 5"), SIZE).expect("spawn");
        wait_for_screen(&session, "hello world");
        let none = conch_vt::Mods::NONE;
        session
            .send_mouse(left(MouseAction::Press, 5.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        session
            .send_mouse(left(MouseAction::Motion, 49.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        session
            .send_mouse(left(MouseAction::Release, 49.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        assert_eq!(
            session.selection_text().expect("text").as_deref(),
            Some("hello")
        );
        // Typing clears it.
        session.write_input(b"x".to_vec()).expect("input");
        assert_eq!(session.selection_text().expect("text"), None);
    }

    #[test]
    fn shift_selects_even_when_the_program_tracks_the_mouse() {
        let session =
            Session::spawn(sh("printf '\\033[?1000hhello world'; sleep 5"), SIZE).expect("spawn");
        wait_for_screen(&session, "hello world");
        let none = conch_vt::Mods::NONE;
        // Without Shift the program gets the clicks: nothing is selected.
        session
            .send_mouse(left(MouseAction::Press, 5.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        session
            .send_mouse(left(MouseAction::Motion, 49.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        session
            .send_mouse(left(MouseAction::Release, 49.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        assert_eq!(session.selection_text().expect("text"), None);
        let shift = conch_vt::Mods::SHIFT;
        session
            .send_mouse(left(MouseAction::Press, 5.0, 10.0, shift), GEOMETRY)
            .expect("mouse");
        session
            .send_mouse(left(MouseAction::Motion, 49.0, 10.0, shift), GEOMETRY)
            .expect("mouse");
        session
            .send_mouse(left(MouseAction::Release, 49.0, 10.0, shift), GEOMETRY)
            .expect("mouse");
        assert_eq!(
            session.selection_text().expect("text").as_deref(),
            Some("hello")
        );
    }

    #[test]
    fn a_release_follows_the_press_whatever_shift_does_meanwhile() {
        // Press without Shift goes to the program, so its release must too (even with Shift).
        let session =
            Session::spawn(hex_reader("\\033[?1000h\\033[?1006h", 18), SIZE).expect("spawn");
        wait_for_screen(&session, "READY");
        let none = conch_vt::Mods::NONE;
        let shift = conch_vt::Mods::SHIFT;
        session
            .send_mouse(left(MouseAction::Press, 5.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        session
            .send_mouse(left(MouseAction::Release, 5.0, 10.0, shift), GEOMETRY)
            .expect("mouse");
        // ESC [ < 0 ; 1 ; 1 M  then  ESC [ < 4 ; 1 ; 1 m (4 = Shift held on release).
        let screen = wait_for_screen(&session, "6d");
        assert!(
            screen.contains("4d") && screen.contains("6d"),
            "press and release: {screen}"
        );
        assert_eq!(session.selection_text().expect("text"), None);
    }

    #[test]
    fn a_click_for_the_program_clears_an_old_selection() {
        let session =
            Session::spawn(sh("printf '\\033[?1000hhello world'; sleep 5"), SIZE).expect("spawn");
        wait_for_screen(&session, "hello world");
        let shift = conch_vt::Mods::SHIFT;
        let none = conch_vt::Mods::NONE;
        session
            .send_mouse(left(MouseAction::Press, 5.0, 10.0, shift), GEOMETRY)
            .expect("mouse");
        session
            .send_mouse(left(MouseAction::Motion, 49.0, 10.0, shift), GEOMETRY)
            .expect("mouse");
        // Shift let go before the button: the selection still ends normally.
        session
            .send_mouse(left(MouseAction::Release, 49.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        assert_eq!(
            session.selection_text().expect("text").as_deref(),
            Some("hello")
        );
        assert!(session.has_selection());
        // A later plain click goes to the program; the old selection mustn't be copied again.
        session
            .send_mouse(left(MouseAction::Press, 5.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        session
            .send_mouse(left(MouseAction::Release, 5.0, 10.0, none), GEOMETRY)
            .expect("mouse");
        assert_eq!(session.selection_text().expect("text"), None);
        assert!(!session.has_selection());
    }

    #[test]
    fn settings_reach_the_running_terminal() {
        let session = Session::spawn(
            sh("printf READY; read x; seq 1 3000; printf DONE; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        session
            .configure(TerminalSettings {
                scrollback_lines: 0,
                cursor_style: conch_vt::CursorStyle::Bar,
                cursor_blink: false,
                option_as_alt: conch_vt::OptionAsAlt::Both,
                colors: conch_vt::TerminalColors::default(),
                command_blocks: true,
                clipboard_write: true,
                clipboard_read: crate::ClipboardAccess::Ask,
            })
            .expect("configure");
        session.write_input(b"\r".to_vec()).expect("input");
        wait_for_screen(&session, "DONE");
        let bar = session.scrollbar().expect("scrollbar");
        assert_eq!(bar.total, bar.len, "no history kept: {bar:?}");
    }

    #[test]
    fn the_working_folder_is_the_shells_even_if_a_program_reports_another() {
        // A report can be stale or forged (any program's output can contain one): the shell's
        // real folder wins.
        let reported = Session::spawn(
            sh("cd /usr/bin; printf '\\033]7;file://localhost/usr/lib\\007READY'; sleep 30"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&reported, "READY");
        assert_eq!(reported.working_directory(), Some("/usr/bin".into()));
        let unreported =
            Session::spawn(sh("cd /usr/bin; printf READY; sleep 30"), SIZE).expect("spawn");
        wait_for_screen(&unreported, "READY");
        assert_eq!(unreported.working_directory(), Some("/usr/bin".into()));
    }

    #[test]
    fn a_report_is_used_once_the_shell_has_gone() {
        let session = Session::spawn(
            sh("printf '\\033]7;file://localhost/usr/lib\\007'; exit 0"),
            SIZE,
        )
        .expect("spawn");
        // Once the shell has gone, the system can't say where it was.
        let deadline = Instant::now() + TIMEOUT;
        let mut folder = session.working_directory();
        while Instant::now() < deadline && folder.as_deref() != Some("/usr/lib".as_ref()) {
            std::thread::sleep(Duration::from_millis(20));
            folder = session.working_directory();
        }
        assert_eq!(folder, Some("/usr/lib".into()));
    }

    #[test]
    fn the_title_and_the_foreground_program_are_known() {
        let session = Session::spawn(
            sh("printf '\\033]2;building\\007READY'; read x; set -m; sleep 30"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        assert_eq!(session.title().as_deref(), Some("building"));
        assert_eq!(session.foreground_program(), None, "the shell is waiting");
        session.write_input(b"\r".to_vec()).expect("input");
        let deadline = Instant::now() + TIMEOUT;
        let mut program = None;
        while Instant::now() < deadline && program.as_deref() != Some("sleep") {
            program = session.foreground_program();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(program.as_deref(), Some("sleep"));
    }

    #[test]
    fn finding_text_counts_selects_and_highlights_matches() {
        let session = Session::spawn(
            sh("printf 'foo 1\\nbar\\nfoo 2\\nfoo 3\\nREADY'; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        let (sink, highlights) = mpsc::channel();
        session
            .set_highlight_sink(Box::new(move |matches| {
                let _ = sink.send(matches);
            }))
            .expect("sink");
        session.find("FOO").expect("find");
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline && session.search_state().total != 3 {
            std::thread::sleep(Duration::from_millis(10));
        }
        let state = session.search_state();
        assert!(state.active);
        assert_eq!((state.total, state.selected), (3, None));
        session.find_next().expect("next");
        let deadline = Instant::now() + TIMEOUT;
        let mut last = Vec::new();
        while Instant::now() < deadline {
            if let Ok(matches) = highlights.recv_timeout(Duration::from_millis(50)) {
                last = matches;
            }
            if session.search_state().selected == Some(0) && last.iter().any(|m| m.selected) {
                break;
            }
        }
        assert_eq!(session.search_state().selected, Some(0), "the newest match");
        assert_eq!(last.len(), 3, "all three are on screen: {last:?}");
        let selected: Vec<_> = last.iter().filter(|m| m.selected).collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].start, (0, 3), "\"foo 3\", the lowest");
        session.end_find().expect("end");
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline && !last.is_empty() {
            if let Ok(matches) = highlights.recv_timeout(Duration::from_millis(50)) {
                last = matches;
            }
        }
        assert!(last.is_empty(), "highlights cleared");
        assert!(!session.search_state().active);
    }

    #[test]
    fn theme_colours_reach_the_running_terminal() {
        // Asks for the background colour (OSC 11) once told to, and prints the reply readably.
        let session = Session::spawn(
            sh(
                "stty raw -echo; printf READY; dd bs=1 count=1 2>/dev/null >/dev/null; \
                printf '\\033]11;?\\033\\\\'; dd bs=1 count=25 2>/dev/null | tr '\\033' E; \
                printf ' END'; sleep 5",
            ),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        let colors = conch_vt::TerminalColors {
            background: Some(conch_vt::Rgb {
                r: 0x12,
                g: 0x34,
                b: 0x56,
            }),
            ..conch_vt::TerminalColors::default()
        };
        session
            .configure(TerminalSettings {
                scrollback_lines: 1000,
                cursor_style: conch_vt::CursorStyle::Block,
                cursor_blink: false,
                option_as_alt: conch_vt::OptionAsAlt::No,
                colors,
                command_blocks: true,
                clipboard_write: true,
                clipboard_read: crate::ClipboardAccess::Ask,
            })
            .expect("configure");
        session.write_input(b"x".to_vec()).expect("input");
        let screen = wait_for_screen(&session, "END");
        assert!(screen.contains("rgb:1212/3434/5656"), "{screen}");
    }

    #[test]
    fn finished_commands_and_notifications_can_be_taken() {
        let session = Session::spawn(
            sh("printf '\\033]133;A\\007$ \\033]133;B\\007false\\r\\n\\033]133;C\\007\\033]133;D;1\\007\
                \\033]9;one\\007\\033]9;two\\007READY'; sleep 5"),
            SIZE,
        )
        .expect("spawn");
        wait_for_screen(&session, "READY");
        let finished = session.take_finished_commands();
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].command.as_deref(), Some("false"));
        assert_eq!(finished[0].exit_code, Some(1));
        assert_eq!(session.take_finished_commands().len(), 0);
        let bodies: Vec<_> = session
            .take_notifications()
            .into_iter()
            .map(|n| n.body)
            .collect();
        assert_eq!(bodies, ["one"], "the second came within a second");
    }

    #[test]
    fn command_blocks_reach_their_sink_with_the_frames() {
        let (sink, frames) = mpsc::channel();
        let (session, give_back) = Session::spawn_with_renderer(
            sh("printf '\\033]133;A\\007$ \\033]133;B\\007'; sleep 5"),
            SIZE,
            Box::new(move |state| {
                let _ = sink.send(state);
            }),
        )
        .expect("spawn");
        let (blocks_sink, blocks) = mpsc::channel();
        session
            .set_block_sink(Box::new(move |blocks| {
                let _ = blocks_sink.send(blocks);
            }))
            .expect("sink");
        let deadline = Instant::now() + TIMEOUT;
        let mut last = Vec::new();
        while last.is_empty() && Instant::now() < deadline {
            if let Ok(frame) = frames.recv_timeout(Duration::from_millis(20)) {
                give_back.give_back(frame.end_update());
            }
            if let Ok(found) = blocks.try_recv() {
                last = found;
            }
        }
        assert_eq!(last.len(), 1, "the waiting prompt");
        assert_eq!((last[0].top, last[0].status), (0, None));
    }

    #[test]
    fn command_blocks_can_be_turned_off_and_on_again() {
        let (session, give_back, frames) = {
            let (sink, frames) = mpsc::channel();
            let (session, give_back) = Session::spawn_with_renderer(
                sh("printf '\\033]133;A\\007$ \\033]133;B\\007'; sleep 5"),
                SIZE,
                Box::new(move |state| {
                    let _ = sink.send(state);
                }),
            )
            .expect("spawn");
            (session, give_back, frames)
        };
        let (blocks_sink, blocks) = mpsc::channel();
        session
            .set_block_sink(Box::new(move |blocks| {
                let _ = blocks_sink.send(blocks);
            }))
            .expect("sink");
        let next = || {
            let deadline = Instant::now() + TIMEOUT;
            while Instant::now() < deadline {
                if let Ok(frame) = frames.recv_timeout(Duration::from_millis(20)) {
                    give_back.give_back(frame.end_update());
                }
                if let Ok(found) = blocks.try_recv() {
                    return found.len();
                }
            }
            panic!("no blocks were sent");
        };
        assert_eq!(next(), 1);
        let mut settings = TerminalSettings {
            scrollback_lines: 1000,
            cursor_style: conch_vt::CursorStyle::Block,
            cursor_blink: false,
            option_as_alt: conch_vt::OptionAsAlt::No,
            colors: conch_vt::TerminalColors::default(),
            command_blocks: false,
            clipboard_write: true,
            clipboard_read: crate::ClipboardAccess::Ask,
        };
        session.configure(settings).expect("configure");
        assert_eq!(next(), 0, "the marks are taken away");
        settings.command_blocks = true;
        session.configure(settings).expect("configure");
        assert_eq!(next(), 1);
    }
}

#[cfg(test)]
mod clipboard_tests {
    use std::process::Command;
    use std::time::{Duration, Instant};

    use conch_vt::{ClipboardAnswer, GridSize, MouseGeometry};

    use super::{PasteOutcome, Session, TerminalSettings};
    use crate::{ClipboardAccess, ClipboardRequest, Which};

    const SIZE: GridSize = GridSize { cols: 80, rows: 24 };
    const TIMEOUT: Duration = Duration::from_secs(10);

    /// The reply to a read answered with "hello": `ESC ] 52 ; c ; aGVsbG8= BEL`, in hex.
    const HELLO: &str = "1b 5d 35 32 3b 63 3b 61 47 56 73 62 47 38 3d 07";

    fn settings(write: bool, read: ClipboardAccess) -> TerminalSettings {
        TerminalSettings {
            scrollback_lines: 1000,
            cursor_style: conch_vt::CursorStyle::Block,
            cursor_blink: false,
            option_as_alt: conch_vt::OptionAsAlt::No,
            colors: conch_vt::TerminalColors::default(),
            command_blocks: false,
            clipboard_write: write,
            clipboard_read: read,
        }
    }

    fn eventually<T>(what: &str, mut get: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(value) = get() {
                return value;
            }
            assert!(Instant::now() < deadline, "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn see(session: &Session, wanted: &str) -> String {
        eventually(wanted, || {
            Some(session.screen_text().expect("screen")).filter(|text| text.contains(wanted))
        })
    }

    /// A configured session running `script` once it's told to (after `READY`), reading
    /// without echo.
    fn started(script: &str, write: bool, read: ClipboardAccess) -> Session {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            &format!("stty raw -echo; printf READY; dd bs=1 count=1 >/dev/null 2>&1; {script}"),
        ]);
        let session = Session::spawn(command, SIZE).expect("spawn");
        see(&session, "READY");
        session.configure(settings(write, read)).expect("configure");
        session.write_input(b"g".to_vec()).expect("go");
        session
    }

    /// Prints the hex of the first `n` bytes of input after `output`.
    fn replies(output: &str, n: u32) -> String {
        format!(
            "printf '{output}'; dd bs=1 count={n} 2>/dev/null | od -An -tx1 | tr -s ' '; sleep 5"
        )
    }

    fn request(session: &Session) -> ClipboardRequest {
        eventually("a request", || session.clipboard_request())
    }

    fn hello() -> ClipboardAnswer {
        ClipboardAnswer::Allow {
            text: "hello".to_owned(),
            remember: false,
        }
    }

    const QUERY: &str = "\\033]52;c;?\\007";

    #[test]
    fn a_programs_write_waits_for_the_app() {
        let session = started(
            "printf '\\033]52;c;aGVsbG8=\\007DONE'; sleep 5",
            true,
            ClipboardAccess::Ask,
        );
        see(&session, "DONE");
        assert_eq!(session.take_clipboard_write().as_deref(), Some("hello"));
        assert_eq!(session.take_clipboard_write(), None);
    }

    #[test]
    fn a_denied_write_is_dropped() {
        let session = started(
            "printf '\\033]52;c;aGVsbG8=\\007DONE'; sleep 5",
            false,
            ClipboardAccess::Ask,
        );
        see(&session, "DONE");
        assert_eq!(session.take_clipboard_write(), None);
    }

    #[test]
    fn a_read_is_answered_by_the_app() {
        let session = started(&replies(QUERY, 16), true, ClipboardAccess::Ask);
        let request = request(&session);
        assert!(request.ask);
        session.answer_clipboard(request.id, hello());
        see(&session, HELLO);
    }

    #[test]
    fn a_refused_read_gets_an_empty_clipboard() {
        let session = started(&replies(QUERY, 8), true, ClipboardAccess::Ask);
        session.answer_clipboard(request(&session).id, ClipboardAnswer::Deny);
        see(&session, "1b 5d 35 32 3b 63 3b 07");
    }

    #[test]
    fn a_denied_setting_answers_without_the_app() {
        let session = started(&replies(QUERY, 8), true, ClipboardAccess::Deny);
        see(&session, "1b 5d 35 32 3b 63 3b 07");
        assert!(session.clipboard_request().is_none());
    }

    #[test]
    fn nothing_waits_on_the_io_thread_while_a_read_is_pending() {
        let session = started(&replies(QUERY, 16), true, ClipboardAccess::Ask);
        let request = request(&session);
        let started = Instant::now();
        assert_eq!(
            session.paste("x".to_owned(), false).expect("paste"),
            PasteOutcome::Busy
        );
        assert_eq!(session.selection_text().expect("selection"), None);
        assert_eq!(session.command_text(Which::Last).expect("command"), None);
        let geometry = MouseGeometry {
            width: 800,
            height: 480,
            cell_width: 10,
            cell_height: 20,
            padding: 0,
        };
        assert_eq!(session.link_at(1.0, 1.0, geometry).expect("link"), None);
        assert!(started.elapsed() < Duration::from_millis(400), "no waiting");
        session.answer_clipboard(request.id, hello());
        see(&session, HELLO);
    }

    #[test]
    fn closing_a_session_with_a_pending_read_does_not_hang() {
        let session = started(&replies(QUERY, 16), true, ClipboardAccess::Ask);
        request(&session);
        let (done, dropped) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(session);
            let _ = done.send(());
        });
        dropped.recv_timeout(TIMEOUT).expect("drop returned");
    }

    #[test]
    fn a_program_that_asked_for_paste_events_gets_one() {
        // The first bytes of the event: `ESC ] 5522 ;`.
        let session = started(&replies("\\033[?5522hGO", 7), true, ClipboardAccess::Ask);
        see(&session, "GO");
        assert_eq!(
            session.paste("a\nb".to_owned(), false).expect("paste"),
            PasteOutcome::Pasted,
            "no text is written, so nothing to confirm"
        );
        see(&session, "1b 5d 35 35 32 32 3b");
    }

    #[test]
    fn a_program_reads_what_was_pasted_without_the_app() {
        // Takes the one-time password from the event, reads with it, and prints the replies.
        let mut command = Command::new("/bin/bash");
        command.args([
            "-c",
            "stty raw -echo; printf '\\033[?5522hGO'; \
             while read -r -d '\\' packet; do \
               case $packet in *pw=*) pw=${packet#*pw=}; pw=${pw%%[!A-Za-z0-9+/=]*};; esac; \
               case $packet in *status=DONE*) break;; esac; \
             done; \
             printf '\\033]5522;type=read:pw=%s:name=UGFzdGUgZXZlbnQ=;dGV4dC9wbGFpbg==\\033\\\\' \"$pw\"; \
             while read -r -d '\\' packet; do printf '%s' \"$packet\" | tr -d '\\033\\007'; done",
        ]);
        let session = Session::spawn(command, SIZE).expect("spawn");
        session
            .configure(settings(true, ClipboardAccess::Ask))
            .expect("configure");
        see(&session, "GO");
        session.paste("pasted".to_owned(), false).expect("paste");
        // "pasted" in base64, and no request for the app to answer from the live clipboard.
        eventually("the pasted text", || {
            let screen = session.screen_text().expect("screen").replace('\n', "");
            screen.contains("cGFzdGVk").then_some(())
        });
        assert!(session.clipboard_request().is_none());
    }

    #[test]
    fn with_reads_denied_a_paste_stays_text() {
        let session = started(&replies("\\033[?5522hGO", 2), true, ClipboardAccess::Deny);
        see(&session, "GO");
        session.paste("hi".to_owned(), false).expect("paste");
        see(&session, "68 69");
    }

    #[test]
    fn paste_events_a_program_left_on_are_turned_off_for_the_shell() {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "set -m; sh -c 'printf \"\\033[?5522h\"; sleep 0.5'; printf READY; read x; \
             stty raw -echo; printf GO; dd bs=1 count=2 2>/dev/null | od -An -tx1; sleep 5",
        ]);
        let session = Session::spawn(command, SIZE).expect("spawn");
        session
            .configure(settings(true, ClipboardAccess::Ask))
            .expect("configure");
        see(&session, "READY");
        session.write_input(b"\r".to_vec()).expect("input");
        see(&session, "GO");
        session.paste("hi".to_owned(), false).expect("paste");
        let dump = eventually("the bytes", || {
            let dump: String = session
                .screen_text()
                .expect("screen")
                .split_whitespace()
                .collect();
            (dump.contains("GO6869") || dump.contains("GO1b5d")).then_some(dump)
        });
        assert!(dump.contains("GO6869"), "pasted as text: {dump}");
    }
}
