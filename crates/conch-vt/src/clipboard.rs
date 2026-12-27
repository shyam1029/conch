//! Programs' access to the clipboard (OSC 52, iTerm2's OSC 1337 Copy and the kitty clipboard
//! protocol, OSC 5522), as libghostty-vt reports it.

use std::ffi::c_void;
use std::fmt;
use std::mem::size_of;
use std::ptr;

use conch_vt_sys as sys;

use crate::terminal::{Callbacks, program_text};
use crate::{Error, Terminal};

/// The most bytes a program may put on the clipboard at once (1 MiB).
pub const MAX_CLIPBOARD_WRITE_BYTES: usize = 1024 * 1024;

/// A program asking what's on the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardRead {
    /// What it calls itself (kitty protocol), without control characters; often empty.
    pub name: String,
    /// The answer may be remembered for this program ([`ClipboardAnswer::Allow::remember`]).
    pub can_remember: bool,
    /// The person already allowed it: they just pasted, or an earlier answer was remembered.
    pub granted: bool,
    /// Only the kinds of content are wanted, not the content.
    pub list_only: bool,
}

/// The answer to a [`ClipboardRead`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardAnswer {
    /// The program may have the clipboard.
    Allow {
        /// The clipboard's text ("" if it holds none).
        text: String,
        /// Don't ask again for this program in this terminal.
        remember: bool,
    },
    /// It may not.
    Deny,
}

/// Answers a program's read while [`Terminal::write`] waits: the program's output isn't
/// processed further until it returns.
pub type ClipboardReader = Box<dyn FnMut(&ClipboardRead) -> ClipboardAnswer + Send>;

/// The longest program name kept for a prompt, in bytes.
const MAX_NAME_BYTES: usize = 128;
/// The one kind of content programs can read and write.
const TEXT: &str = "text/plain";

/// The clipboard side of a terminal's callback state.
#[derive(Default)]
pub(crate) struct Clipboard {
    write_allowed: bool,
    /// The text last written and not yet taken (the clipboard holds one thing).
    write: Option<String>,
    reader: Option<ClipboardReader>,
}

impl fmt::Debug for Clipboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Clipboard")
            .field("write_allowed", &self.write_allowed)
            .finish_non_exhaustive()
    }
}

impl Terminal {
    /// Whether programs may put text on the clipboard (no until set).
    pub fn set_clipboard_write(&mut self, allowed: bool) {
        self.callbacks_mut().clipboard.write_allowed = allowed;
    }

    /// The text a program last put on the clipboard since this was last called.
    pub fn take_clipboard_write(&mut self) -> Option<String> {
        self.callbacks_mut().clipboard.write.take()
    }

    /// Who answers programs' clipboard reads; without one they're refused.
    pub fn set_clipboard_reader(&mut self, reader: Option<ClipboardReader>) {
        self.callbacks_mut().clipboard.reader = reader;
    }

    /// Tells a program that asked for paste events (mode 5522) that the person pasted text,
    /// instead of writing the text: it then reads the clipboard, already granted. The bytes are
    /// in [`take_replies`](Self::take_replies). `false` (and nothing written) if it didn't ask.
    pub fn paste_event(&mut self) -> bool {
        if !self.dec_mode(5522) {
            return false;
        }
        let mime = sys::GhosttyString {
            ptr: TEXT.as_ptr(),
            len: TEXT.len(),
        };
        let paste = sys::GhosttyPaste {
            size: size_of::<sys::GhosttyPaste>(),
            location: sys::GHOSTTY_CLIPBOARD_LOCATION_STANDARD,
            source: sys::GHOSTTY_PASTE_SOURCE_CLIPBOARD,
            mimes: &raw const mime,
            mimes_len: 1,
            // A paste event reads no data (paste.h); this only satisfies the argument check.
            reader: sys::GhosttyMimeReader {
                read: Some(no_data),
                userdata: ptr::null_mut(),
            },
            allow_unsafe: false,
        };
        let mut pasted = false;
        // SAFETY: the handle is live and `&mut self` makes this the only call on it; `paste`,
        // `mime` and the static text live for the call, and `pasted` is a valid out location.
        // Output goes through the installed write callback, which only records it.
        let code =
            unsafe { sys::ghostty_terminal_paste(self.raw(), &raw const paste, &raw mut pasted) };
        Error::check(code).is_ok() && pasted
    }
}

