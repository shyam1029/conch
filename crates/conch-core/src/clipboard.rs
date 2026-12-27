//! Programs' clipboard access: the text they wrote, waiting for the app, and a read waiting for
//! the app's answer.

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use conch_vt::{ClipboardAnswer, ClipboardRead};

/// How long a program's read waits for an answer before it's refused.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a paste into a program that asked for paste events (mode 5522) answers the read
/// it grants. libghostty-vt's grant itself never expires.
const PASTE_GRANT: Duration = Duration::from_secs(5);

/// How often a caller waiting for the IO thread looks for a read holding it.
const HELD_CHECK: Duration = Duration::from_millis(20);

/// After a refusal (or no answer), reads that would ask the person again are refused without
/// asking for this long, so a program repeating its request can't keep the prompt up.
const QUIET_AFTER_REFUSAL: Duration = Duration::from_secs(10);

/// What programs may do when they ask to read the clipboard (`clipboard-read`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipboardAccess {
    /// Ask the person each time.
    Ask,
    /// Give it without asking.
    Allow,
    /// Refuse.
    #[default]
    Deny,
}

/// A program's read of the clipboard, waiting for the app's answer
/// (see [`crate::Session::answer_clipboard`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardRequest {
    /// Names this request: an answer only counts for the one it was shown for.
    pub id: u64,
    /// What the program calls itself; often empty.
    pub program: String,
    /// The person may choose not to be asked again for this program (it gave a name and a
    /// password).
    pub can_remember: bool,
    /// Ask the person; otherwise answer with the clipboard straight away.
    pub ask: bool,
}

#[derive(Debug)]
struct Waiting {
    request: ClipboardRequest,
    answer: Option<ClipboardAnswer>,
}

#[derive(Debug)]
struct State {
    access: ClipboardAccess,
    write: Option<String>,
    waiting: Option<Waiting>,
    last_id: u64,
    closed: bool,
    timeout: Duration,
    /// How long a paste answers the reads it granted, and the latest paste with its deadline.
    grant: Duration,
    paste: Option<(String, Instant)>,
    /// Pastes whose one-time password no read has used (as far as can be told).
    unused_pastes: u32,
    /// The programs the person ticked "Always allow" for.
    always: HashSet<String>,
    /// How long after a refusal the person isn't asked again, and when the last one was.
    quiet: Duration,
    refused: Option<Instant>,
}

/// Shared by a session, its IO thread (which blocks in [`Clipboard::read`]) and its reader.
#[derive(Debug)]
pub(crate) struct Clipboard {
    state: Mutex<State>,
    changed: Condvar,
}

impl Default for Clipboard {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                access: ClipboardAccess::default(),
                write: None,
                waiting: None,
                last_id: 0,
                closed: false,
                timeout: ANSWER_TIMEOUT,
                grant: PASTE_GRANT,
                paste: None,
                unused_pastes: 0,
                always: HashSet::new(),
                quiet: QUIET_AFTER_REFUSAL,
                refused: None,
            }),
            changed: Condvar::new(),
        }
    }
}

impl Clipboard {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The `clipboard-read` setting in effect.
    pub(crate) fn access(&self) -> ClipboardAccess {
        self.state().access
    }

    pub(crate) fn set_access(&self, access: ClipboardAccess) {
        self.state().access = access;
    }

    /// A paste was announced to the program as a paste event: for [`PASTE_GRANT`] the read it
    /// grants gets this text.
    pub(crate) fn pasted(&self, text: String) {
        let mut state = self.state();
        let deadline = Instant::now() + state.grant;
        state.paste = Some((text, deadline));
        state.unused_pastes = state.unused_pastes.saturating_add(1);
    }

    /// Waits up to `limit` for the IO thread's `answer`: `None` if none came, or as soon as a
    /// read holds that thread (the caller is usually the main thread, which has to answer it).
    pub(crate) fn wait_unless_held<T>(
        &self,
        answer: &Receiver<T>,
        limit: Duration,
    ) -> Result<Option<T>, RecvTimeoutError> {
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match answer.recv_timeout(left.min(HELD_CHECK)) {
                Ok(answer) => return Ok(Some(answer)),
                Err(RecvTimeoutError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(RecvTimeoutError::Timeout) => {
                    if self.pending() || left <= HELD_CHECK {
                        return Ok(None);
                    }
                }
            }
        }
    }

    /// Keeps a program's write until the app takes it; a newer one replaces it, as it would on
    /// the clipboard.
    pub(crate) fn wrote(&self, text: String) {
        self.state().write = Some(text);
    }

    pub(crate) fn take_write(&self) -> Option<String> {
        self.state().write.take()
    }

