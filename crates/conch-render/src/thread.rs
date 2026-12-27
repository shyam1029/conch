//! The render thread: receives terminal updates and window events, keeps the cell grid, and draws
//! frames into a [`Surface`] only when something changed (no display link, no idle work).
//!
//! ```text
//! IO thread ──Frame(updating state)──▶ render thread ──give_back(state)──▶ IO thread
//! main thread ──Resize / Visible / Focus / Preedit──▶ render thread ──draw──▶ Surface
//! ```
//!
//! Each message may change what's on screen; the thread handles every message already queued
//! before drawing, so bursts of updates become one frame. Drawing into a `CAMetalLayer` waits for a
//! free drawable, which paces frames to the display.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use conch_font::{CellMetrics, GlyphCache, GlyphSource, grid_size};
use conch_vt::{GridSize, RenderState, UpdatingRenderState};

use crate::blink::BlinkTimer;
use crate::frame::{CellRange, Frame, FrameBuilder, FrameOptions};
use crate::gpu::{GpuError, MAX_IMAGE_SIDE};
use crate::grid::CellGrid;

/// How soon to draw again after a frame wasn't drawn (no drawable, a GPU error) or skipped glyphs
/// (a full glyph atlas). Doubles with each consecutive retry, up to [`MAX_RETRY_AFTER`].
const RETRY_AFTER: Duration = Duration::from_millis(16);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(1);

/// A view size made usable: each side 1 to [`MAX_IMAGE_SIDE`] pixels (Metal's drawable limit,
/// which also bounds the grid's memory).
pub fn clamp_size(width: u32, height: u32) -> (u32, u32) {
    (
        width.clamp(1, MAX_IMAGE_SIDE),
        height.clamp(1, MAX_IMAGE_SIDE),
    )
}

/// A scale factor made usable: non-finite or non-positive becomes 1, and at most 16.
pub fn sane_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale.min(16.0)
    } else {
        1.0
    }
}

/// Padding of `padding_pt` points at `scale`, in whole pixels (0 to 10 000).
pub fn padding_px(padding_pt: f64, scale: f64) -> u32 {
    let px = (padding_pt.max(0.0) * sane_scale(scale)).round();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..=10_000 first"
    )]
    let px = px.clamp(0.0, 10_000.0) as u32;
    px
}

/// The terminal grid for a view of `width` × `height` pixels at `scale`, with `padding_pt`
/// points of padding on each side: what the render thread reports after a resize. Starting a
/// session at this size avoids an immediate resize.
pub fn grid_for(
    width: u32,
    height: u32,
    scale: f64,
    padding_pt: f64,
    cell: &CellMetrics,
) -> GridSize {
    let (width, height) = clamp_size(width, height);
    let padding = padding_px(padding_pt, scale);
    let (cols, rows) = grid_size(
        width.saturating_sub(2 * padding),
        height.saturating_sub(2 * padding),
        cell,
    );
    GridSize { cols, rows }
}

/// Where frames are drawn: a window's `CAMetalLayer`, an offscreen image, or a test recorder.
/// Used only on the render thread.
pub trait Surface: Send + 'static {
    /// Sets the size of what's drawn, in pixels.
    fn resize(&mut self, width: u32, height: u32);

    /// Draws `frame`, whose glyphs are in `glyphs`. `Ok(false)` if it was skipped (a window
    /// layer had no drawable to give): the render thread tries again shortly.
    ///
    /// # Errors
    ///
    /// When the GPU can't draw it; the render thread reports the error and tries again later.
    fn draw<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
    ) -> Result<bool, GpuError>;
}

