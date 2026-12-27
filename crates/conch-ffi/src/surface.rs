//! `TerminalSurface`: one terminal in a window. The Swift view creates it with its
//! `CAMetalLayer`; it starts the shell (a [`Session`]) and a render thread drawing into the
//! layer, and the view forwards size, visibility and focus changes to it. All its methods are
//! called on the main thread; the work happens on the session's and render thread's own threads.

use std::collections::VecDeque;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};

use conch_core::{
    ClipboardRequest, Event, FinishedCommand, PasteOutcome, ScrollAccumulator, ScrollEvent,
    Session, ViewScroll, Which, format_duration,
};
use conch_font::{CellMetrics, CoreTextSource, FontSet, GlyphCache, GlyphSource};
use conch_render::{
    BlinkTimer, Frame, GpuContext, GpuError, LayerSurface, RenderConfig, RenderMsg, RenderSender,
    RenderThread, Surface, grid_for, padding_px, render_channel, sane_scale,
};
use conch_vt::{
    ClipboardAnswer, DesktopNotification, Key, KeyAction, KeyEvent, Mods, MouseAction, MouseButton,
    MouseEvent, MouseGeometry, is_text_char,
};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_quartz_core::CAMetalLayer;

use crate::ffi::{CursorRect, ScrollPosition};

/// The terminal's font: the config's family, and its size unless changed for this terminal with
/// ⌘+ / ⌘−. Shared with the render thread's font factory, which reads it when it builds fonts.
#[derive(Debug, Clone, PartialEq)]
struct FontSpec {
    family: String,
    points: f64,
}

/// Text sizes a terminal can be set to (⌘+ / ⌘−), in points; the config allows the same range.
const FONT_POINTS_RANGE: std::ops::RangeInclusive<f64> = 4.0..=200.0;
/// Sizes closer than this (in points) count as the same.
const SAME_SIZE: f64 = 1e-6;

/// The font, size and padding from the config in effect, for a terminal started with
/// `profile` ("" for the top-level settings).
fn configured_font(profile: &str) -> (FontSpec, f64) {
    let (family, points, padding) = crate::config::profile_font(profile);
    (FontSpec { family, points }, padding)
}

/// Counters the render thread updates and the main thread reads.
#[derive(Debug, Default)]
struct Stats {
    frames_presented: AtomicU64,
    columns: AtomicU16,
    rows: AtomicU16,
    /// The cursor cell's `[x, y, width, height]` in pixels (as `f32` bits) in the last frame.
    cursor_cell: [AtomicU32; 4],
    /// The drawable's size in pixels (set by the render thread on resize).
    drawable: [AtomicU32; 2],
    /// One cell's size in pixels (set when the grid size is reported).
    cell: [AtomicU32; 2],
    /// The backing scale factor last sent (`f64` bits; 0 before the first resize).
    scale: AtomicU64,
    /// The padding in points (`f64` bits), as the render thread uses it.
    padding_pt: AtomicU64,
}

impl Stats {
    /// The geometry mouse positions are interpreted with.
    fn geometry(&self) -> MouseGeometry {
        let load = |slot: &AtomicU32| slot.load(Ordering::Relaxed);
        MouseGeometry {
            width: load(&self.drawable[0]),
            height: load(&self.drawable[1]),
            cell_width: load(&self.cell[0]),
            cell_height: load(&self.cell[1]),
            padding: padding_px(
                f64::from_bits(self.padding_pt.load(Ordering::Relaxed)),
                self.scale(),
            ),
        }
    }

    fn scale(&self) -> f64 {
        sane_scale(f64::from_bits(self.scale.load(Ordering::Relaxed)))
    }
}

/// A [`LayerSurface`] that counts presented frames (for the app's smoke test and diagnostics).
struct CountingSurface {
    inner: LayerSurface,
    stats: Arc<Stats>,
}

impl Surface for CountingSurface {
    fn resize(&mut self, width: u32, height: u32) {
        self.stats.drawable[0].store(width, Ordering::Relaxed);
        self.stats.drawable[1].store(height, Ordering::Relaxed);
        self.inner.resize(width, height);
    }

    fn draw<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
    ) -> Result<bool, GpuError> {
        let drawn = self.inner.draw(frame, glyphs)?;
        if drawn {
            self.stats.frames_presented.fetch_add(1, Ordering::Relaxed);
        }
        // No cursor on screen: zero, rather than keeping a position that no longer applies.
        let cell = frame.cursor_cell.unwrap_or_default();
        for (slot, value) in self.stats.cursor_cell.iter().zip(cell) {
            slot.store(value.to_bits(), Ordering::Relaxed);
        }
        Ok(drawn)
    }
}

/// A command that finished, for the app to tell the person about.
#[derive(Debug)]
pub struct FinishedNotice(FinishedCommand);

impl FinishedNotice {
    /// Its command line, or "" if it couldn't be read.
    pub fn command(&self) -> String {
        self.0.command.clone().unwrap_or_default()
    }

    /// Its exit status, if the shell sent one.
    pub fn exit_code(&self) -> Option<i32> {
        self.0.exit_code
    }

    /// How long it ran, in seconds.
    pub fn seconds(&self) -> f64 {
        self.0.duration.as_secs_f64()
    }

    /// How long it ran, as shown beside it.
    pub fn duration_text(&self) -> String {
        format_duration(self.0.duration)
    }
}

/// A notification a program asked for.
#[derive(Debug)]
pub struct ProgramNotification(DesktopNotification);

impl ProgramNotification {
    /// Its title, or "".
    pub fn title(&self) -> String {
        self.0.title.clone()
    }

    /// Its message.
    pub fn body(&self) -> String {
        self.0.body.clone()
    }
}

/// A program's read of the clipboard, waiting for the app's answer.
#[derive(Debug)]
pub struct ClipboardPrompt(ClipboardRequest);

