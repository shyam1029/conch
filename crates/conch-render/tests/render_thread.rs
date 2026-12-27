//! The render thread's event loop, with a recording surface instead of the GPU (runs anywhere).

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use conch_font::{CellMetrics, GlyphCache, GlyphSource, SyntheticSource};
use conch_render::{
    Frame, GpuError, RenderConfig, RenderMsg, RenderSender, RenderThread, Surface, render_channel,
};
use conch_vt::{CommandBlock, GridSize, RenderState, Terminal};

const CELL: CellMetrics = CellMetrics {
    width: 8,
    height: 16,
    baseline: 12,
    underline_position: 13,
    underline_thickness: 1,
    strikethrough_position: 8,
    strikethrough_thickness: 1,
};

/// What the recording surface saw.
#[derive(Debug, Default)]
struct Recording {
    sizes: Vec<(u32, u32)>,
    frames: Vec<Frame>,
    /// Draws to skip (as a layer with no drawable does), then to fail.
    skip: usize,
    skipped: usize,
    fail: usize,
    /// Panic on the next draw.
    panic: bool,
}

/// A surface that records sizes and frames instead of drawing.
struct RecordingSurface(Arc<Mutex<Recording>>);

impl Surface for RecordingSurface {
    fn resize(&mut self, width: u32, height: u32) {
        self.0.lock().expect("lock").sizes.push((width, height));
    }

    fn draw<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        _glyphs: &mut GlyphCache<S>,
    ) -> Result<bool, GpuError> {
        let mut recording = self.0.lock().expect("lock");
        if recording.skip > 0 {
            recording.skip -= 1;
            recording.skipped += 1;
            return Ok(false);
        }
        if recording.fail > 0 {
            recording.fail -= 1;
            return Err(GpuError::Resource("test failure"));
        }
        assert!(!recording.panic, "surface panicked (test)");
        recording.frames.push(frame.clone());
        Ok(true)
    }
}

/// A running render thread plus everything a test inspects.
struct Harness {
    thread: RenderThread,
    sender: RenderSender,
    recording: Arc<Mutex<Recording>>,
    returned: Receiver<RenderState>,
    grid_sizes: Receiver<(GridSize, CellMetrics)>,
    font_scales: Arc<Mutex<Vec<f64>>>,
    /// The cell size the font factory builds (tests change it to simulate a font change).
    font_cell: Arc<Mutex<CellMetrics>>,
}

fn harness(blink: Duration) -> Harness {
    let recording = Arc::new(Mutex::new(Recording::default()));
    let (returned_tx, returned) = mpsc::channel();
    let (grid_tx, grid_sizes) = mpsc::channel();
    let font_scales = Arc::new(Mutex::new(Vec::new()));
    let scales = Arc::clone(&font_scales);
    let font_cell = Arc::new(Mutex::new(CELL));
    let factory_cell = Arc::clone(&font_cell);
    let (sender, receiver) = render_channel();
    let thread = RenderThread::spawn(
        receiver,
        sender.clone(),
        RenderConfig {
            surface: RecordingSurface(Arc::clone(&recording)),
            fonts: Box::new(move |scale| {
                scales.lock().expect("lock").push(scale);
                let cell = *factory_cell.lock().expect("lock");
                (SyntheticSource::new(cell), cell)
            }),
            give_back: Box::new(move |state| {
                let _ = returned_tx.send(state);
            }),
            on_grid_size: Box::new(move |grid, cell| {
                let _ = grid_tx.send((grid, cell));
            }),
            padding_pt: 0.0,
            blink_interval: blink,
        },
    )
    .expect("spawn");
    Harness {
        thread,
        sender,
        recording,
        returned,
        grid_sizes,
        font_scales,
        font_cell,
    }
}

impl Harness {
    fn frames(&self) -> usize {
        self.recording.lock().expect("lock").frames.len()
    }

    fn last_frame(&self) -> Frame {
        self.recording
            .lock()
            .expect("lock")
            .frames
            .last()
            .cloned()
            .expect("a frame was drawn")
    }

    /// Sends one terminal update (as the IO thread does) and waits for the state to come back.
    fn send_frame(&self, terminal: &mut Terminal, state: RenderState) -> RenderState {
        let updating = state.begin_update(terminal).expect("begin update");
        self.sender.send(RenderMsg::Frame(updating));
        self.returned
            .recv_timeout(Duration::from_secs(5))
            .expect("the render state comes back")
    }
}