/// A message to the render thread.
#[derive(Debug)]
#[non_exhaustive]
pub enum RenderMsg {
    /// A terminal update from the IO thread (see `conch_core::Session::spawn_with_renderer`).
    Frame(UpdatingRenderState),
    /// The view's size in pixels, and its backing scale factor (2.0 on Retina displays).
    Resize {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// Pixels per point.
        scale: f64,
    },
    /// Whether the window is visible (nothing is drawn while it isn't).
    Visible(bool),
    /// Whether the window has keyboard focus (unfocused: hollow, steady cursor).
    Focus(bool),
    /// Text being composed with an input method (drawn at the cursor, underlined), or `None` when
    /// composition ends.
    Preedit(Option<String>),
    /// The font or padding changed: fonts are rebuilt with the font factory (at the current
    /// scale) and the grid is recomputed with `padding_pt` points of padding.
    Refont {
        /// The new padding, in points.
        padding_pt: f64,
    },
    /// The theme's selection and cursor-text colours (see [`crate::ThemeOverrides`]).
    Theme(crate::ThemeOverrides),
    /// The search matches on screen to highlight (empty: none).
    Highlights(Vec<conch_vt::SearchMatch>),
    /// The link under the pointer to underline ([`FrameBuilder::set_link`]).
    Link(Option<CellRange>),
    /// Ligatures on or off (`font-ligatures`).
    Ligatures(bool),
    /// The command blocks on screen (empty: none), sent ahead of the frame they belong to.
    CommandBlocks(Vec<conch_vt::CommandBlock>),
    /// Draw anything pending, then reply with how many terminal updates the thread has handled
    /// so far (tests, screenshots). For a window layer, "drawn" means committed to the GPU.
    Flush(Sender<u64>),
    /// Stop the thread.
    Shutdown,
}

/// Sends messages to a render thread. Cheap to clone; sending to a stopped thread does nothing.
#[derive(Debug, Clone)]
pub struct RenderSender(Sender<RenderMsg>);

impl RenderSender {
    /// Sends `msg`. `false` if the render thread has stopped (the message is dropped).
    pub fn send(&self, msg: RenderMsg) -> bool {
        self.0.send(msg).is_ok()
    }

    /// A function that sends search highlights to the render thread (for the session, which
    /// knows the matches), through the same channel as frames so they stay in order.
    pub fn highlight_sink(&self) -> impl FnMut(Vec<conch_vt::SearchMatch>) + Send + 'static {
        let sender = self.clone();
        move |matches| {
            // A stopped thread has nothing left to highlight.
            sender.send(RenderMsg::Highlights(matches));
        }
    }

    /// A function that sends command blocks to the render thread (for the session, which knows
    /// them), through the same channel as frames so they stay in order.
    pub fn block_sink(&self) -> impl FnMut(Vec<conch_vt::CommandBlock>) + Send + 'static {
        let sender = self.clone();
        move |blocks| {
            // A stopped thread has nothing left to mark.
            sender.send(RenderMsg::CommandBlocks(blocks));
        }
    }

    /// A frame sink for `conch_core::Session::spawn_with_renderer`: forwards each terminal
    /// update to the render thread.
    pub fn frame_sink(&self) -> impl FnMut(UpdatingRenderState) + Send + 'static {
        let sender = self.clone();
        move |state| {
            // A stopped thread drops the state; the session then makes a new one.
            sender.send(RenderMsg::Frame(state));
        }
    }
}

/// The receiving end, handed to [`RenderThread::spawn`].
#[derive(Debug)]
pub struct RenderReceiver(Receiver<RenderMsg>);

/// A channel to a render thread. Create it first, so the session can be given the sender's
/// [`frame_sink`](RenderSender::frame_sink) before the render thread (which needs the session's
/// give-back) starts.
pub fn render_channel() -> (RenderSender, RenderReceiver) {
    let (tx, rx) = mpsc::channel();
    (RenderSender(tx), RenderReceiver(rx))
}

/// Makes the glyph source and cell metrics for a backing scale factor (fonts are rasterised at
/// `points × scale` pixels).
pub type FontFactory<S> = Box<dyn FnMut(f64) -> (S, CellMetrics) + Send>;

/// Everything a render thread needs.
pub struct RenderConfig<P, S> {
    /// Where frames go.
    pub surface: P,
    /// Builds fonts for a scale factor; called on the first resize and whenever the scale
    /// changes.
    pub fonts: FontFactory<S>,
    /// Returns each render state to the session's IO thread
    /// (`conch_core::RenderStateReturn::give_back`).
    pub give_back: Box<dyn FnMut(RenderState) + Send>,
    /// Told the terminal grid size (and cell size) after each resize: resize the session to it.
    pub on_grid_size: Box<dyn FnMut(GridSize, CellMetrics) + Send>,
    /// Space around the terminal area, in points.
    pub padding_pt: f64,
    /// Cursor blink interval (on, then off, each this long).
    pub blink_interval: Duration,
}