/// The reader of a paste event's content, which is never asked for.
unsafe extern "C" fn no_data(
    _userdata: *mut c_void,
    _mime: sys::GhosttyString,
    _writer: sys::GhosttyWriter,
) -> bool {
    false
}

/// The library's string, borrowed.
///
/// # Safety
///
/// `text.ptr` must be readable for `text.len` bytes for `'a`, or `text.len` zero.
unsafe fn bytes<'a>(text: sys::GhosttyString) -> &'a [u8] {
    if text.ptr.is_null() || text.len == 0 {
        return &[];
    }
    // SAFETY: by this function's contract.
    unsafe { std::slice::from_raw_parts(text.ptr, text.len) }
}

/// A borrowed array of the library's, empty if NULL.
///
/// # Safety
///
/// `items` must be readable for `len` items for `'a`, or `len` zero.
unsafe fn array<'a, T>(items: *const T, len: usize) -> &'a [T] {
    if items.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: by this function's contract.
    unsafe { std::slice::from_raw_parts(items, len) }
}

fn string(text: &[u8]) -> sys::GhosttyString {
    sys::GhosttyString {
        ptr: text.as_ptr(),
        len: text.len(),
    }
}

fn is_text(mime: &[u8]) -> bool {
    mime == TEXT.as_bytes() || mime.starts_with(b"text/plain;")
}

impl Clipboard {
    /// Takes a program's write if it's allowed, is text for the standard clipboard, and fits.
    ///
    /// # Safety
    ///
    /// `write` must be the request of the callback that's running.
    unsafe fn accept(
        &mut self,
        write: &sys::GhosttyClipboardWrite,
    ) -> sys::GhosttyClipboardWriteResult {
        if !self.write_allowed {
            return sys::GHOSTTY_CLIPBOARD_WRITE_RESULT_DENIED;
        }
        // SAFETY: the array and its strings are readable until the callback returns
        // (terminal.h); what's kept is copied here.
        let text = unsafe {
            array(write.contents, write.contents_len)
                .iter()
                .find(|content| is_text(bytes(content.mime)))
                .map(|content| bytes(content.data))
        };
        // Clearing the clipboard (no contents) isn't offered either.
        let (Some(text), sys::GHOSTTY_CLIPBOARD_LOCATION_STANDARD) = (text, write.location) else {
            return sys::GHOSTTY_CLIPBOARD_WRITE_RESULT_UNSUPPORTED;
        };
        if text.len() > MAX_CLIPBOARD_WRITE_BYTES {
            return sys::GHOSTTY_CLIPBOARD_WRITE_RESULT_DENIED;
        }
        let Ok(text) = std::str::from_utf8(text) else {
            return sys::GHOSTTY_CLIPBOARD_WRITE_RESULT_INVALID_DATA;
        };
        self.write = Some(text.to_owned());
        sys::GHOSTTY_CLIPBOARD_WRITE_RESULT_SUCCESS
    }