const SLOW_BLINK: Duration = Duration::from_secs(3600);

#[test]
fn nothing_is_drawn_before_the_first_resize() {
    let h = harness(SLOW_BLINK);
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    terminal.write(b"hi");
    let state = terminal.take_render_state().expect("state");
    let _state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    assert_eq!(h.frames(), 0, "no size yet");
}

#[test]
fn a_resize_reports_the_grid_size_and_sizes_the_surface() {
    let h = harness(SLOW_BLINK);
    h.sender.send(RenderMsg::Resize {
        width: 800,
        height: 480,
        scale: 2.0,
    });
    let (grid, cell) = h
        .grid_sizes
        .recv_timeout(Duration::from_secs(5))
        .expect("grid size reported");
    assert_eq!(
        grid,
        GridSize {
            cols: 100,
            rows: 30
        }
    );
    assert_eq!(
        grid,
        conch_render::grid_for(800, 480, 2.0, 0.0, &CELL),
        "same rule as grid_for"
    );
    assert_eq!(cell, CELL);
    h.thread.flush();
    assert_eq!(h.recording.lock().expect("lock").sizes, vec![(800, 480)]);
    assert_eq!(*h.font_scales.lock().expect("lock"), vec![2.0]);
}

#[test]
fn fonts_are_rebuilt_only_when_the_scale_changes() {
    let h = harness(SLOW_BLINK);
    for (width, scale) in [(800, 2.0), (640, 2.0), (640, 1.0)] {
        h.sender.send(RenderMsg::Resize {
            width,
            height: 480,
            scale,
        });
        // Applied one at a time (queued resizes are coalesced into the last one).
        h.thread.flush();
    }
    assert_eq!(*h.font_scales.lock().expect("lock"), vec![2.0, 1.0]);
}

#[test]
fn a_font_change_rebuilds_the_fonts_and_reports_the_new_grid() {
    let h = harness(SLOW_BLINK);
    h.sender.send(RenderMsg::Resize {
        width: 800,
        height: 480,
        scale: 2.0,
    });
    h.thread.flush();
    let _ = h
        .grid_sizes
        .recv_timeout(Duration::from_secs(5))
        .expect("first grid");
    h.sender.send(RenderMsg::Refont { padding_pt: 10.0 });
    h.thread.flush();
    assert_eq!(
        *h.font_scales.lock().expect("lock"),
        vec![2.0, 2.0],
        "rebuilt at the same scale"
    );
    let (grid, _) = h
        .grid_sizes
        .recv_timeout(Duration::from_secs(5))
        .expect("new grid");
    assert_eq!(grid, conch_render::grid_for(800, 480, 2.0, 10.0, &CELL));
}

#[test]
fn a_font_change_with_new_cell_metrics_reports_them() {
    let h = harness(SLOW_BLINK);
    h.sender.send(RenderMsg::Resize {
        width: 800,
        height: 480,
        scale: 2.0,
    });
    h.thread.flush();
    let _ = h
        .grid_sizes
        .recv_timeout(Duration::from_secs(5))
        .expect("first grid");
    let bigger = CellMetrics {
        width: CELL.width * 2,
        height: CELL.height * 2,
        ..CELL
    };
    *h.font_cell.lock().expect("lock") = bigger;
    h.sender.send(RenderMsg::Refont { padding_pt: 0.0 });
    h.thread.flush();
    let (grid, cell) = h
        .grid_sizes
        .recv_timeout(Duration::from_secs(5))
        .expect("new grid");
    assert_eq!(cell, bigger, "the new font's cells are used");
    assert_eq!(grid, conch_render::grid_for(800, 480, 2.0, 0.0, &bigger));
}

#[test]
fn a_font_change_before_the_first_resize_applies_with_it() {
    let h = harness(SLOW_BLINK);
    h.sender.send(RenderMsg::Refont { padding_pt: 6.0 });
    h.sender.send(RenderMsg::Resize {
        width: 800,
        height: 480,
        scale: 2.0,
    });
    h.thread.flush();
    let (grid, _) = h
        .grid_sizes
        .recv_timeout(Duration::from_secs(5))
        .expect("grid");
    assert_eq!(grid, conch_render::grid_for(800, 480, 2.0, 6.0, &CELL));
    assert_eq!(
        *h.font_scales.lock().expect("lock"),
        vec![2.0],
        "built once"
    );
}