impl ClipboardPrompt {
    /// Names the request in the answer.
    pub fn id(&self) -> u64 {
        self.0.id
    }

    /// What the program calls itself, or "".
    pub fn program(&self) -> String {
        self.0.program.clone()
    }

    /// Whether the person may choose not to be asked again for this program.
    pub fn can_remember(&self) -> bool {
        self.0.can_remember
    }

    /// Whether to ask the person; otherwise answer with the clipboard straight away.
    pub fn ask(&self) -> bool {
        self.0.ask
    }
}

/// A link on screen: where it points and, for a hyperlink, the text it shows.
#[derive(Debug)]
pub struct LinkTarget(conch_vt::Link);

impl LinkTarget {
    /// Where it points.
    pub fn url(&self) -> String {
        self.0.url.clone()
    }

    /// A hyperlink's visible text; `None` for a URL written as text.
    pub fn shown(&self) -> Option<String> {
        self.0.shown.clone()
    }
}

/// Where a search's matches are (see `conch_core::SearchMarks`).
#[derive(Debug)]
pub struct MarkList(conch_core::SearchMarks);

impl MarkList {
    /// Changes whenever the marks do.
    pub fn generation(&self) -> u64 {
        self.0.generation
    }

    /// Rows in the scrollback and screen.
    pub fn total(&self) -> u64 {
        self.0.total_rows
    }

    /// The selected match's row, or -1.
    pub fn selected(&self) -> i64 {
        self.0.selected.map_or(-1, i64::from)
    }

    /// The rows with a match, ascending.
    pub fn rows(&self) -> Vec<u32> {
        self.0.rows.to_vec()
    }
}

/// A running terminal.
struct Running {
    // Order matters: fields drop in order, so the render thread stops before the session (which
    // ends the shell).
    render: RenderThread,
    sender: RenderSender,
    session: Session,
    exit_code: Option<i32>,
    scroll: ScrollAccumulator,
    /// Sideways scrolling, added up separately.
    sideways: ScrollAccumulator,
    /// The font the render thread builds (see [`FontSpec`]).
    font: Arc<std::sync::Mutex<FontSpec>>,
    /// The size set for this terminal with ⌘+ / ⌘−, if any (it outlives config reloads).
    size_override: Option<f64>,
    /// The padding in effect, in points.
    padding_pt: f64,
    /// The profile this terminal started with ("" for the top-level settings).
    profile: String,
    /// Taken from the session, not yet handed to the app.
    finished: VecDeque<FinishedCommand>,
    notifications: VecDeque<DesktopNotification>,
}

/// One terminal drawn into a view's `CAMetalLayer`.
pub struct TerminalSurface {
    running: Result<Running, String>,
    stats: Arc<Stats>,
    /// Why something other than what was asked for started (see [`start_notice`](Self::start_notice)).
    notice: String,
}

impl std::fmt::Debug for TerminalSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalSurface")
            .field("stats", &self.stats)
            .field("error", &self.running.as_ref().err())
            .finish_non_exhaustive()
    }
}

impl TerminalSurface {
    /// Starts the user's login shell drawing into the layer at `layer_ptr`, sized `width_px` ×
    /// `height_px` pixels at `scale` pixels per point. Never fails: a problem (including a null
    /// pointer) is reported by [`start_error`](Self::start_error).
    ///
    /// # Safety
    ///
    /// `layer_ptr` must be 0 or the address of a live `CAMetalLayer` (Swift:
    /// `UInt(bitPattern: Unmanaged.passUnretained(layer).toOpaque())`), and this must be called
    /// on the main thread. The surface takes its own reference to the layer.
    pub unsafe fn from_layer_pointer(
        layer_ptr: usize,
        width_px: u32,
        height_px: u32,
        scale: f64,
        profile: &str,
        folder: &str,
    ) -> Self {
        if layer_ptr == 0 {
            return Self::failed("no layer to draw into".to_owned());
        }
        // The layer is configured here, and its owner relies on that happening on the main
        // thread (see `LayerSurface`): checked rather than assumed.
        if MainThreadMarker::new().is_none() {
            return Self::failed("the terminal must be created on the main thread".to_owned());
        }
        // SAFETY: by this function's contract the address is 0 (`retain` then returns `None`)
        // or a live `CAMetalLayer`; `retain` takes a +1 reference, so the layer stays alive as
        // long as the surface needs it, whatever its owner does afterwards.
        let layer = unsafe { Retained::retain(std::ptr::with_exposed_provenance_mut(layer_ptr)) };
        match layer {
            Some(layer) => Self::start_profile(layer, width_px, height_px, scale, profile, folder),
            None => Self::failed("no layer to draw into".to_owned()),
        }
    }

    /// Starts `command` drawing into `layer`, with the top-level settings. Call on the main
    /// thread (it configures the layer).
    pub fn start_with(
        layer: Retained<CAMetalLayer>,
        width_px: u32,
        height_px: u32,
        scale: f64,
        command: Command,
    ) -> Self {
        Self::start_with_profile(layer, width_px, height_px, scale, command, "")
    }

    /// Starts `command` drawing into `layer`, with `profile`'s settings (font, theme). Call on
    /// the main thread (it configures the layer).
    pub fn start_with_profile(
        layer: Retained<CAMetalLayer>,
        width_px: u32,
        height_px: u32,
        scale: f64,
        command: Command,
        profile: &str,
    ) -> Self {
        let stats = Arc::new(Stats::default());
        let running = start(layer, width_px, height_px, scale, command, profile, &stats);
        Self {
            running,
            stats,
            notice: String::new(),
        }
    }

    fn failed(message: String) -> Self {
        Self {
            running: Err(message),
            stats: Arc::new(Stats::default()),
            notice: String::new(),
        }
    }

    /// Why the terminal couldn't start, or `None` if it's running.
    pub fn start_error(&self) -> Option<String> {
        self.running.as_ref().err().cloned()
    }