    /// The read waiting for an answer, if any.
    pub(crate) fn request(&self) -> Option<ClipboardRequest> {
        let state = self.state();
        state
            .waiting
            .as_ref()
            .filter(|waiting| waiting.answer.is_none() && !state.closed)
            .map(|waiting| waiting.request.clone())
    }

    /// Whether the IO thread is held by a read: nothing it's asked is answered meanwhile.
    pub(crate) fn pending(&self) -> bool {
        self.state().waiting.is_some()
    }

    /// Answers request `id`; nothing if it's no longer the one waiting.
    pub(crate) fn answer(&self, id: u64, answer: ClipboardAnswer) {
        if let Some(waiting) = &mut self.state().waiting
            && waiting.request.id == id
            && waiting.answer.is_none()
        {
            waiting.answer = Some(answer);
            self.changed.notify_all();
        }
    }

    /// The session is ending: the waiting read is refused, and any later one.
    pub(crate) fn close(&self) {
        self.state().closed = true;
        self.changed.notify_all();
    }

    /// Blocks while a read is waiting (the reader thread: output would pile up unread by the
    /// IO thread otherwise; this way the program is held back by the pseudo-terminal).
    pub(crate) fn wait_until_idle(&self) {
        let _state = self
            .changed
            .wait_while(self.state(), |state| {
                state.waiting.is_some() && !state.closed
            })
            .unwrap_or_else(PoisonError::into_inner);
    }

