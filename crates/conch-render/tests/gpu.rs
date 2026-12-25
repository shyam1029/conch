//! GPU tests: draw frames with Metal offscreen and check the pixels.
//!
//! They use the font-free synthetic glyph source, so pixels don't depend on installed fonts.
//! Without a Metal device they're skipped, unless `CONCH_REQUIRE_METAL=1` (set in CI) makes that
//! a failure. `CONCH_BLESS=1` rewrites the reference images in `tests/golden/`.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "pixel coordinates and colour channels in these tests are small and non-negative"
)]

use std::path::PathBuf;

use conch_font::{CellMetrics, GlyphCache, SyntheticSource};
use conch_render::{CellGrid, Frame, FrameBuilder, FrameOptions, GpuContext, GpuError, Image};
use conch_vt::Terminal;

const CELL: CellMetrics = CellMetrics {
    width: 8,
    height: 16,
    baseline: 12,
    underline_position: 13,
    underline_thickness: 1,
    strikethrough_position: 8,
    strikethrough_thickness: 1,
};

/// The GPU, or `None` (test skipped) if this machine has none and CI didn't require one.
fn gpu() -> Option<GpuContext> {
    match GpuContext::new() {
        Ok(gpu) => Some(gpu),
        Err(GpuError::NoDevice) if std::env::var_os("CONCH_REQUIRE_METAL").is_none() => {
            eprintln!("no Metal device: GPU test skipped");
            None
        }
        Err(err) => panic!("Metal unavailable: {err}"),
    }
}

/// Draws `input` (cursor hidden unless the input shows it) on a `cols` × `rows` grid.
fn render(gpu: &mut GpuContext, cols: u16, rows: u16, input: &[u8]) -> (Frame, Image) {
    let mut terminal = Terminal::new(cols, rows).expect("terminal");
    terminal.write(input);
    let state = terminal.take_render_state().expect("render state");
    let mut state = state.update(&mut terminal).expect("update");
    let mut grid = CellGrid::new();
    grid.update(&mut state);
    let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
    let frame = FrameBuilder::new(CELL)
        .build(&grid, &mut glyphs, &FrameOptions::default())
        .clone();
    let (width, height) = (u32::from(cols) * CELL.width, u32::from(rows) * CELL.height);
    let image = gpu
        .render_to_image(&frame, &mut glyphs, width, height)
        .expect("render");
    (frame, image)
}

fn to_u8(c: f32) -> u8 {
    (c * 255.0).round().clamp(0.0, 255.0) as u8
}

#[test]
fn the_clear_colour_fills_the_frame() {
    let Some(mut gpu) = gpu() else { return };
    let (_, image) = render(&mut gpu, 4, 2, b"\x1b[?25l\x1b]11;#102030\x07");
    assert_eq!((image.width, image.height), (32, 32));
    assert_eq!(image.pixel(0, 0), [0x10, 0x20, 0x30, 255]);
    assert_eq!(image.pixel(31, 31), [0x10, 0x20, 0x30, 255]);
}

#[test]
fn backgrounds_are_drawn_in_their_cells() {
    let Some(mut gpu) = gpu() else { return };
    let (frame, image) = render(&mut gpu, 4, 2, b"\x1b[?25l\x1b[44m  \x1b[0m");
    let c = frame.rects[0].color;
    let blue = [to_u8(c[0]), to_u8(c[1]), to_u8(c[2]), 255];
    assert_eq!(image.pixel(0, 0), blue);
    assert_eq!(image.pixel(15, 15), blue, "two cells wide");
    assert_eq!(
        image.pixel(16, 0),
        [0, 0, 0, 255],
        "default background after the run"
    );
}

#[test]
fn coverage_glyphs_are_tinted_with_the_text_colour() {
    let Some(mut gpu) = gpu() else { return };
    let (frame, image) = render(&mut gpu, 4, 2, b"\x1b[?25lx");
    let g = frame.glyphs[0];
    let (x, y) = (g.origin[0] as u32, g.origin[1] as u32);
    let mut source = SyntheticSource::new(CELL);
    let raster =
        conch_font::GlyphSource::rasterize(&mut source, "x", conch_font::FontStyle::Regular)
            .expect("x");
    // White text: the pixel is the glyph's coverage. (1, 1) avoids the top-left marker.
    let shade = raster.pixels[(raster.width + 1) as usize];
    assert_eq!(image.pixel(x + 1, y + 1), [shade, shade, shade, 255]);
    assert_eq!(
        image.pixel(x, y),
        [255, 255, 255, 255],
        "the marker pixel: full coverage"
    );
}

#[test]
fn colour_glyphs_are_drawn_as_they_are() {
    let Some(mut gpu) = gpu() else { return };
    let (frame, image) = render(&mut gpu, 4, 2, "\x1b[?25l🙂".as_bytes());
    let g = frame.glyphs[0];
    let (x, y) = (g.origin[0] as u32, g.origin[1] as u32);
    let mut source = SyntheticSource::new(CELL);
    let raster =
        conch_font::GlyphSource::rasterize(&mut source, "🙂", conch_font::FontStyle::Regular)
            .expect("emoji");
    // An interior pixel (fully opaque): BGRA in the atlas, RGBA in the image.
    let i = ((raster.width * 2 + 2) * 4) as usize;
    let p = &raster.pixels[i..i + 4];
    assert_eq!(image.pixel(x + 2, y + 2), [p[2], p[1], p[0], 255]);
}

#[test]
fn the_reference_scene_matches() {
    let Some(mut gpu) = gpu() else { return };
    let scene = concat!(
        "\x1b[1;31mbold red\x1b[0m \x1b[44mblue bg\x1b[0m \x1b[4munder\x1b[0m\r\n",
        "\x1b[7minverse\x1b[0m \x1b[2mfaint\x1b[0m \x1b[9mstrike\x1b[0m 世界 🙂\r\n",
        "\x1b[3mitalic\x1b[0m \x1b[1;3mboth\x1b[0m e\u{301} ok",
    );
    let (_, image) = render(&mut gpu, 32, 4, scene.as_bytes());
    compare_with_reference("scene", &image);
}

/// Compares `image` with `tests/golden/<name>.png`, allowing a difference of 1 per channel
/// (GPUs may round blends differently); with `CONCH_BLESS=1`, rewrites the reference instead.
fn compare_with_reference(name: &str, image: &Image) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.png"));
    if std::env::var_os("CONCH_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().expect("dir")).expect("create golden dir");
        image.save_png(&path).expect("write golden");
        eprintln!("blessed {}", path.display());
        return;
    }
    let expected = Image::load_png(&path).unwrap_or_else(|err| {
        panic!(
            "{}: {err} (run with CONCH_BLESS=1 to create it)",
            path.display()
        )
    });
    assert_eq!(
        (image.width, image.height),
        (expected.width, expected.height),
        "size"
    );
    let worst = image
        .pixels
        .iter()
        .zip(&expected.pixels)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    if worst > 1 {
        let actual = path.with_extension("actual.png");
        image.save_png(&actual).expect("write actual");
        panic!(
            "{name}: differs from the reference by up to {worst}; actual image written to {}",
            actual.display()
        );
    }
}

#[test]
fn gpu_context_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<GpuContext>();
}