    /// Starts what `profile` runs ("" for the top-level settings) drawing into `layer`, in
    /// `folder` if it's an existing folder (a restored terminal's; "" for the profile's, which
    /// is also used if `folder` can't be entered). If the
    /// profile's own program can't start, the login shell starts instead (with the profile's
    /// other settings) and [`start_notice`](Self::start_notice) says why, so a broken profile
    /// never leaves a window without a terminal. Call on the main thread.
    pub fn start_profile(
        layer: Retained<CAMetalLayer>,
        width_px: u32,
        height_px: u32,
        scale: f64,
        profile: &str,
        folder: &str,
    ) -> Self {
        let folder = std::path::Path::new(folder);
        let usable = folder.is_absolute() && folder.is_dir();
        let start = move |mut command: Command, in_folder: bool| {
            if in_folder {
                command.current_dir(folder);
            }
            Self::start_with_profile(layer.clone(), width_px, height_px, scale, command, profile)
        };
        let program = crate::config::profile_program(profile);
        let mut first = start(crate::config::profile_command(profile), usable);
        if first.running.is_err() && usable {
            // The folder couldn't be entered (no permission, or gone since): where the profile
            // would start.
            first = start(crate::config::profile_command(profile), false);
        }
        let Err(problem) = &first.running else {
            return first;
        };
        if program.is_empty() {
            return first; // the login shell itself didn't start: nothing to fall back to
        }
        let notice = format!("{problem}; the login shell is used instead");
        let mut fallback = start(crate::config::login_shell(), usable);
        if fallback.running.is_err() && usable {
            fallback = start(crate::config::login_shell(), false);
        }
        fallback.notice = notice;
        fallback
    }

    /// The folder the terminal is in (see [`Session::working_directory`]), or "" if it isn't
    /// known (the shell has exited, or the terminal didn't start).
    pub fn working_directory(&self) -> String {
        self.running
            .as_ref()
            .ok()
            .and_then(|running| running.session.working_directory())
            .and_then(|folder| folder.to_str().map(str::to_owned))
            .unwrap_or_default()
    }

    /// Why the login shell runs instead of the profile's program (it couldn't start), or "".
    pub fn start_notice(&self) -> String {
        self.notice.clone()
    }

    /// The view's new size in pixels and backing scale factor.
    pub fn resize(&self, width_px: u32, height_px: u32, scale: f64) {
        self.stats.scale.store(scale.to_bits(), Ordering::Relaxed);
        self.send(RenderMsg::Resize {
            width: width_px,
            height: height_px,
            scale,
        });
    }

    /// Whether the window is visible (occluded or minimised windows aren't drawn).
    pub fn set_visible(&self, visible: bool) {
        self.send(RenderMsg::Visible(visible));
    }

    /// Whether the window has keyboard focus. Losing it also forgets held mouse buttons (their
    /// releases go to another window).
    pub fn set_focused(&self, focused: bool) {
        self.send(RenderMsg::Focus(focused));
        if let Ok(running) = &self.running {
            // Programs that asked (mode 1004) are told; held buttons are forgotten on loss.
            let _ = running.session.set_focused(focused);
            if !focused {
                let _ = running.session.reset_mouse_buttons();
            }
        }
    }

    /// The program's exit code once it has exited (128 + signal number if a signal stopped it),
    /// else `None`. Also handles the session's other events; call it regularly (a few times a
    /// second) so they don't pile up.
    pub fn poll_exit_code(&mut self) -> Option<i32> {
        let running = self.running.as_mut().ok()?;
        while let Ok(event) = running.session.events().try_recv() {
            match event {
                Event::Exited(status) => running.exit_code = Some(exit_code(status)),
                Event::Error(err) => eprintln!("conch: terminal error: {err}"),
                // `Output` is drawn by the render thread already. `Event` is non-exhaustive: new
                // kinds are handled when they're added.
                _ => {}
            }
        }
        running.exit_code
    }

    /// The next command that finished, oldest first; call until `None`.
    pub fn take_finished_command(&mut self) -> Option<FinishedNotice> {
        let running = self.running.as_mut().ok()?;
        if running.finished.is_empty() {
            running
                .finished
                .extend(running.session.take_finished_commands());
        }
        running.finished.pop_front().map(FinishedNotice)
    }

    /// The next notification a program asked for; call until `None`.
    pub fn take_notification(&mut self) -> Option<ProgramNotification> {
        let running = self.running.as_mut().ok()?;
        if running.notifications.is_empty() {
            running
                .notifications
                .extend(running.session.take_notifications());
        }
        running.notifications.pop_front().map(ProgramNotification)
    }

    /// The text programs last put on the clipboard since this was last called.
    pub fn take_clipboard_write(&self) -> Option<String> {
        self.running.as_ref().ok()?.session.take_clipboard_write()
    }

    /// The program's clipboard read waiting for an answer, if any.
    pub fn clipboard_request(&self) -> Option<ClipboardPrompt> {
        let running = self.running.as_ref().ok()?;
        running.session.clipboard_request().map(ClipboardPrompt)
    }

    /// Gives request `id` the clipboard's `text` ("" if it holds none); `remember` stops the
    /// asking for that program.
    pub fn allow_clipboard_read(&self, id: u64, text: String, remember: bool) {
        if let Ok(running) = &self.running {
            let answer = ClipboardAnswer::Allow { text, remember };
            running.session.answer_clipboard(id, answer);
        }
    }

    /// Refuses request `id`.
    pub fn deny_clipboard_read(&self, id: u64) {
        if let Ok(running) = &self.running {
            running.session.answer_clipboard(id, ClipboardAnswer::Deny);
        }
    }

    /// The link at (`x_px`, `y_px`) pixels from the view's top-left.
    pub fn link_at(&self, x_px: f64, y_px: f64) -> Option<LinkTarget> {
        self.find_link(x_px, y_px).map(LinkTarget)
    }