    /// What to answer a program's read with, asking the reader if there's anything it could
    /// learn. Sends nothing: see [`ReadAnswer::send`].
    ///
    /// # Safety
    ///
    /// `read` must be the request of the callback that's running.
    unsafe fn answer(&mut self, read: &sys::GhosttyClipboardRead) -> ReadAnswer {
        let mut answer = ReadAnswer {
            result: sys::GHOSTTY_CLIPBOARD_READ_RESULT_SUCCESS,
            text: None,
            mime: None,
            remember: false,
        };
        // SAFETY: the array, its strings and the name are readable until the callback returns
        // (terminal.h).
        let (wanted, name) = unsafe {
            (
                array(read.mimes, read.mimes_len)
                    .iter()
                    .find(|&&mime| is_text(bytes(mime)))
                    .copied(),
                program_text(read.name, MAX_NAME_BYTES),
            )
        };
        answer.mime = wanted;
        let request = ClipboardRead {
            name,
            can_remember: read.can_remember,
            granted: read.granted,
            list_only: read.mimes_len == 0,
        };
        if read.location != sys::GHOSTTY_CLIPBOARD_LOCATION_STANDARD {
            answer.result = sys::GHOSTTY_CLIPBOARD_READ_RESULT_UNSUPPORTED;
        } else if wanted.is_some() || read.list {
            // Otherwise only kinds there are none of: nothing to ask about.
            match self.reader.as_mut().map(|reader| reader(&request)) {
                Some(ClipboardAnswer::Allow { text, remember }) => {
                    answer.remember = remember && read.can_remember;
                    answer.text = Some(text).filter(|text| !text.is_empty());
                }
                Some(ClipboardAnswer::Deny) | None => {
                    answer.result = sys::GHOSTTY_CLIPBOARD_READ_RESULT_DENIED;
                }
            }
        }
        answer
    }
}

/// The reply to a read, owned: sending it makes libghostty-vt write to the program through
/// [`on_write_pty`](crate::terminal), which borrows `Callbacks`, so no such borrow may be held.
struct ReadAnswer {
    result: sys::GhosttyClipboardReadResult,
    text: Option<String>,
    /// The kind of text asked for, in the request's own string.
    mime: Option<sys::GhosttyString>,
    remember: bool,
}

impl ReadAnswer {
    /// # Safety
    ///
    /// `read` must be the request of the callback that's running, the one this answers.
    unsafe fn send(&self, read: &sys::GhosttyClipboardRead) {
        let Some(reply) = read.reply else { return };
        let mut answer = sys::GhosttyClipboardReadReply {
            size: size_of::<sys::GhosttyClipboardReadReply>(),
            result: self.result,
            contents: ptr::null(),
            contents_len: 0,
            available: ptr::null(),
            available_len: 0,
            remember: self.remember,
        };
        let (content, listed);
        if let Some(text) = &self.text {
            if let Some(mime) = self.mime {
                content = sys::GhosttyClipboardContent {
                    mime,
                    data: string(text.as_bytes()),
                };
                answer.contents = &raw const content;
                answer.contents_len = 1;
            }
            if read.list {
                listed = string(TEXT.as_bytes());
                answer.available = &raw const listed;
                answer.available_len = 1;
            }
        }
        // SAFETY: called during the callback, with its request; the reply and everything it
        // points to (`content`, `listed`, `self.text`, the request's mime) live until the call
        // returns, which is all that's asked (terminal.h).
        unsafe { reply(read, &raw const answer) };
    }
}

/// libghostty-vt's clipboard-write callback (OSC 52, OSC 1337 Copy, OSC 5522).
pub(crate) unsafe extern "C" fn on_clipboard_write(
    _terminal: sys::GhosttyTerminal,
    userdata: *mut c_void,
    write: *const sys::GhosttyClipboardWrite,
) {
    if userdata.is_null() || write.is_null() {
        return;
    }
    // SAFETY: `write` is valid until this returns (terminal.h).
    let request = unsafe { &*write };
    // SAFETY: `userdata` is the live `Callbacks` pointer, used only during the exclusive
    // `Terminal` call this runs in, and `request` is this callback's. The borrow of `Callbacks`
    // ends with this statement, before the reply below can re-enter through another callback.
    let result = unsafe { (*userdata.cast::<Callbacks>()).clipboard.accept(request) };
    if let Some(reply) = request.reply {
        let answer = sys::GhosttyClipboardWriteReply {
            size: size_of::<sys::GhosttyClipboardWriteReply>(),
            result,
            remember: false,
        };
        // SAFETY: called during the callback, with its request; `answer` lives for the call.
        unsafe { reply(write, &raw const answer) };
    }
}