#[test]
fn frames_are_drawn_and_every_state_is_given_back() {
    let h = harness(SLOW_BLINK);
    h.sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    terminal.write(b"\x1b[?25lhi");
    let mut state = terminal.take_render_state().expect("state");
    state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    assert_eq!(h.last_frame().glyphs.len(), 2, "h and i");
    terminal.write(b"!");
    let _state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    assert_eq!(h.last_frame().glyphs.len(), 3);
}

#[test]
fn hidden_windows_draw_nothing_until_shown_again() {
    let h = harness(SLOW_BLINK);
    h.sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    h.thread.flush();
    let before = h.frames();
    h.sender.send(RenderMsg::Visible(false));
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    terminal.write(b"hi");
    let state = terminal.take_render_state().expect("state");
    let _state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    assert_eq!(h.frames(), before, "hidden");
    h.sender.send(RenderMsg::Visible(true));
    h.thread.flush();
    assert_eq!(h.frames(), before + 1, "drawn once shown");
}

#[test]
fn an_unfocused_window_draws_a_hollow_cursor() {
    let h = harness(SLOW_BLINK);
    h.sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    let state = terminal.take_render_state().expect("state");
    let _state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    assert_eq!(h.last_frame().rects.len(), 1, "a block cursor");
    h.sender.send(RenderMsg::Focus(false));
    h.thread.flush();
    assert_eq!(h.last_frame().rects.len(), 4, "a hollow outline");
}

#[test]
fn a_blinking_cursor_blinks_and_a_steady_one_does_not() {
    let h = harness(Duration::from_millis(40));
    h.sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    terminal.write(b"\x1b[1 q"); // blinking block
    let state = terminal.take_render_state().expect("state");
    let state = h.send_frame(&mut terminal, state);

    let deadline = Instant::now() + Duration::from_secs(5);
    let (mut on, mut off) = (false, false);
    while !(on && off) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        let recording = h.recording.lock().expect("lock");
        on |= recording.frames.iter().any(|f| !f.rects.is_empty());
        off |= recording.frames.iter().any(|f| f.rects.is_empty());
    }
    assert!(on && off, "the cursor was drawn and then hidden");

    terminal.write(b"\x1b[2 q"); // steady block
    let _state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    let count = h.frames();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(h.frames(), count, "no more frames: nothing changes");
    assert_eq!(h.last_frame().rects.len(), 1, "steady and visible");
}

#[test]
fn shutdown_stops_the_thread_and_later_messages_are_ignored() {
    let h = harness(SLOW_BLINK);
    h.thread.shutdown();
    h.sender.send(RenderMsg::Visible(true)); // the thread is gone: nothing happens
}