    /// Like [`link_at`](Self::link_at), and underlines the link (removing any other underline)
    /// until the next call or [`clear_link`](Self::clear_link).
    pub fn hover_link(&self, x_px: f64, y_px: f64) -> Option<String> {
        let link = self.find_link(x_px, y_px);
        self.send(RenderMsg::Link(
            link.as_ref().map(|link| (link.start, link.end)),
        ));
        link.map(|link| link.url)
    }

    /// Removes the link underline.
    pub fn clear_link(&self) {
        self.send(RenderMsg::Link(None));
    }

    fn find_link(&self, x_px: f64, y_px: f64) -> Option<conch_vt::Link> {
        let running = self.running.as_ref().ok()?;
        let geometry = self.stats.geometry();
        let (x, y) = (pixel(x_px, geometry.width), pixel(y_px, geometry.height));
        running.session.link_at(x, y, geometry).ok().flatten()
    }

    /// A key press, repeat or release from the view, with `AppKit`'s raw values: `action` 0 press,
    /// 1 repeat, 2 release; `keycode` is `NSEvent.keyCode`; `modifier_flags` is
    /// `NSEvent.modifierFlags.rawValue`; `text` is the text the key produced (`characters`, or
    /// what the input method inserted); `unshifted` is the character without modifiers
    /// (`charactersIgnoringModifiers`, 0 for none); `composing` while an input method is
    /// composing. Encoded on the session's IO thread for the program's current keyboard modes.
    pub fn key_event(
        &self,
        action: u8,
        keycode: u16,
        modifier_flags: u64,
        text: String,
        unshifted: u32,
        composing: bool,
    ) {
        let Ok(running) = &self.running else { return };
        let mods = Mods::from_macos_flags(modifier_flags);
        // When a key produced printable text, the layout used Shift and Option to make it ("A",
        // "∫"); the encoder must not apply them again. Arrows and F-keys report private-use
        // characters, which aren't text (the encoder's own rule, `is_text_char`).
        let printable = !text.is_empty() && text.chars().all(is_text_char);
        let consumed_mods = if printable {
            mods.intersection(Mods::SHIFT | Mods::ALT)
        } else {
            Mods::NONE
        };
        let event = KeyEvent {
            action: match action {
                1 => KeyAction::Repeat,
                2 => KeyAction::Release,
                _ => KeyAction::Press,
            },
            key: Key::from_macos_keycode(keycode),
            mods,
            consumed_mods,
            text,
            unshifted: char::from_u32(unshifted).filter(|&c| is_text_char(c)),
            composing,
        };
        // Fails only once the session has stopped.
        let _ = running.session.send_key(event);
    }

    /// Pastes clipboard text the way the program expects (see `conch_core::Session::paste`).
    /// Returns 0 if pasted, 1 if it needs confirmation first (line breaks into a program
    /// without bracketed paste: ask, then call again with `allow_unsafe`), 2 if there was
    /// nothing to paste or the terminal isn't running, 3 if it couldn't be written (the program
    /// isn't reading its input), 4 if a program's clipboard read is waiting for an answer. Waits
    /// briefly for the session's answer.
    pub fn paste(&self, text: String, allow_unsafe: bool) -> u8 {
        let Ok(running) = &self.running else { return 2 };
        match running.session.paste(text, allow_unsafe) {
            Ok(PasteOutcome::Pasted) => 0,
            Ok(PasteOutcome::NeedsConfirmation) => 1,
            Ok(PasteOutcome::Empty) | Err(_) => 2,
            Ok(PasteOutcome::Failed) => 3,
            Ok(PasteOutcome::Busy) => 4,
        }
    }

