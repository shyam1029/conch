//! Cost of preparing one frame on the render thread: copying a fully changed screen out of the
//! render state ([`CellGrid::update`]) and building its GPU instances ([`FrameBuilder::build`]).
//! At 120 Hz a frame has 8.3 ms in total, so these should take well under a millisecond.
//!
//! Run with `cargo bench -p conch-render`. Uses the font-free synthetic glyph source, so it
//! measures Conch's code, not CoreText (glyphs are rasterised once and cached anyway).

use std::fmt::Write as _;
use std::hint::black_box;

use conch_font::{CellMetrics, GlyphCache, SyntheticSource};
use conch_render::{CellGrid, FrameBuilder, FrameOptions};
use conch_vt::{RenderState, Terminal};
use criterion::{Criterion, criterion_group, criterion_main};

/// A large window, like a full-screen terminal on a laptop.
const COLS: u16 = 200;
const ROWS: u16 = 60;

const CELL: CellMetrics = CellMetrics {
    width: 16,
    height: 31,
    baseline: 24,
    underline_position: 25,
    underline_thickness: 1,
    strikethrough_position: 16,
    strikethrough_thickness: 1,
};

/// A full screen of text with colours and attributes changing every word.
fn full_screen() -> Vec<u8> {
    let words = [
        "fn main", "let x =", "Ok(())", "match", "struct", "impl", "// note", "self",
    ];
    let mut out = String::new();
    for row in 0..ROWS {
        let _ = write!(out, "\x1b[{};1H", row + 1);
        for word in 0..(COLS / 8) {
            let n = usize::from(row) * 31 + usize::from(word);
            let bold = if n % 5 == 0 { ";1" } else { "" };
            let _ = write!(out, "\x1b[0;{}{bold}m{:<8}", 30 + n % 8, words[n % 8]);
        }
    }
    out.into_bytes()
}

/// Runs one render-state update, keeping the state in `slot` between iterations.
fn update(terminal: &mut Terminal, slot: &mut Option<RenderState>) -> RenderState {
    let state = slot.take().expect("state present");
    state.update(terminal).expect("update")
}

fn bench(c: &mut Criterion) {
    let mut terminal = Terminal::new(COLS, ROWS).expect("terminal");
    let screen = full_screen();
    let mut slot = Some(terminal.take_render_state().expect("render state"));
    let mut grid = CellGrid::new();
    let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
    let mut builder = FrameBuilder::new(CELL);

    c.bench_function("grid_update/full_screen_200x60", |b| {
        b.iter(|| {
            terminal.write(&screen); // changes every row again
            let mut state = update(&mut terminal, &mut slot);
            grid.update(&mut state);
            slot = Some(state);
        });
    });

    // Warm the glyph cache, as it is after the first frame.
    builder.build(&grid, &mut glyphs, &FrameOptions::default());
    c.bench_function("frame_build/full_screen_200x60", |b| {
        b.iter(|| {
            black_box(
                builder
                    .build(black_box(&grid), &mut glyphs, &FrameOptions::default())
                    .glyphs
                    .len(),
            )
        });
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
