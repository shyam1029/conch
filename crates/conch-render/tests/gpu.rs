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

use conch_font::{
    AtlasFormat, CellMetrics, FontStyle, GlyphCache, GlyphSource, RasterGlyph, SyntheticSource,
};
use conch_render::{
    CellGrid, Frame, FrameBuilder, FrameOptions, GpuContext, GpuError, Image, ImageSurface,
    LayerSurface, MAX_IMAGE_SIDE, RenderConfig, RenderMsg, RenderThread, Surface, render_channel,
};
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

/// Draws `input` (cursor hidden unless the input shows it) on a `cols` × `rows` grid, with a
/// fresh glyph cache.
fn render(gpu: &mut GpuContext, cols: u16, rows: u16, input: &[u8]) -> (Frame, Image) {
    let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
    render_with(gpu, &mut glyphs, cols, rows, input)
}

/// Like [`render`], with the caller's glyph cache (kept between frames).
fn render_with<S: GlyphSource>(
    gpu: &mut GpuContext,
    glyphs: &mut GlyphCache<S>,
    cols: u16,
    rows: u16,
    input: &[u8],
) -> (Frame, Image) {
    let mut terminal = Terminal::new(cols, rows).expect("terminal");
    terminal.write(input);
    let state = terminal.take_render_state().expect("render state");
    let mut state = state.update(&mut terminal).expect("update");
    let mut grid = CellGrid::new();
    grid.update(&mut state);
    let frame = FrameBuilder::new(CELL)
        .build(&grid, glyphs, &FrameOptions::default())
        .clone();
    let (width, height) = (u32::from(cols) * CELL.width, u32::from(rows) * CELL.height);
    let image = gpu
        .render_to_image(&frame, glyphs, width, height)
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
        let differing = image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(expected.pixels.as_chunks::<4>().0)
            .filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 1))
            .count();
        let actual = path.with_extension("actual.png");
        image.save_png(&actual).expect("write actual");
        panic!(
            "{name}: {differing} pixels differ from the reference (by up to {worst}); actual \
             image written to {}",
            actual.display()
        );
    }
}

#[test]
fn image_sizes_outside_the_limits_are_refused() {
    let Some(mut gpu) = gpu() else { return };
    let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
    let frame = Frame::default();
    for (w, h) in [(0, 8), (8, 0), (MAX_IMAGE_SIDE + 1, 8), (8, u32::MAX)] {
        let result = gpu.render_to_image(&frame, &mut glyphs, w, h);
        assert!(
            matches!(result, Err(GpuError::ImageSize { .. })),
            "{w}x{h}: {result:?}"
        );
    }
}

#[test]
fn an_empty_frame_is_just_the_clear_colour() {
    let Some(mut gpu) = gpu() else { return };
    let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
    let frame = Frame {
        clear_color: [1.0, 0.0, 0.0, 1.0],
        ..Frame::default()
    };
    let image = gpu
        .render_to_image(&frame, &mut glyphs, 1, 1)
        .expect("render");
    assert_eq!(image.pixel(0, 0), [255, 0, 0, 255]);
}

/// One context and one glyph cache over several frames (as in the app) must draw exactly what a
/// fresh context draws: covers incremental atlas uploads, atlas growth and clearing.
#[test]
fn successive_frames_match_a_fresh_context() {
    let Some(mut gpu) = gpu() else { return };
    // A tiny atlas, so later frames make it grow.
    let mut glyphs = GlyphCache::with_atlas_size(SyntheticSource::new(CELL), 16);
    let frames: [&[u8]; 4] = [
        b"\x1b[?25lab",
        b"\x1b[?25labcdefghij\r\nklmnop", // new glyphs: dirty uploads, growth
        "\x1b[?25l\x1b[1mBOLD\x1b[0m 世 🙂".as_bytes(), // both atlases in one frame
        b"\x1b[?25lafter clear",
    ];
    for (i, input) in frames.iter().enumerate() {
        if i == 3 {
            glyphs.clear();
        }
        let (_, reused) = render_with(&mut gpu, &mut glyphs, 12, 3, input);
        let (_, fresh) = render(&mut gpu_or_skip(), 12, 3, input);
        assert_eq!(
            reused,
            fresh,
            "frame {i}: {:?}",
            String::from_utf8_lossy(input)
        );
    }
    assert!(
        glyphs.atlas(AtlasFormat::Gray8).size() > 16,
        "the atlas grew during the test"
    );
}

fn gpu_or_skip() -> GpuContext {
    gpu().expect("GPU present (checked by the caller)")
}

#[test]
fn a_full_screen_draws() {
    let Some(mut gpu) = gpu() else { return };
    let line: String = ('!'..='~').cycle().take(200).collect();
    let input = format!("\x1b[?25l{}", vec![line; 60].join("\r\n"));
    let (frame, image) = render(&mut gpu, 200, 60, input.as_bytes());
    assert_eq!(frame.glyphs.len(), 200 * 60, "every cell has a glyph");
    assert_eq!((image.width, image.height), (1600, 960));
    let last = frame.glyphs.last().expect("glyphs");
    let (x, y) = (last.origin[0] as u32, last.origin[1] as u32);
    assert_eq!(
        image.pixel(x, y),
        [255, 255, 255, 255],
        "the last glyph is drawn"
    );
}