/// Polls `condition` for up to five seconds.
fn eventually(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

#[test]
fn skipped_and_failed_frames_are_retried() {
    let h = harness(SLOW_BLINK);
    {
        let mut recording = h.recording.lock().expect("lock");
        recording.skip = 2;
        recording.fail = 2;
    }
    h.sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    assert!(
        eventually(|| h.frames() == 1),
        "drawn after two skips and two failures, without any new message"
    );
    assert_eq!(h.recording.lock().expect("lock").skipped, 2);
}

#[test]
fn repeated_resizes_are_reported_once() {
    let h = harness(SLOW_BLINK);
    for _ in 0..3 {
        h.sender.send(RenderMsg::Resize {
            width: 800,
            height: 480,
            scale: 2.0,
        });
        h.thread.flush();
    }
    assert!(h.grid_sizes.try_recv().is_ok());
    assert!(
        h.grid_sizes.try_recv().is_err(),
        "unchanged: not reported again"
    );
    assert_eq!(h.recording.lock().expect("lock").sizes, vec![(800, 480)]);
}

#[test]
fn absurd_sizes_and_scales_are_clamped() {
    let h = harness(SLOW_BLINK);
    h.sender.send(RenderMsg::Resize {
        width: u32::MAX,
        height: 0,
        scale: f64::NAN,
    });
    h.thread.flush();
    let max = conch_render::MAX_IMAGE_SIDE;
    assert_eq!(h.recording.lock().expect("lock").sizes, vec![(max, 1)]);
    assert_eq!(*h.font_scales.lock().expect("lock"), vec![1.0]);
}

#[test]
fn a_panic_on_the_render_thread_is_detectable() {
    let h = harness(SLOW_BLINK);
    assert!(h.thread.is_running());
    h.recording
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .panic = true;
    h.sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    assert!(eventually(|| !h.thread.is_running()), "the thread ended");
    assert_eq!(h.thread.flush(), None);
    assert!(
        !h.sender.send(RenderMsg::Visible(true)),
        "sending reports it"
    );
}

#[test]
fn flush_reports_the_updates_handled() {
    let h = harness(SLOW_BLINK);
    assert_eq!(h.thread.flush(), Some(0));
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    let state = terminal.take_render_state().expect("state");
    let _state = h.send_frame(&mut terminal, state);
    assert_eq!(h.thread.flush(), Some(1));
}

#[test]
fn theme_colours_apply_before_and_after_the_first_resize() {
    let h = harness(SLOW_BLINK);
    let green = conch_vt::Rgb { r: 0, g: 255, b: 0 };
    // Sent before there's anything to draw: kept for the frame builder made at the first resize.
    h.sender
        .send(RenderMsg::Theme(conch_render::ThemeOverrides {
            cursor_text: Some(green),
            ..conch_render::ThemeOverrides::default()
        }));
    h.sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    terminal.write(b"a\r");
    let state = terminal.take_render_state().expect("state");
    let _state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    assert_eq!(
        h.last_frame().glyphs[0].color,
        [0.0, 1.0, 0.0, 1.0],
        "text under the cursor"
    );
    // A new theme redraws without a new frame from the terminal.
    h.sender
        .send(RenderMsg::Theme(conch_render::ThemeOverrides {
            cursor_text: Some(conch_vt::Rgb { r: 255, g: 0, b: 0 }),
            ..conch_render::ThemeOverrides::default()
        }));
    h.thread.flush();
    assert_eq!(h.last_frame().glyphs[0].color, [1.0, 0.0, 0.0, 1.0]);
}

#[test]
fn search_highlights_are_drawn_and_redraw_on_their_own() {
    let h = harness(SLOW_BLINK);
    // Before the first resize: kept for the frame builder made then.
    h.sender
        .send(RenderMsg::Highlights(vec![conch_vt::SearchMatch {
            start: (0, 0),
            end: (1, 0),
            selected: true,
        }]));
    h.sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    terminal.write(b"\x1b[?25lab cd");
    let state = terminal.take_render_state().expect("state");
    let _state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    let c = conch_render::SEARCH_SELECTED;
    let selected = [
        f32::from(c.r) / 255.0,
        f32::from(c.g) / 255.0,
        f32::from(c.b) / 255.0,
        1.0,
    ];
    assert_eq!(h.last_frame().rects.len(), 1);
    assert_eq!(h.last_frame().rects[0].color, selected);
    // Cleared: redrawn without a new frame from the terminal.
    h.sender.send(RenderMsg::Highlights(Vec::new()));
    h.thread.flush();
    assert_eq!(h.last_frame().rects, Vec::new());
}

#[test]
fn ligatures_can_be_turned_off_and_on() {
    let h = harness(SLOW_BLINK);
    h.sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    terminal.write(b"\x1b[?25la->b");
    let state = terminal.take_render_state().expect("state");
    let _state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    assert_eq!(h.last_frame().glyphs.len(), 3, "the arrow is one glyph");
    h.sender.send(RenderMsg::Ligatures(false));
    h.thread.flush();
    assert_eq!(h.last_frame().glyphs.len(), 4, "each character by itself");
}

#[test]
fn command_blocks_are_drawn_with_the_frame_that_follows_them() {
    let h = harness(Duration::from_secs(3600));
    h.sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    terminal.write(b"\x1b[?25l");
    let state = terminal.take_render_state().expect("render state");
    let state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    let without = h.last_frame().rects.len();
    h.sender.send(RenderMsg::CommandBlocks(vec![CommandBlock {
        top: 1,
        bottom: 1,
        prompt_visible: true,
        status: None,
        duration: None,
    }]));
    // Something else draws a frame meanwhile: still the old text, so no new marks on it.
    h.sender.send(RenderMsg::Focus(false));
    h.thread.flush();
    assert_eq!(h.last_frame().rects.len(), without);
    let _state = h.send_frame(&mut terminal, state);
    h.thread.flush();
    assert_eq!(h.last_frame().rects.len(), without + 1, "the separator");
}