    /// Text inserted without a key press: an input method committing its composition, the
    /// emoji picker, dictation. Sent to the program as typed text. Only text gets through: a
    /// newline becomes Return, a tab stays, and every other control character (ESC, C1, DEL…)
    /// is dropped, so whatever drives the input system can't inject escape sequences.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the swift-bridge binding passes an owned String"
    )]
    pub fn insert_text(&self, text: String) {
        let Ok(running) = &self.running else { return };
        let typed: String = text
            .chars()
            .filter_map(|c| match c {
                '\n' | '\r' => Some('\r'),
                '\t' => Some('\t'),
                c if is_text_char(c) => Some(c),
                _ => None,
            })
            .collect();
        if !typed.is_empty() {
            let _ = running.session.write_input(typed.into_bytes());
        }
    }

    /// A key binding's `text`, sent to the program byte for byte: unlike
    /// [`insert_text`](Self::insert_text) its control characters are the point (it comes from
    /// the person's config file, not from the input system), and it isn't a paste.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the swift-bridge binding passes an owned String"
    )]
    pub fn send_text(&self, text: String) {
        let Ok(running) = &self.running else { return };
        let _ = running.session.write_input(text.into_bytes());
    }

    /// The input method's composition text, drawn at the cursor; empty when composition ends.
    pub fn set_preedit(&self, text: String) {
        self.send(RenderMsg::Preedit((!text.is_empty()).then_some(text)));
    }

    /// Where the cursor's cell was in the last frame, in pixels from the view's top-left (zero
    /// before the first frame or with no cursor on screen): the input method's candidate window
    /// goes there. The four values are read separately, so right after a resize they may mix two
    /// frames; the next frame corrects them.
    pub fn cursor_rect(&self) -> CursorRect {
        let [x, y, width, height] = self
            .stats
            .cursor_cell
            .each_ref()
            .map(|slot| f64::from(f32::from_bits(slot.load(Ordering::Relaxed))));
        CursorRect {
            x,
            y,
            width,
            height,
        }
    }

    /// A mouse event from the view: `action` 0 press, 1 release, 2 motion; `button` 0 none,
    /// 1 left, 2 right, 3 middle; `modifier_flags` is `NSEvent.modifierFlags.rawValue`; the
    /// position is in pixels from the view's top-left. Sent to the program only if it tracks
    /// the mouse (selection, for programs that don't, comes with M1 T13).
    pub fn mouse_event(&self, action: u8, button: u8, modifier_flags: u64, x_px: f64, y_px: f64) {
        let Ok(running) = &self.running else { return };
        let action = match action {
            0 => MouseAction::Press,
            1 => MouseAction::Release,
            2 => MouseAction::Motion,
            _ => return,
        };
        let button = match button {
            1 => Some(MouseButton::Left),
            2 => Some(MouseButton::Right),
            3 => Some(MouseButton::Middle),
            _ => None,
        };
        // A press or release needs a button; anything else isn't a mouse event we report.
        if button.is_none() && action != MouseAction::Motion {
            return;
        }
        let geometry = self.stats.geometry();
        // Drags continue outside the view; the nearest edge is reported instead.
        let event = MouseEvent {
            action,
            button,
            mods: Mods::from_macos_flags(modifier_flags),
            x: pixel(x_px, geometry.width),
            y: pixel(y_px, geometry.height),
        };
        let _ = running.session.send_mouse(event, geometry);
    }

    /// A scroll wheel or trackpad event: `delta_y` is `NSEvent.scrollingDeltaY`, `precise` is
    /// `hasPreciseScrollingDeltas`, `momentum` is set for the momentum after the fingers left the
    /// trackpad, `began` when a new gesture starts; the position is in pixels from the view's
    /// top-left. Added up into whole lines, then sent where the program expects scrolling (see
    /// `conch_core::Session::scroll`).
    #[allow(
        clippy::too_many_arguments,
        clippy::fn_params_excessive_bools,
        reason = "mirrors the NSEvent fields the Swift view passes through the binding"
    )]
    pub fn scroll(
        &mut self,
        delta_y: f64,
        precise: bool,
        momentum: bool,
        began: bool,
        modifier_flags: u64,
        x_px: f64,
        y_px: f64,
    ) {
        let geometry = self.stats.geometry();
        let cell_height_points = f64::from(geometry.cell_height.max(1)) / self.stats.scale();
        let Ok(running) = &mut self.running else {
            return;
        };
        if began {
            // A new gesture: leftovers from the last one don't count.
            running.scroll.reset();
        }
        let lines = running.scroll.add(delta_y, precise, cell_height_points);
        if lines == 0 {
            return;
        }
        let event = ScrollEvent {
            lines,
            x: pixel(x_px, geometry.width),
            y: pixel(y_px, geometry.height),
            mods: Mods::from_macos_flags(modifier_flags),
            momentum,
        };
        let _ = running.session.scroll(event, geometry);
    }

    /// A sideways scroll (`delta_x` is `NSEvent.scrollingDeltaX`; the rest as in
    /// [`scroll`](Self::scroll)), added up into whole columns: wheel-left and wheel-right events
    /// for a program tracking the mouse, nothing otherwise.
    #[allow(
        clippy::too_many_arguments,
        clippy::fn_params_excessive_bools,
        reason = "mirrors the NSEvent fields the Swift view passes through the binding"
    )]
    pub fn scroll_sideways(
        &mut self,
        delta_x: f64,
        precise: bool,
        momentum: bool,
        began: bool,
        modifier_flags: u64,
        x_px: f64,
        y_px: f64,
    ) {
        let geometry = self.stats.geometry();
        let cell_width_points = f64::from(geometry.cell_width.max(1)) / self.stats.scale();
        let Ok(running) = &mut self.running else {
            return;
        };
        if began {
            running.sideways.reset();
        }
        // Positive `scrollingDeltaX` (content moving right) comes back negative: left.
        let columns = running.sideways.add(delta_x, precise, cell_width_points);
        if columns == 0 {
            return;
        }
        let event = ScrollEvent {
            lines: columns,
            x: pixel(x_px, geometry.width),
            y: pixel(y_px, geometry.height),
            mods: Mods::from_macos_flags(modifier_flags),
            momentum,
        };
        let _ = running.session.scroll_sideways(event, geometry);
    }

    /// Selects everything: the scrollback and the screen (Edit > Select All).
    pub fn select_all(&self) {
        if let Ok(running) = &self.running {
            let _ = running.session.select_all();
        }
    }

    /// Erases the history, and at the shell's prompt the screen too (see
    /// [`conch_core::Session::clear_buffer`]).
    pub fn clear_buffer(&self) {
        if let Ok(running) = &self.running {
            // Fails only if the session has already stopped.
            let _ = running.session.clear_buffer();
        }
    }

    /// Erases the history; the screen stays.
    pub fn clear_scrollback(&self) {
        if let Ok(running) = &self.running {
            // Fails only if the session has already stopped.
            let _ = running.session.clear_scrollback();
        }
    }

    fn scroll_view(&self, scroll: ViewScroll) {
        if let Ok(running) = &self.running {
            // Fails only if the session has already stopped.
            let _ = running.session.scroll_view(scroll);
        }
    }

    /// Scrolls `by` rows through the history: negative up.
    pub fn scroll_lines(&self, by: i32) {
        self.scroll_view(ViewScroll::Lines(by));
    }

    /// Scrolls `by` pages through the history: negative up.
    pub fn scroll_pages(&self, by: i32) {
        self.scroll_view(ViewScroll::Pages(by));
    }

    /// Scrolls to the live screen (`bottom`) or the oldest history.
    pub fn scroll_to_end(&self, bottom: bool) {
        self.scroll_view(if bottom {
            ViewScroll::Bottom
        } else {
            ViewScroll::Top
        });
    }

    /// Whether the alternate screen (vim, less…) is showing, without waiting.
    pub fn alternate_screen(&self) -> bool {
        self.running
            .as_ref()
            .is_ok_and(|running| running.session.alternate_screen())
    }

    /// Scrolls to the previous (`by` -1) or next (1) shell prompt.
    pub fn jump_to_prompt(&self, by: i32) {
        if let Ok(running) = &self.running {
            let _ = running.session.jump_to_prompt(by as isize);
        }
    }

    /// Whether the cursor is at the shell's prompt (then ⌘↑ / ⌘↓ / ⌘⇧A are Conch's even if
    /// the shell uses the kitty keyboard protocol, as fish 4 does), without waiting.
    pub fn at_prompt(&self) -> bool {
        self.running
            .as_ref()
            .is_ok_and(|running| running.session.at_prompt())
    }

    /// Whether a command has run that can be acted on, without waiting (for enabling menus).
    pub fn has_commands(&self) -> bool {
        self.running
            .as_ref()
            .is_ok_and(|running| running.session.has_commands())
    }

    /// The command that has run at (`x_px`, `y_px`) pixels from the view's top-left, as the
    /// number [`command_text`](Self::command_text) and [`output_text`](Self::output_text) take;
    /// 0 for none.
    pub fn command_at(&self, x_px: f64, y_px: f64) -> u64 {
        let Ok(running) = &self.running else { return 0 };
        let geometry = self.stats.geometry();
        let (x, y) = (pixel(x_px, geometry.width), pixel(y_px, geometry.height));
        running
            .session
            .command_at(x, y, geometry)
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    /// Selects the last command's output (Edit > Select Output).
    pub fn select_output(&self) {
        if let Ok(running) = &self.running {
            let _ = running.session.select_output(Which::Last);
        }
    }

    /// The command line of `command` (see [`command_at`](Self::command_at); 0 for the last one).
    pub fn command_text(&self, command: u64) -> Option<String> {
        let running = self.running.as_ref().ok()?;
        running.session.command_text(which(command)).ok().flatten()
    }

    /// What `command` printed (0 for the last one), or `None` if nothing.
    pub fn output_text(&self, command: u64) -> Option<String> {
        let running = self.running.as_ref().ok()?;
        running.session.output_text(which(command)).ok().flatten()
    }

    /// While the left button drags a selection with the pointer past the top or bottom of the
    /// view (`y_px` outside it, in pixels from its top): scrolls one to five rows that way,
    /// further the further out the pointer is, and extends the selection. Called repeatedly
    /// while the pointer stays there; does nothing if the drag isn't selecting.
    pub fn autoscroll(&self, x_px: f64, y_px: f64, modifier_flags: u64) {
        let Ok(running) = &self.running else { return };
        let geometry = self.stats.geometry();
        let Some(rows) = autoscroll_rows(y_px, geometry.height, geometry.cell_height) else {
            return;
        };
        let event = MouseEvent {
            action: MouseAction::Motion,
            button: Some(MouseButton::Left),
            mods: Mods::from_macos_flags(modifier_flags),
            x: pixel(x_px, geometry.width),
            y: pixel(y_px, geometry.height),
        };
        let _ = running.session.autoscroll(rows, event, geometry);
    }

    /// The kitty keyboard protocol flags the program set (0 if it isn't using it): ⌘
    /// combinations go to it only if it is, lone modifier keys only with "report all keys" (8).
    pub fn kitty_keyboard_flags(&self) -> u8 {
        self.running
            .as_ref()
            .map_or(0, |running| running.session.kitty_keyboard_flags())
    }

    /// Whether the program tracks the mouse (then right-clicks are its, not a context menu).
    pub fn mouse_tracking(&self) -> bool {
        self.running
            .as_ref()
            .is_ok_and(|running| running.session.mouse_tracking())
    }

    /// Applies the current config (after the config file was reloaded): the terminal's own
    /// settings, and the font family, size (unless changed for this terminal) and padding.
    pub fn apply_config(&mut self) {
        let Ok(running) = &mut self.running else {
            return;
        };
        // Fails only if the session has already stopped.
        let _ = running
            .session
            .configure(crate::config::terminal_settings(&running.profile));
        running
            .sender
            .send(RenderMsg::Theme(crate::config::theme_overrides(
                &running.profile,
            )));
        running
            .sender
            .send(RenderMsg::Ligatures(crate::config::font_ligatures()));
        let (mut font, padding_pt) = configured_font(&running.profile);
        if let Some(points) = running.size_override {
            font.points = points;
        }
        Self::set_font(running, &self.stats, font, padding_pt);
    }

    /// Makes the text `steps` points bigger (or smaller, if negative) in this terminal only. The
    /// size stays until [`reset_font_size`](Self::reset_font_size), even across config reloads;
    /// stepping back to the config's size follows the config again. At the smallest or largest
    /// size, a further step does nothing.
    pub fn adjust_font_size(&mut self, steps: i32) {
        let Ok(running) = &mut self.running else {
            return;
        };
        let mut font = running
            .font
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let points = (font.points + f64::from(steps))
            .clamp(*FONT_POINTS_RANGE.start(), *FONT_POINTS_RANGE.end());
        if (points - font.points).abs() < SAME_SIZE {
            return;
        }
        let configured = configured_font(&running.profile).0.points;
        running.size_override = ((points - configured).abs() >= SAME_SIZE).then_some(points);
        font.points = points;
        let padding_pt = running.padding_pt;
        Self::set_font(running, &self.stats, font, padding_pt);
    }

    /// Goes back to the config's text size (⌘0).
    pub fn reset_font_size(&mut self) {
        let Ok(running) = &mut self.running else {
            return;
        };
        running.size_override = None;
        let (font, padding_pt) = configured_font(&running.profile);
        Self::set_font(running, &self.stats, font, padding_pt);
    }

    /// Switches to `font` and `padding_pt` if either changed: the render thread rebuilds its fonts
    /// and grid, and the shell gets the new size.
    fn set_font(running: &mut Running, stats: &Stats, font: FontSpec, padding_pt: f64) {
        let mut current = running
            .font
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *current == font && running.padding_pt.to_bits() == padding_pt.to_bits() {
            return;
        }
        *current = font;
        drop(current);
        running.padding_pt = padding_pt;
        stats
            .padding_pt
            .store(padding_pt.to_bits(), Ordering::Relaxed);
        running.sender.send(RenderMsg::Refont { padding_pt });
    }

    /// The visible screen as text (tests and diagnostics), or `None` if the terminal isn't
    /// running.
    pub fn screen_text(&self) -> Option<String> {
        self.running.as_ref().ok()?.session.screen_text().ok()
    }

    /// The selected text, for the pasteboard (copy-on-select and Edit > Copy), or `None` if
    /// nothing is selected or the terminal isn't running.
    pub fn selection_text(&self) -> Option<String> {
        self.running
            .as_ref()
            .ok()?
            .session
            .selection_text()
            .ok()
            .flatten()
    }

    /// Whether anything is selected, without waiting (for enabling Edit > Copy).
    pub fn has_selection(&self) -> bool {
        self.running
            .as_ref()
            .is_ok_and(|running| running.session.has_selection())
    }

    /// Frames drawn into the layer so far.
    pub fn frames_presented(&self) -> u64 {
        self.stats.frames_presented.load(Ordering::Relaxed)
    }

    /// The terminal's width in cells (0 until the render thread has the view's size).
    pub fn columns(&self) -> u16 {
        self.stats.columns.load(Ordering::Relaxed)
    }

    /// The terminal's height in cells.
    pub fn rows(&self) -> u16 {
        self.stats.rows.load(Ordering::Relaxed)
    }

    /// Finds `text` on screen and in the scrollback (opening the search), as a regular
    /// expression with `regex`; empty finds nothing.
    pub fn find(&self, text: String, regex: bool) {
        if let Ok(running) = &self.running {
            // Fails only if the session has already stopped.
            let _ = if regex {
                running.session.find_regex(text)
            } else {
                running.session.find(text)
            };
        }
    }

    /// Selects the next (older) match and scrolls to it.
    pub fn find_next(&self) {
        if let Ok(running) = &self.running {
            // Fails only if the session has already stopped.
            let _ = running.session.find_next();
        }
    }

    /// Selects the previous (newer) match and scrolls to it.
    pub fn find_previous(&self) {
        if let Ok(running) = &self.running {
            // Fails only if the session has already stopped.
            let _ = running.session.find_previous();
        }
    }

    /// Closes the search (no more highlights).
    pub fn end_find(&self) {
        if let Ok(running) = &self.running {
            // Fails only if the session has already stopped.
            let _ = running.session.end_find();
        }
    }

    fn search_state(&self) -> conch_core::SearchState {
        self.running.as_ref().map_or_else(
            |_| conch_core::SearchState::default(),
            |running| running.session.search_state(),
        )
    }

    /// How many matches the search has found so far (0 without a search).
    pub fn search_total(&self) -> u64 {
        u64::try_from(self.search_state().total).unwrap_or(u64::MAX)
    }

    /// The selected match's place, newest first (0 is the newest), or -1 if none is selected.
    pub fn search_selected(&self) -> i64 {
        self.search_state()
            .selected
            .and_then(|index| i64::try_from(index).ok())
            .unwrap_or(-1)
    }

    /// Whether the search is still looking through the scrollback.
    pub fn is_searching(&self) -> bool {
        self.search_state().searching
    }

    /// Whether the regular expression can't be used.
    pub fn is_search_invalid(&self) -> bool {
        self.search_state().invalid
    }

    /// Whether the regular expression would take too much memory.
    pub fn is_search_too_large(&self) -> bool {
        self.search_state().too_large
    }

    /// Where the matches are, if that changed since generation `seen`.
    pub fn search_marks(&self, seen: u64) -> Option<MarkList> {
        let marks = self.running.as_ref().ok()?.session.search_marks();
        (marks.generation != seen).then_some(MarkList(marks))
    }

    /// The viewport's place in the history, in rows, without waiting.
    pub fn scroll_position(&self) -> ScrollPosition {
        let bar = self.running.as_ref().map_or_else(
            |_| conch_vt::Scrollbar::default(),
            |running| running.session.scroll_position(),
        );
        ScrollPosition {
            total: bar.total,
            offset: bar.offset,
            len: bar.len,
        }
    }

    /// Scrolls so that `row` (counted from the oldest) is at the top.
    pub fn scroll_to_row(&self, row: u64) {
        self.scroll_view(ViewScroll::Row(row));
    }

    /// The title a program set (OSC 0 or 2), or empty if none (or the terminal didn't start).
    pub fn title(&self) -> String {
        self.running
            .as_ref()
            .ok()
            .and_then(|running| running.session.title())
            .unwrap_or_default()
    }

    /// The name of the program in the foreground if it isn't the shell (such as `vim`), or
    /// empty: whether closing this terminal would interrupt something.
    pub fn foreground_program(&self) -> String {
        self.running
            .as_ref()
            .ok()
            .and_then(|running| running.session.foreground_program())
            .unwrap_or_default()
    }

    /// Whether the render thread is running (`false` after a bug stopped it, or if starting
    /// failed).
    pub fn is_rendering(&self) -> bool {
        self.running
            .as_ref()
            .is_ok_and(|running| running.render.is_running())
    }

    fn send(&self, message: RenderMsg) {
        if let Ok(running) = &self.running {
            running.sender.send(message);
        }
    }
}