    /// A program's read, on the IO thread. A read granted by a recent paste gets the pasted
    /// text, never the clipboard as it is now. Otherwise waits for the app's answer (which reads
    /// the clipboard even when nobody is asked: that belongs on its main thread), refusing after
    /// [`ANSWER_TIMEOUT`].
    pub(crate) fn read(&self, read: &ClipboardRead) -> ClipboardAnswer {
        let mut state = self.state();
        if state.closed || state.access == ClipboardAccess::Deny {
            return ClipboardAnswer::Deny;
        }
        if read.granted
            && !read.list_only
            && let Some((text, deadline)) = &state.paste
            && Instant::now() < *deadline
        {
            let text = text.clone();
            state.unused_pastes = state.unused_pastes.saturating_sub(1);
            return ClipboardAnswer::Allow {
                text,
                remember: false,
            };
        }
        // libghostty-vt's `granted` only says the password is one it knows: a paste's (used
        // under any name, however late) or a remembered one. So not asking takes the person's
        // own tick for this name too, and no paste password left over.
        let always = read.granted && state.unused_pastes == 0 && state.always.contains(&read.name);
        // Not asked either for only whether there's text at all.
        let ask = state.access == ClipboardAccess::Ask && !always && !read.list_only;
        // One question at a time, and none right after a refusal.
        let quiet = state
            .refused
            .is_some_and(|refused| refused.elapsed() < state.quiet);
        if state.waiting.is_some() || (ask && quiet) {
            return ClipboardAnswer::Deny;
        }
        state.last_id += 1;
        let request = ClipboardRequest {
            id: state.last_id,
            program: read.name.clone(),
            can_remember: read.can_remember && !read.name.is_empty(),
            ask,
        };
        state.waiting = Some(Waiting {
            request,
            answer: None,
        });
        let timeout = state.timeout;
        let (mut state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| {
                !state.closed
                    && state
                        .waiting
                        .as_ref()
                        .is_some_and(|waiting| waiting.answer.is_none())
            })
            .unwrap_or_else(PoisonError::into_inner);
        let answer = state.waiting.take().and_then(|waiting| waiting.answer);
        let answer = answer.unwrap_or(ClipboardAnswer::Deny);
        match answer {
            ClipboardAnswer::Deny if ask => state.refused = Some(Instant::now()),
            ClipboardAnswer::Allow { remember: true, .. }
                if read.can_remember && !read.name.is_empty() =>
            {
                state.always.insert(read.name.clone());
            }
            _ => {}
        }
        // The reader goes on.
        self.changed.notify_all();
        answer
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use super::*;

    fn asked(granted: bool, list_only: bool) -> ClipboardRead {
        ClipboardRead {
            name: "tmux".to_owned(),
            can_remember: true,
            granted,
            list_only,
        }
    }

    fn allow(text: &str) -> ClipboardAnswer {
        ClipboardAnswer::Allow {
            text: text.to_owned(),
            remember: false,
        }
    }

    fn clipboard(access: ClipboardAccess) -> Arc<Clipboard> {
        let clipboard = Arc::new(Clipboard::default());
        clipboard.set_access(access);
        clipboard
    }

    /// Reads on another thread, as the IO thread does.
    fn read(
        clipboard: &Arc<Clipboard>,
        read: ClipboardRead,
    ) -> thread::JoinHandle<ClipboardAnswer> {
        let clipboard = Arc::clone(clipboard);
        thread::spawn(move || clipboard.read(&read))
    }

    fn request(clipboard: &Clipboard) -> ClipboardRequest {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(request) = clipboard.request() {
                return request;
            }
            assert!(Instant::now() < deadline, "no request");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_read_waits_for_the_answer_to_its_own_request() {
        let clipboard = clipboard(ClipboardAccess::Ask);
        let waiting = read(&clipboard, asked(false, false));
        let first = request(&clipboard);
        assert!(first.ask && first.can_remember && first.program == "tmux");
        assert!(clipboard.pending());
        clipboard.answer(first.id + 1, allow("not for this one"));
        assert!(clipboard.request().is_some(), "still waiting");
        clipboard.answer(first.id, allow("secret"));
        assert_eq!(waiting.join().expect("read"), allow("secret"));
        assert!(!clipboard.pending() && clipboard.request().is_none());
    }

    #[test]
    fn only_an_ungranted_read_of_content_under_ask_prompts() {
        for (access, granted, list_only, ask) in [
            (ClipboardAccess::Ask, false, false, true),
            (ClipboardAccess::Ask, true, false, true),
            (ClipboardAccess::Ask, false, true, false),
            (ClipboardAccess::Allow, false, false, false),
        ] {
            let clipboard = clipboard(access);
            let waiting = read(&clipboard, asked(granted, list_only));
            let request = request(&clipboard);
            assert_eq!(request.ask, ask, "{access:?} {granted} {list_only}");
            clipboard.answer(request.id, ClipboardAnswer::Deny);
            waiting.join().expect("read");
        }
    }

    #[test]
    fn a_denied_read_never_reaches_the_app() {
        let clipboard = clipboard(ClipboardAccess::Deny);
        assert_eq!(clipboard.read(&asked(true, false)), ClipboardAnswer::Deny);
        assert!(clipboard.request().is_none());
    }

    #[test]
    fn an_unanswered_read_is_refused_after_the_timeout() {
        let clipboard = clipboard(ClipboardAccess::Ask);
        clipboard.state().timeout = Duration::from_millis(50);
        let started = Instant::now();
        assert_eq!(clipboard.read(&asked(false, false)), ClipboardAnswer::Deny);
        assert!(started.elapsed() >= Duration::from_millis(50));
        assert!(!clipboard.pending() && clipboard.request().is_none());
    }

    #[test]
    fn closing_refuses_the_waiting_read_and_later_ones() {
        let clipboard = clipboard(ClipboardAccess::Ask);
        let waiting = read(&clipboard, asked(false, false));
        request(&clipboard);
        let idle = {
            let clipboard = Arc::clone(&clipboard);
            thread::spawn(move || clipboard.wait_until_idle())
        };
        thread::sleep(Duration::from_millis(20));
        assert!(!idle.is_finished(), "the reader holds back meanwhile");
        clipboard.close();
        assert_eq!(waiting.join().expect("read"), ClipboardAnswer::Deny);
        idle.join().expect("idle");
        assert_eq!(clipboard.read(&asked(false, false)), ClipboardAnswer::Deny);
    }

    /// Asks, and has the person answer; what the program got.
    fn answered(clipboard: &Arc<Clipboard>, answer: ClipboardAnswer) -> ClipboardAnswer {
        let waiting = read(clipboard, asked(false, false));
        clipboard.answer(request(clipboard).id, answer);
        waiting.join().expect("read")
    }

    #[test]
    fn a_refusal_is_not_asked_about_again_for_a_while() {
        let clipboard = clipboard(ClipboardAccess::Ask);
        clipboard.state().quiet = Duration::from_millis(300);
        assert_eq!(
            answered(&clipboard, ClipboardAnswer::Deny),
            ClipboardAnswer::Deny
        );
        let started = Instant::now();
        assert_eq!(clipboard.read(&asked(false, false)), ClipboardAnswer::Deny);
        assert!(started.elapsed() < Duration::from_millis(200), "not asked");
        assert!(clipboard.request().is_none());
        // What needs no asking still works: the person just pasted.
        clipboard.pasted("pasted".to_owned());
        assert_eq!(clipboard.read(&asked(true, false)), allow("pasted"));
        thread::sleep(Duration::from_millis(350));
        assert_eq!(answered(&clipboard, allow("yes")), allow("yes"));
        // Allowing doesn't quieten anything.
        assert_eq!(answered(&clipboard, allow("again")), allow("again"));
    }

    #[test]
    fn no_answer_in_time_counts_as_a_refusal() {
        let clipboard = clipboard(ClipboardAccess::Ask);
        clipboard.state().timeout = Duration::from_millis(50);
        assert_eq!(clipboard.read(&asked(false, false)), ClipboardAnswer::Deny);
        clipboard.state().timeout = Duration::from_secs(5);
        let started = Instant::now();
        assert_eq!(clipboard.read(&asked(false, false)), ClipboardAnswer::Deny);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "not asked again"
        );
    }

    #[test]
    fn a_second_read_while_one_waits_is_refused_at_once() {
        let clipboard = clipboard(ClipboardAccess::Ask);
        let waiting = read(&clipboard, asked(false, false));
        let first = request(&clipboard);
        assert_eq!(clipboard.read(&asked(false, false)), ClipboardAnswer::Deny);
        assert_eq!(clipboard.request().map(|r| r.id), Some(first.id));
        clipboard.answer(first.id, allow("first"));
        assert_eq!(waiting.join().expect("read"), allow("first"));
    }

    #[test]
    fn a_paste_grants_only_what_was_pasted_and_only_briefly() {
        let clipboard = clipboard(ClipboardAccess::Ask);
        clipboard.state().grant = Duration::from_millis(100);
        clipboard.pasted("pasted".to_owned());
        // Answered here: the app is never asked, so it can't read the live clipboard.
        assert_eq!(clipboard.read(&asked(true, false)), allow("pasted"));
        assert!(clipboard.request().is_none() && !clipboard.pending());
        // Without libghostty's grant, the paste gives nothing away.
        let waiting = read(&clipboard, asked(false, false));
        let ungranted = request(&clipboard);
        assert!(ungranted.ask);
        clipboard.answer(ungranted.id, allow("x"));
        waiting.join().expect("read");
        thread::sleep(Duration::from_millis(150));
        let waiting = read(&clipboard, asked(true, false));
        let late = request(&clipboard);
        assert!(late.ask, "the paste is too long ago");
        clipboard.answer(late.id, ClipboardAnswer::Deny);
        assert_eq!(waiting.join().expect("read"), ClipboardAnswer::Deny);
    }

    #[test]
    fn always_allow_is_the_persons_choice_for_that_program() {
        let clipboard = clipboard(ClipboardAccess::Ask);
        let remember = ClipboardAnswer::Allow {
            text: "x".to_owned(),
            remember: true,
        };
        assert_eq!(answered(&clipboard, remember.clone()), remember);
        let prompts = |read_request: ClipboardRead| {
            let waiting = read(&clipboard, read_request);
            let request = request(&clipboard);
            clipboard.answer(request.id, allow("x"));
            waiting.join().expect("read");
            request.ask
        };
        assert!(
            !prompts(asked(true, false)),
            "ticked, and the password matched"
        );
        assert!(prompts(asked(false, false)), "anyone can claim the name");
        let other = ClipboardRead {
            name: "vim".to_owned(),
            ..asked(true, false)
        };
        assert!(prompts(other), "another program");
        // libghostty grants a paste's unused password under any name, at any later time: the
        // program may be claiming the ticked one.
        clipboard.state().grant = Duration::ZERO;
        clipboard.pasted("pasted".to_owned());
        assert!(
            prompts(asked(true, false)),
            "a paste's password may be unused"
        );
    }

    #[test]
    fn a_program_without_a_name_cannot_be_remembered() {
        let clipboard = clipboard(ClipboardAccess::Ask);
        let unnamed = ClipboardRead {
            name: String::new(),
            ..asked(false, false)
        };
        let waiting = read(&clipboard, unnamed);
        let request = request(&clipboard);
        assert!(!request.can_remember);
        clipboard.answer(request.id, ClipboardAnswer::Deny);
        waiting.join().expect("read");
    }

    #[test]
    fn waiting_for_the_io_thread_stops_when_a_read_holds_it() {
        let clipboard = clipboard(ClipboardAccess::Ask);
        let (_reply, answer) = std::sync::mpsc::channel::<()>();
        let waiting = {
            let clipboard = Arc::clone(&clipboard);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                clipboard.read(&asked(false, false))
            })
        };
        let started = Instant::now();
        let got = clipboard.wait_unless_held(&answer, Duration::from_secs(5));
        assert_eq!(got, Ok(None));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "gave up at once"
        );
        clipboard.close();
        waiting.join().expect("read");
    }

    #[test]
    fn the_latest_write_waits_to_be_taken() {
        let clipboard = Clipboard::default();
        clipboard.wrote("a".to_owned());
        clipboard.wrote("b".to_owned());
        assert_eq!(clipboard.take_write().as_deref(), Some("b"));
        assert_eq!(clipboard.take_write(), None);
    }
}