/// libghostty-vt's clipboard-read callback (OSC 52 `?`, OSC 5522 reads). It may block in the
/// reader; the reply has to be given before it returns.
pub(crate) unsafe extern "C" fn on_clipboard_read(
    _terminal: sys::GhosttyTerminal,
    userdata: *mut c_void,
    read: *const sys::GhosttyClipboardRead,
) {
    if userdata.is_null() || read.is_null() {
        return;
    }
    // SAFETY: `read` is valid until this returns (terminal.h).
    let request = unsafe { &*read };
    // SAFETY: as in `on_clipboard_write`: the borrow ends before the reply is sent, which
    // writes to the program through `on_write_pty` and so borrows `Callbacks` again.
    let answer = unsafe { (*userdata.cast::<Callbacks>()).clipboard.answer(request) };
    // SAFETY: the request just answered, still in its callback.
    unsafe { answer.send(request) };
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    fn terminal(allowed: bool) -> Terminal {
        let mut terminal = Terminal::new(40, 4).expect("terminal");
        terminal.set_clipboard_write(allowed);
        terminal
    }

    fn written(bytes: &[u8]) -> Option<String> {
        let mut terminal = terminal(true);
        terminal.write(bytes);
        terminal.take_clipboard_write()
    }

    #[test]
    fn a_program_can_put_text_on_the_clipboard() {
        let mut terminal = terminal(true);
        terminal.write(b"\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(terminal.take_clipboard_write().as_deref(), Some("hello"));
        assert_eq!(terminal.take_clipboard_write(), None, "taken once");
        // iTerm2's form, and the latest wins.
        terminal.write(b"\x1b]52;c;YQ==\x07\x1b]1337;Copy=:aGVsbG8=\x07");
        assert_eq!(terminal.take_clipboard_write().as_deref(), Some("hello"));
    }

    #[test]
    fn writes_are_refused_when_denied() {
        let mut off = terminal(false);
        off.write(b"\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(off.take_clipboard_write(), None);
        let mut unset = Terminal::new(40, 4).expect("terminal");
        unset.write(b"\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(unset.take_clipboard_write(), None);
    }

    #[test]
    fn only_text_for_the_standard_clipboard_is_taken() {
        assert_eq!(written(b"\x1b]52;p;aGVsbG8=\x07"), None, "primary");
        assert_eq!(written(b"\x1b]52;c;//79\x07"), None, "not UTF-8");
    }

    /// An OSC 52 write of `len` bytes (a multiple of 3).
    fn write_of(len: usize) -> Vec<u8> {
        let mut bytes = b"\x1b]52;c;".to_vec();
        bytes.extend(b"YWFh".repeat(len / 3));
        bytes.push(0x07);
        bytes
    }

    #[test]
    fn a_write_over_a_mebibyte_is_refused() {
        let under = MAX_CLIPBOARD_WRITE_BYTES / 3 * 3;
        assert_eq!(
            written(&write_of(under)).map(|text| text.len()),
            Some(under)
        );
        assert_eq!(written(&write_of(under + 3)), None);
    }

    /// A kitty clipboard write of "hello" as `mime` (base64), and the terminal's replies.
    fn kitty_write(allowed: bool, mime: &str) -> (Option<String>, String) {
        let mut terminal = terminal(allowed);
        terminal.write(
            format!(
                "\x1b]5522;type=write\x1b\\\x1b]5522;type=wdata:mime={mime};aGVsbG8=\x1b\\\
                 \x1b]5522;type=wdata\x1b\\"
            )
            .as_bytes(),
        );
        let replies = String::from_utf8(terminal.take_replies()).expect("ASCII replies");
        (terminal.take_clipboard_write(), replies)
    }

    #[test]
    fn kitty_writes_are_acknowledged() {
        let (text, reply) = kitty_write(true, "dGV4dC9wbGFpbg==");
        assert_eq!(text.as_deref(), Some("hello"));
        assert!(reply.contains("status=DONE"), "{reply:?}");
        let (text, reply) = kitty_write(false, "dGV4dC9wbGFpbg==");
        assert_eq!(text, None);
        assert!(reply.contains("status=EPERM"), "{reply:?}");
        let (text, reply) = kitty_write(true, "aW1hZ2UvcG5n");
        assert_eq!(text, None);
        assert!(reply.contains("status=ENOSYS"), "{reply:?}");
    }

    /// A terminal whose reads are answered with `answer`, and what was asked.
    fn answering(answer: ClipboardAnswer) -> (Terminal, Arc<Mutex<Vec<ClipboardRead>>>) {
        let mut terminal = terminal(true);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        terminal.set_clipboard_reader(Some(Box::new(move |read| {
            log.lock().expect("log").push(read.clone());
            answer.clone()
        })));
        (terminal, asked)
    }

    fn allow() -> ClipboardAnswer {
        ClipboardAnswer::Allow {
            text: "hello".to_owned(),
            remember: false,
        }
    }

    fn reply_to(terminal: &mut Terminal, bytes: &str) -> String {
        terminal.write(bytes.as_bytes());
        String::from_utf8(terminal.take_replies()).expect("ASCII replies")
    }

    #[test]
    fn a_read_is_answered_as_the_reader_says() {
        let (mut terminal, asked) = answering(allow());
        assert_eq!(
            reply_to(&mut terminal, "\x1b]52;c;?\x07"),
            "\x1b]52;c;aGVsbG8=\x07"
        );
        let asked = asked.lock().expect("log").clone();
        assert_eq!(asked.len(), 1);
        assert!(!asked[0].granted && !asked[0].list_only && asked[0].name.is_empty());

        let (mut terminal, _) = answering(ClipboardAnswer::Deny);
        assert_eq!(reply_to(&mut terminal, "\x1b]52;c;?\x07"), "\x1b]52;c;\x07");
    }

    #[test]
    fn without_a_reader_nothing_is_revealed() {
        let mut none = terminal(true);
        let reply = reply_to(&mut none, "\x1b]52;c;?\x07");
        assert!(!reply.contains("aGVsbG8"), "{reply:?}");
        let (mut other, asked) = answering(allow());
        let reply = reply_to(&mut other, "\x1b]52;p;?\x07");
        assert!(!reply.contains("aGVsbG8"), "primary: {reply:?}");
        assert!(asked.lock().expect("log").is_empty());
    }

    #[test]
    fn listing_what_is_there_reveals_only_that_there_is_text() {
        let (mut terminal, asked) = answering(allow());
        // "." asks for the list of types (kitty's TARGETS).
        let reply = reply_to(&mut terminal, "\x1b]5522;type=read;Lg==\x1b\\");
        assert!(asked.lock().expect("log")[0].list_only);
        assert!(reply.contains("dGV4dC9wbGFpbg"), "text/plain: {reply:?}");
        assert!(!reply.contains("aGVsbG8"), "not the text: {reply:?}");
    }

    #[test]
    fn a_program_that_asked_for_paste_events_reads_what_was_pasted() {
        let (mut terminal, asked) = answering(allow());
        assert!(!terminal.paste_event(), "mode 5522 is off");
        assert_eq!(terminal.take_replies(), b"");
        terminal.write(b"\x1b[?5522h");
        assert!(terminal.paste_event());
        let event = String::from_utf8(terminal.take_replies()).expect("ASCII");
        assert!(
            event.starts_with("\x1b]5522;type=read:status=OK"),
            "{event:?}"
        );
        assert!(!event.contains("aGVsbG8"), "{event:?}");
        // The program reads with the event's one-time password.
        let password = event
            .split("pw=")
            .nth(1)
            .and_then(|rest| rest.split([':', ';', '\x1b']).next())
            .expect("a password");
        let reply = reply_to(
            &mut terminal,
            &format!(
                "\x1b]5522;type=read:pw={password}:name=UGFzdGUgZXZlbnQ=;dGV4dC9wbGFpbg==\x1b\\"
            ),
        );
        assert!(asked.lock().expect("log")[0].granted, "no second prompt");
        assert!(reply.contains("aGVsbG8="), "{reply:?}");
    }
}