/// The glyph source and cell metrics for `font` at `scale` pixels per point.
fn build_fonts(font: &FontSpec, scale: f64) -> (CoreTextSource, CellMetrics) {
    let fonts = FontSet::new(&font.family, font.points * scale);
    let cell = fonts.metrics();
    (CoreTextSource::new(fonts), cell)
}

fn start(
    layer: Retained<CAMetalLayer>,
    width_px: u32,
    height_px: u32,
    scale: f64,
    command: Command,
    profile: &str,
    stats: &Arc<Stats>,
) -> Result<Running, String> {
    let gpu = GpuContext::new().map_err(|err| format!("can't draw: {err}"))?;
    let surface = CountingSurface {
        inner: LayerSurface::new(gpu, layer),
        stats: Arc::clone(stats),
    };

    // The session starts at the grid the render thread will report (same rules: `grid_for`), so
    // its first report doesn't change the shell's size.
    let (font, padding_pt) = configured_font(profile);
    let cell = FontSet::new(&font.family, font.points * sane_scale(scale)).metrics();
    let grid = grid_for(width_px, height_px, scale, padding_pt, &cell);
    stats
        .padding_pt
        .store(padding_pt.to_bits(), Ordering::Relaxed);
    let shared_font = Arc::new(std::sync::Mutex::new(font));
    let factory_font = Arc::clone(&shared_font);

    let (sender, receiver) = render_channel();
    // Named in the error if it can't start (a profile's program, or the shell).
    let program = command.get_program().to_string_lossy().into_owned();
    let (session, give_back) =
        Session::spawn_with_renderer(command, grid, Box::new(sender.frame_sink()))
            .map_err(|err| format!("can't start {program}: {err}"))?;
    // The config's terminal settings (scrollback, default cursor, Option-as-Alt) from the start.
    // Fails only if the session has already stopped.
    let _ = session.configure(crate::config::terminal_settings(profile));
    // Search matches are drawn by the render thread. Fails only if the session has stopped.
    let _ = session.set_highlight_sink(Box::new(sender.highlight_sink()));
    // So are the command blocks.
    let _ = session.set_block_sink(Box::new(sender.block_sink()));
    stats.scale.store(scale.to_bits(), Ordering::Relaxed);
    let resizer = session.resizer();
    let grid_stats = Arc::clone(stats);
    let render = RenderThread::spawn(
        receiver,
        sender.clone(),
        RenderConfig {
            surface,
            fonts: Box::new(move |scale| {
                let font = factory_font
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                build_fonts(&font, scale)
            }),
            give_back: Box::new(move |state| give_back.give_back(state)),
            on_grid_size: Box::new(move |grid, cell| {
                grid_stats.columns.store(grid.cols, Ordering::Relaxed);
                grid_stats.rows.store(grid.rows, Ordering::Relaxed);
                grid_stats.cell[0].store(cell.width, Ordering::Relaxed);
                grid_stats.cell[1].store(cell.height, Ordering::Relaxed);
                // Fails only once the session has stopped; nothing to resize then.
                let _ = resizer.resize(grid);
            }),
            padding_pt,
            blink_interval: BlinkTimer::DEFAULT_INTERVAL,
        },
    )
    .map_err(|err| format!("can't start drawing: {err}"))?;
    sender.send(RenderMsg::Theme(crate::config::theme_overrides(profile)));
    sender.send(RenderMsg::Ligatures(crate::config::font_ligatures()));
    sender.send(RenderMsg::Resize {
        width: width_px,
        height: height_px,
        scale,
    });
    Ok(Running {
        render,
        sender,
        session,
        exit_code: None,
        scroll: ScrollAccumulator::default(),
        sideways: ScrollAccumulator::default(),
        font: shared_font,
        size_override: None,
        padding_pt,
        profile: profile.to_owned(),
        finished: VecDeque::new(),
        notifications: VecDeque::new(),
    })
}

