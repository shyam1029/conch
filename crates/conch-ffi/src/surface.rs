//! `TerminalSurface`: one terminal in a window. The Swift view creates it with its
//! `CAMetalLayer`; it starts the shell (a [`Session`]) and a render thread drawing into the
//! layer, and the view forwards size, visibility and focus changes to it. All its methods are
//! called on the main thread; the work happens on the session's and render thread's own threads.

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};

use conch_core::{Event, Session};
use conch_font::{CellMetrics, CoreTextSource, FontSet, GlyphCache, GlyphSource, grid_size};
use conch_render::{
    BlinkTimer, Frame, GpuContext, GpuError, LayerSurface, RenderConfig, RenderMsg, RenderSender,
    RenderThread, Surface, render_channel,
};
use conch_vt::GridSize;
use objc2::rc::Retained;
use objc2_quartz_core::CAMetalLayer;

/// The font until settings exist (M2).
const FONT_FAMILY: &str = "Menlo";
const FONT_POINTS: f64 = 13.0;
/// Space around the text, in points.
const PADDING_POINTS: f64 = 4.0;

/// Counters the render thread updates and the main thread reads.
#[derive(Debug, Default)]
struct Stats {
    frames_presented: AtomicU64,
    columns: AtomicU16,
    rows: AtomicU16,
}

/// A [`LayerSurface`] that counts presented frames (for the app's smoke test and diagnostics).
struct CountingSurface {
    inner: LayerSurface,
    stats: Arc<Stats>,
}

impl Surface for CountingSurface {
    fn resize(&mut self, width: u32, height: u32) {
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
        Ok(drawn)
    }
}

/// A running terminal. Fields drop in order: the render thread stops before the session.
struct Running {
    render: RenderThread,
    sender: RenderSender,
    session: Session,
    exit_code: Option<i32>,
}

/// One terminal drawn into a view's `CAMetalLayer`.
pub struct TerminalSurface {
    running: Result<Running, String>,
    stats: Arc<Stats>,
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
    ) -> Self {
        // SAFETY: by this function's contract the address is 0 (`retain` then returns `None`)
        // or a live `CAMetalLayer`; `retain` takes a +1 reference, so the layer stays alive as
        // long as the surface needs it, whatever its owner does afterwards.
        let layer = unsafe { Retained::retain(std::ptr::with_exposed_provenance_mut(layer_ptr)) };
        match layer {
            Some(layer) => {
                Self::start_with(layer, width_px, height_px, scale, conch_core::login_shell())
            }
            None => Self::failed("no layer to draw into".to_owned()),
        }
    }

    /// Starts `command` drawing into `layer`. Call on the main thread (it configures the layer).
    pub fn start_with(
        layer: Retained<CAMetalLayer>,
        width_px: u32,
        height_px: u32,
        scale: f64,
        command: Command,
    ) -> Self {
        let stats = Arc::new(Stats::default());
        let running = start(layer, width_px, height_px, scale, command, &stats);
        Self { running, stats }
    }

    fn failed(message: String) -> Self {
        Self {
            running: Err(message),
            stats: Arc::new(Stats::default()),
        }
    }

    /// Why the terminal couldn't start, or `None` if it's running.
    pub fn start_error(&self) -> Option<String> {
        self.running.as_ref().err().cloned()
    }

    /// The view's new size in pixels and backing scale factor.
    pub fn resize(&self, width_px: u32, height_px: u32, scale: f64) {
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

    /// Whether the window has keyboard focus.
    pub fn set_focused(&self, focused: bool) {
        self.send(RenderMsg::Focus(focused));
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
                _ => {}
            }
        }
        running.exit_code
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

/// The glyph source and cell metrics at `scale` pixels per point.
fn fonts(scale: f64) -> (CoreTextSource, CellMetrics) {
    let fonts = FontSet::new(FONT_FAMILY, FONT_POINTS * scale);
    let cell = fonts.metrics();
    (CoreTextSource::new(fonts), cell)
}

fn start(
    layer: Retained<CAMetalLayer>,
    width_px: u32,
    height_px: u32,
    scale: f64,
    command: Command,
    stats: &Arc<Stats>,
) -> Result<Running, String> {
    let gpu = GpuContext::new().map_err(|err| format!("can't draw: {err}"))?;
    let surface = CountingSurface {
        inner: LayerSurface::new(gpu, layer),
        stats: Arc::clone(stats),
    };

    // The session starts at the size the view will have, so the shell doesn't get an immediate
    // resize; the render thread reports the exact size after its first resize anyway.
    let (_, cell) = fonts(sane_scale(scale));
    let padding = padding_px(scale);
    let (cols, rows) = grid_size(
        width_px.saturating_sub(2 * padding),
        height_px.saturating_sub(2 * padding),
        &cell,
    );

    let (sender, receiver) = render_channel();
    let (session, give_back) = Session::spawn_with_renderer(
        command,
        GridSize { cols, rows },
        Box::new(sender.frame_sink()),
    )
    .map_err(|err| format!("can't start the shell: {err}"))?;
    let resizer = session.resizer();
    let grid_stats = Arc::clone(stats);
    let render = RenderThread::spawn(
        receiver,
        sender.clone(),
        RenderConfig {
            surface,
            fonts: Box::new(fonts),
            give_back: Box::new(move |state| give_back.give_back(state)),
            on_grid_size: Box::new(move |grid, _cell| {
                grid_stats.columns.store(grid.cols, Ordering::Relaxed);
                grid_stats.rows.store(grid.rows, Ordering::Relaxed);
                // Fails only once the session has stopped; nothing to resize then.
                let _ = resizer.resize(grid);
            }),
            padding_pt: PADDING_POINTS,
            blink_interval: BlinkTimer::DEFAULT_INTERVAL,
        },
    )
    .map_err(|err| format!("can't start drawing: {err}"))?;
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
    })
}

/// The render thread's scale rule (non-finite or non-positive → 1, at most 16).
fn sane_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale.min(16.0)
    } else {
        1.0
    }
}

/// Padding in pixels, as the render thread computes it.
fn padding_px(scale: f64) -> u32 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a small positive number: 4 pt × at most 16"
    )]
    let px = (PADDING_POINTS * sane_scale(scale)).round() as u32;
    px
}

/// The shell convention: the exit code, or 128 + the signal number.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1)
}