/// A colour glyph bigger than its cells: scaled down by the GPU.
struct BigEmoji;

impl GlyphSource for BigEmoji {
    fn rasterize(&mut self, _grapheme: &str, _style: FontStyle) -> Option<RasterGlyph> {
        // Opaque blue, premultiplied BGRA.
        let pixel = [255, 0, 0, 255];
        Some(RasterGlyph {
            width: 40,
            height: 40,
            left: 0,
            top: -10,
            format: AtlasFormat::Bgra8,
            pixels: pixel.repeat(40 * 40),
        })
    }
}

#[test]
fn oversized_colour_glyphs_are_scaled_into_their_cells() {
    let Some(mut gpu) = gpu() else { return };
    let mut glyphs = GlyphCache::new(BigEmoji);
    let (frame, image) = render_with(&mut gpu, &mut glyphs, 4, 2, "\x1b[?25l🙂".as_bytes());
    let g = frame.glyphs[0];
    assert_eq!(g.size, [16.0, 16.0]);
    assert_eq!(
        image.pixel(8, 8),
        [0, 0, 255, 255],
        "inside: the glyph's colour"
    );
    assert_eq!(
        image.pixel(17, 8),
        [0, 0, 0, 255],
        "beyond its two cells: background"
    );
}

/// Frames of different sizes on one context: instance buffers are reused across the three
/// in-flight slots and grow when a frame needs more room.
#[test]
fn instance_buffers_are_reused_and_grow() {
    let Some(mut gpu) = gpu() else { return };
    let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
    let small: &[u8] = b"\x1b[?25lhi";
    let full = format!("\x1b[?25l{}", "x".repeat(40 * 10));
    let (_, first) = render_with(&mut gpu, &mut glyphs, 40, 10, small);
    for _ in 0..4 {
        let (frame, image) = render_with(&mut gpu, &mut glyphs, 40, 10, full.as_bytes());
        assert_eq!(frame.glyphs.len(), 400);
        let (x, y) = (
            frame.glyphs[399].origin[0] as u32,
            frame.glyphs[399].origin[1] as u32,
        );
        assert_eq!(
            image.pixel(x, y),
            [255, 255, 255, 255],
            "the last glyph is drawn"
        );
    }
    let (_, again) = render_with(&mut gpu, &mut glyphs, 40, 10, small);
    assert_eq!(again, first, "a small frame after big ones draws the same");
}

/// End to end without a window: render thread → offscreen surface.
#[test]
fn the_render_thread_draws_into_an_image() {
    let Some(gpu) = gpu() else { return };
    let (surface, image) = ImageSurface::new(gpu);
    let (sender, receiver) = render_channel();
    let (returned_tx, returned) = std::sync::mpsc::channel();
    let thread = RenderThread::spawn(
        receiver,
        sender.clone(),
        RenderConfig {
            surface,
            fonts: Box::new(|_| (SyntheticSource::new(CELL), CELL)),
            give_back: Box::new(move |state| {
                let _ = returned_tx.send(state);
            }),
            on_grid_size: Box::new(|_, _| {}),
            padding_pt: 0.0,
            blink_interval: std::time::Duration::from_secs(3600),
        },
    )
    .expect("spawn");
    sender.send(RenderMsg::Resize {
        width: 80,
        height: 48,
        scale: 1.0,
    });
    let mut terminal = Terminal::new(10, 3).expect("terminal");
    terminal.write(b"\x1b[?25l\x1b]11;#102030\x07x");
    let state = terminal.take_render_state().expect("state");
    sender.send(RenderMsg::Frame(
        state.begin_update(&mut terminal).expect("update"),
    ));
    let _state = returned
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("state returned");
    thread.flush();
    let image = image.latest().expect("a frame was drawn");
    assert_eq!((image.width, image.height), (80, 48));
    assert_eq!(image.pixel(79, 47), [0x10, 0x20, 0x30, 255], "background");
    assert!(
        image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p == &[255, 255, 255, 255]),
        "the glyph is drawn"
    );
}

/// A layer that isn't in a window still gives drawables: frames are drawn and presented.
#[test]
fn a_layer_surface_draws_without_errors() {
    let Some(gpu) = gpu() else { return };
    let layer = objc2_quartz_core::CAMetalLayer::new();
    let mut surface = LayerSurface::new(gpu, layer);
    surface.resize(64, 32);
    let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
    let frame = Frame {
        clear_color: [0.0, 0.0, 1.0, 1.0],
        ..Frame::default()
    };
    let mut presented = 0;
    for _ in 0..5 {
        if surface.draw_frame(&frame, &mut glyphs).expect("draw") {
            presented += 1;
        }
    }
    assert!(presented > 0, "no frame presented to the layer");
}