/// How many rows to autoscroll for a pointer at `y_px` (pixels from the view's top; the view
/// is `height` pixels tall, rows `cell_height`): negative above the view, positive below, one
/// to five rows further out; `None` inside the view (or for a position that isn't finite).
fn autoscroll_rows(y_px: f64, height: u32, cell_height: u32) -> Option<i32> {
    let height = f64::from(height);
    let beyond = if y_px < 0.0 {
        y_px
    } else if y_px > height {
        y_px - height
    } else {
        return None;
    };
    if !beyond.is_finite() {
        return None;
    }
    let rows = (beyond.abs() / f64::from(cell_height.max(1)))
        .ceil()
        .clamp(1.0, 5.0);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "clamped to 1..=5 just above"
    )]
    let rows = rows as i32;
    Some(if beyond < 0.0 { -rows } else { rows })
}

/// A position from the view as `f32`, inside `0..size` pixels (the nearest edge for drags that
/// left the view); anything not finite becomes 0.
fn pixel(value: f64, size: u32) -> f32 {
    let max = f64::from(size.max(1)) - 1.0;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "clamped to the drawable, far inside the f32 range"
    )]
    let value = if value.is_finite() {
        value.clamp(0.0, max) as f32
    } else {
        0.0
    };
    value
}

/// The command a number from Swift means.
fn which(command: u64) -> Which {
    if command == 0 {
        Which::Last
    } else {
        Which::Id(command)
    }
}

/// The shell convention: the exit code, or 128 + the signal number.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::autoscroll_rows;

    #[test]
    fn autoscroll_goes_the_way_the_pointer_is_and_faster_further_out() {
        // A 480-pixel view with 20-pixel rows.
        assert_eq!(autoscroll_rows(100.0, 480, 20), None, "inside");
        assert_eq!(autoscroll_rows(0.0, 480, 20), None, "on the edge");
        assert_eq!(autoscroll_rows(-1.0, 480, 20), Some(-1));
        assert_eq!(autoscroll_rows(-45.0, 480, 20), Some(-3));
        assert_eq!(autoscroll_rows(500.0, 480, 20), Some(1));
        assert_eq!(
            autoscroll_rows(-10_000.0, 480, 20),
            Some(-5),
            "at most five"
        );
        assert_eq!(autoscroll_rows(10_000.0, 480, 20), Some(5));
        assert_eq!(autoscroll_rows(f64::NAN, 480, 20), None);
        assert_eq!(autoscroll_rows(f64::NEG_INFINITY, 480, 20), None);
    }
}
