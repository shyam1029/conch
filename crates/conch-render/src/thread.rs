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
use crate::frame::{Frame, FrameBuilder, FrameOptions};
use crate::gpu::GpuError;
use crate::grid::CellGrid;

/// How soon to draw again after a frame skipped glyphs (a full glyph atlas).
const RETRY_AFTER: Duration = Duration::from_millis(16);

/// Where frames are drawn: a window's `CAMetalLayer`, an offscreen image, or a test recorder.
/// Used only on the render thread.
pub trait Surface: Send + 'static {
    /// Sets the size of what's drawn, in pixels.
    fn resize(&mut self, width: u32, height: u32);

    /// Draws `frame`, whose glyphs are in `glyphs`.
    ///
    /// # Errors
    ///
    /// When the GPU can't draw it; the render thread reports the error and carries on.
    fn draw<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
    ) -> Result<(), GpuError>;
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
    /// Text being composed with an input method, or `None` when composition ends. Stored for
    /// the preedit overlay (M1 T10); not drawn yet.
    Preedit(Option<String>),
    /// Draw anything pending, then signal (tests, screenshots).
    Flush(Sender<()>),
    /// Stop the thread.
    Shutdown,
}

/// Sends messages to a render thread. Cheap to clone; sending to a stopped thread does nothing.
#[derive(Debug, Clone)]
pub struct RenderSender(Sender<RenderMsg>);

impl RenderSender {
    /// Sends `msg`; ignored if the render thread has stopped.
    pub fn send(&self, msg: RenderMsg) {
        let _ = self.0.send(msg);
    }

    /// A frame sink for `conch_core::Session::spawn_with_renderer`: forwards each terminal
    /// update to the render thread.
    pub fn frame_sink(&self) -> impl FnMut(UpdatingRenderState) + Send + 'static {
        let sender = self.clone();
        move |state| sender.send(RenderMsg::Frame(state))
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

    /// Waits until every message sent so far is handled and any resulting frame is drawn.
    /// Returns at once if the thread has stopped.
    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        self.sender.send(RenderMsg::Flush(tx));
        let _ = rx.recv();
    }

    /// Stops the thread and waits for it.
    pub fn shutdown(mut self) {
        self.stop();
    }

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
    sized: bool,
    visible: bool,
    focused: bool,
    preedit: Option<String>,
    blink: BlinkTimer,
    /// Something changed since the last frame.
    dirty: bool,
    /// The last frame skipped glyphs: draw again soon.
    retry: bool,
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
            sized: false,
            visible: true,
            focused: true,
            preedit: None,
            blink,
            dirty: false,
            retry: false,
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
                // A timer fired: the cursor blinked, or a skipped frame needs another try.
                None => self.dirty = true,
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
            if self.dirty {
                self.draw();
            }
            for done in flushes.drain(..) {
                let _ = done.send(());
            }
        }
    }

    /// Handles one message; `false` means stop.
    fn handle(&mut self, message: RenderMsg, flushes: &mut Vec<Sender<()>>) -> bool {
        match message {
            RenderMsg::Frame(updating) => {
                let mut state = updating.end_update();
                let cursor_before = self.grid.cursor();
                self.grid.update(&mut state);
                // Returned before any drawing, so the IO thread can prepare the next update.
                (self.config.give_back)(state);
                if self.grid.cursor() != cursor_before {
                    self.blink.restart(Instant::now());
                }
                self.dirty = true;
            }
            RenderMsg::Resize {
                width,
                height,
                scale,
            } => self.resize(width, height, scale),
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
                self.preedit = text;
                self.dirty = true;
            }
            RenderMsg::Flush(done) => flushes.push(done),
            RenderMsg::Shutdown => return false,
        }
        true
    }

    fn resize(&mut self, width: u32, height: u32, scale: f64) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        if self.scale != Some(scale) || self.glyphs.is_none() {
            let (source, cell) = (self.config.fonts)(scale);
            self.glyphs = Some(GlyphCache::new(source));
            match &mut self.builder {
                Some(builder) => builder.set_cell_metrics(cell),
                None => self.builder = Some(FrameBuilder::new(cell)),
            }
            self.scale = Some(scale);
        }
        let cell = self
            .builder
            .as_ref()
            .map_or_default(FrameBuilder::cell_metrics);
        let padding = self.padding_px();
        let (cols, rows) = grid_size(
            width.saturating_sub(2 * padding),
            height.saturating_sub(2 * padding),
            &cell,
        );
        self.config.surface.resize(width, height);
        (self.config.on_grid_size)(GridSize { cols, rows }, cell);
        self.sized = true;
        self.dirty = true;
    }

    fn padding_px(&self) -> u32 {
        let px = (self.config.padding_pt.max(0.0) * self.scale.unwrap_or(1.0)).round();
        // Clamped to a sane range before converting.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 0..=10_000 first"
        )]
        let px = px.clamp(0.0, 10_000.0) as u32;
        px
    }

    /// The cursor blinks only when it's set to, visible, and the window is focused and shown.
    fn blinking(&self) -> bool {
        let cursor = self.grid.cursor();
        self.visible && self.focused && cursor.visible && cursor.blinking
    }

    /// When to wake up without a message: the next blink, or a retry after skipped glyphs.
    fn deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        let blink = self.blinking().then(|| self.blink.next_change(now));
        let retry = (self.retry && self.visible).then(|| now + RETRY_AFTER);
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
        };
        let (Some(builder), Some(glyphs)) = (&mut self.builder, &mut self.glyphs) else {
            return;
        };
        let frame = builder.build(&self.grid, glyphs, &options);
        self.retry = frame.needs_redraw;
        if let Err(err) = self.config.surface.draw(frame, glyphs) {
            eprintln!("conch: frame not drawn: {err}");
        }
        self.dirty = false;
    }
}