impl<P, S> std::fmt::Debug for RenderConfig<P, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderConfig")
            .field("padding_pt", &self.padding_pt)
            .field("blink_interval", &self.blink_interval)
            .finish_non_exhaustive()
    }
}

/// A running render thread. Dropping it (or [`shutdown`](Self::shutdown)) stops the thread and
/// waits for it.
#[derive(Debug)]
pub struct RenderThread {
    sender: RenderSender,
    handle: Option<JoinHandle<()>>,
}

impl RenderThread {
    /// Starts the render thread, reading messages from `receiver`; `sender` (its other end) is
    /// kept to stop it.
    ///
    /// # Errors
    ///
    /// If the thread can't be created.
    pub fn spawn<P: Surface, S: GlyphSource + Send + 'static>(
        receiver: RenderReceiver,
        sender: RenderSender,
        config: RenderConfig<P, S>,
    ) -> std::io::Result<Self> {
        let handle = thread::Builder::new()
            .name("conch-render".into())
            .spawn(move || Loop::new(config).run(&receiver.0))?;
        Ok(Self {
            sender,
            handle: Some(handle),
        })
    }

    /// A sender for this thread's messages.
    pub fn sender(&self) -> RenderSender {
        self.sender.clone()
    }

    /// Waits until every message sent so far is handled and any resulting frame is drawn, and
    /// returns how many terminal updates the thread has handled. `None` if the thread has
    /// stopped. Don't call it from the render thread itself (a callback): it would wait forever.
    pub fn flush(&self) -> Option<u64> {
        let (tx, rx) = mpsc::channel();
        self.sender.send(RenderMsg::Flush(tx));
        rx.recv().ok()
    }

    /// Whether the thread is still running. `false` after a panic in it (a bug, already reported
    /// on stderr): the owner should report it, and may start a new render thread.
    pub fn is_running(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    /// Stops the thread and waits for it.
    pub fn shutdown(mut self) {
        self.stop();
    }

    /// Blocks until the thread ends, which may take as long as the frame being drawn (waiting
    /// for a drawable can take up to a second).
    fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.sender.send(RenderMsg::Shutdown);
            // A panic on the render thread was already reported by the panic hook.
            let _ = handle.join();
        }
    }
}

impl Drop for RenderThread {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The render thread's state.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent window and redraw flags, not a state machine"
)]
struct Loop<P, S> {
    config: RenderConfig<P, S>,
    grid: CellGrid,
    builder: Option<FrameBuilder>,
    glyphs: Option<GlyphCache<S>>,
    scale: Option<f64>,
    /// The latest `Resize`, applied once all queued messages are handled.
    pending_resize: Option<(u32, u32, f64)>,
    /// The size the surface was last given.
    surface_size: Option<(u32, u32)>,
    /// The grid size last reported, so unchanged sizes aren't reported again.
    reported: Option<(GridSize, CellMetrics)>,
    sized: bool,
    visible: bool,
    focused: bool,
    preedit: Option<String>,
    /// The theme's renderer colours, kept for a builder made later.
    theme: crate::ThemeOverrides,
    /// The search matches to highlight, kept for a builder made later.
    highlights: Vec<conch_vt::SearchMatch>,
    /// The link to underline, kept for a builder made later.
    link: Option<CellRange>,
    /// Ligatures on (`font-ligatures`), kept for a builder made later.
    ligatures: bool,
    /// The command blocks of the text on screen, kept for a builder made later.
    blocks: Vec<conch_vt::CommandBlock>,
    /// Blocks waiting for the frame they belong to.
    next_blocks: Option<Vec<conch_vt::CommandBlock>>,
    blink: BlinkTimer,
    /// Something changed since the last frame.
    dirty: bool,
    /// When to try drawing again (the last frame wasn't drawn, or skipped glyphs).
    retry_at: Option<Instant>,
    /// Consecutive retries, for the back-off (and to report a failure once, not every time).
    retries: u32,
    /// Terminal updates handled.
    updates: u64,
}

impl<P: Surface, S: GlyphSource> Loop<P, S> {
    fn new(config: RenderConfig<P, S>) -> Self {
        let blink = BlinkTimer::new(config.blink_interval, Instant::now());
        Self {
            config,
            grid: CellGrid::new(),
            builder: None,
            glyphs: None,
            scale: None,
            pending_resize: None,
            surface_size: None,
            reported: None,
            sized: false,
            visible: true,
            focused: true,
            preedit: None,
            theme: crate::ThemeOverrides::default(),
            highlights: Vec::new(),
            link: None,
            ligatures: true,
            blocks: Vec::new(),
            next_blocks: None,
            blink,
            dirty: false,
            retry_at: None,
            retries: 0,
            updates: 0,
        }
    }

    fn run(mut self, receiver: &Receiver<RenderMsg>) {
        let mut flushes = Vec::new();
        loop {
            let message = match self.deadline() {
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(Instant::now());
                    match receiver.recv_timeout(wait) {
                        Ok(message) => Some(message),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                None => match receiver.recv() {
                    Ok(message) => Some(message),
                    Err(_) => return,
                },
            };
            match message {
                // A timer fired: the cursor blinked, or a frame needs another try.
                None => {
                    self.dirty = true;
                    self.retry_at = None;
                }
                Some(message) => {
                    if !self.handle(message, &mut flushes) {
                        return;
                    }
                    // Coalesce: handle everything already queued before drawing.
                    while let Ok(message) = receiver.try_recv() {
                        if !self.handle(message, &mut flushes) {
                            return;
                        }
                    }
                }
            }
            // Only the last of several queued resizes matters.
            if let Some((width, height, scale)) = self.pending_resize.take() {
                self.resize(width, height, scale);
            }
            if self.dirty {
                self.draw();
            }
            for done in flushes.drain(..) {
                let _ = done.send(self.updates);
            }
        }
    }

    /// Handles one message; `false` means stop.
    fn handle(&mut self, message: RenderMsg, flushes: &mut Vec<Sender<u64>>) -> bool {
        match message {
            RenderMsg::Frame(updating) => {
                let mut state = updating.end_update();
                let cursor_before = self.grid.cursor();
                self.grid.update(&mut state);
                // Returned before any drawing, so the IO thread can prepare the next update.
                (self.config.give_back)(state);
                if let Some(blocks) = self.next_blocks.take() {
                    if let Some(builder) = &mut self.builder {
                        builder.set_command_blocks(blocks.clone());
                    }
                    self.blocks = blocks;
                }
                if self.grid.cursor() != cursor_before {
                    self.blink.restart(Instant::now());
                }
                self.updates += 1;
                self.dirty = true;
            }
            RenderMsg::Resize {
                width,
                height,
                scale,
            } => self.pending_resize = Some((width, height, scale)),
            RenderMsg::Visible(visible) => {
                self.visible = visible;
                self.dirty |= visible;
            }
            RenderMsg::Focus(focused) => {
                self.focused = focused;
                self.blink.restart(Instant::now());
                self.dirty = true;
            }
            RenderMsg::Preedit(text) => {
                let text = text.filter(|text| !text.is_empty());
                if let Some(builder) = &mut self.builder {
                    builder.set_preedit(text.clone());
                }
                self.preedit = text;
                self.dirty = true;
            }
            RenderMsg::Refont { padding_pt } => {
                self.config.padding_pt = padding_pt;
                // Rebuilt on the next resize; redo the current one (unless a newer one waits).
                self.glyphs = None;
                if let (Some((width, height)), Some(scale)) = (self.surface_size, self.scale) {
                    self.pending_resize.get_or_insert((width, height, scale));
                }
            }
            RenderMsg::Theme(theme) => {
                self.theme = theme;
                if let Some(builder) = &mut self.builder {
                    builder.set_theme(theme);
                }
                self.dirty = true;
            }
            // Sent again with every poll: draws only when it moved.
            RenderMsg::Link(link) => {
                if link != self.link {
                    if let Some(builder) = &mut self.builder {
                        builder.set_link(link);
                    }
                    self.link = link;
                    self.dirty = true;
                }
            }
            RenderMsg::Ligatures(on) => {
                if let Some(builder) = &mut self.builder {
                    builder.set_ligatures(on);
                }
                self.ligatures = on;
                self.dirty = true;
            }
            RenderMsg::Highlights(matches) => {
                if let Some(builder) = &mut self.builder {
                    builder.set_search_matches(matches.clone());
                }
                self.highlights = matches;
                self.dirty = true;
            }
            // Held until that frame, which marks the thread dirty: a frame drawn meanwhile (a
            // blink) must not put them on the old text.
            RenderMsg::CommandBlocks(blocks) => self.next_blocks = Some(blocks),
            RenderMsg::Flush(done) => flushes.push(done),
            RenderMsg::Shutdown => return false,
        }
        true
    }

    fn resize(&mut self, width: u32, height: u32, scale: f64) {
        let (width, height) = clamp_size(width, height);
        let scale = sane_scale(scale);
        if self.scale != Some(scale) || self.glyphs.is_none() {
            let (source, cell) = (self.config.fonts)(scale);
            self.glyphs = Some(GlyphCache::new(source));
            if let Some(builder) = &mut self.builder {
                builder.set_cell_metrics(cell);
            } else {
                let mut builder = FrameBuilder::new(cell);
                builder.set_preedit(self.preedit.clone());
                builder.set_theme(self.theme);
                builder.set_search_matches(self.highlights.clone());
                builder.set_ligatures(self.ligatures);
                builder.set_link(self.link);
                builder.set_command_blocks(self.blocks.clone());
                self.builder = Some(builder);
            }
            self.scale = Some(scale);
        }
        let cell = self
            .builder
            .as_ref()
            .map_or_default(FrameBuilder::cell_metrics);
        let grid = grid_for(width, height, scale, self.config.padding_pt, &cell);
        if self.surface_size != Some((width, height)) {
            self.config.surface.resize(width, height);
            self.surface_size = Some((width, height));
        }
        let report = (grid, cell);
        if self.reported != Some(report) {
            (self.config.on_grid_size)(report.0, report.1);
            self.reported = Some(report);
        }
        self.sized = true;
        self.dirty = true;
    }

    fn padding_px(&self) -> u32 {
        padding_px(self.config.padding_pt, self.scale.unwrap_or(1.0))
    }

    /// The cursor blinks only when it's set to, visible, and the window is focused and shown.
    fn blinking(&self) -> bool {
        let cursor = self.grid.cursor();
        self.visible && self.focused && cursor.visible && cursor.blinking
    }

    /// When to wake up without a message: the next blink, or a retry.
    fn deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        let blink = self.blinking().then(|| self.blink.next_change(now));
        let retry = self.retry_at.filter(|_| self.visible);
        match (blink, retry) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn draw(&mut self) {
        if !self.visible || !self.sized {
            return;
        }
        let padding = self.padding_px();
        #[allow(clippy::cast_precision_loss, reason = "padding is at most 10_000")]
        let origin = [padding as f32, padding as f32];
        let options = FrameOptions {
            cursor_blink_on: !self.blinking() || self.blink.is_on(Instant::now()),
            focused: self.focused,
            origin,
            #[allow(
                clippy::cast_precision_loss,
                reason = "a drawable side is at most 16384"
            )]
            width: self.surface_size.map_or(0.0, |(width, _)| width as f32),
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a scale factor, at most 16"
            )]
            scale: self.scale.unwrap_or(1.0) as f32,
        };
        let (Some(builder), Some(glyphs)) = (&mut self.builder, &mut self.glyphs) else {
            return;
        };
        let frame = builder.build(&self.grid, glyphs, &options);
        let needs_redraw = frame.needs_redraw;
        let drawn = match self.config.surface.draw(frame, glyphs) {
            Ok(drawn) => drawn,
            Err(err) => {
                // Reported once per run of failures, not on every retry.
                if self.retries == 0 {
                    eprintln!("conch: frame not drawn: {err}");
                }
                false
            }
        };
        // Not drawn: stay dirty. Either way, try again after a back-off that doubles while
        // retries keep being needed (a glyph that never fits, a lasting GPU problem).
        self.dirty = !drawn;
        if drawn && !needs_redraw {
            self.retries = 0;
            self.retry_at = None;
        } else {
            let delay = RETRY_AFTER
                .saturating_mul(1 << self.retries.min(6))
                .min(MAX_RETRY_AFTER);
            self.retry_at = Some(Instant::now() + delay);
            self.retries = self.retries.saturating_add(1);
        }
    }
}
