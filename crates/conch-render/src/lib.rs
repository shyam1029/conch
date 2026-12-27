//! Rendering for Conch, CPU side: the render thread's copy of the screen ([`CellGrid`]) and the
//! per-frame GPU instance lists built from it ([`FrameBuilder`]).
//!
//! Each frame:
//!
//! 1. the render thread gets the render state from the IO thread (M1 T2), calls
//!    [`CellGrid::update`] (copies only changed rows, marks the state clean) and hands the state
//!    straight back;
//! 2. [`FrameBuilder::build`] turns the grid into two flat lists — rectangles (backgrounds,
//!    underlines, strikethrough, cursor) and glyph quads — using the glyph cache;
//! 3. the GPU pipeline (M1 T7) draws the rectangles, then the glyphs.
//!
//! All positions are pixels in the drawable, y down, starting at [`FrameOptions::origin`] (the
//! padding). Colours are sRGB with straight alpha (all opaque today: faint text is blended toward
//! its background rather than made transparent). Colour glyphs come from a premultiplied BGRA
//! atlas and are drawn as they are; their instance colour is white.
//!
//! Glyphs aren't clipped to their cells: italic overhang, and wide coverage glyphs larger than
//! two cells (some symbol fonts), may reach into neighbouring cells. Oversized colour glyphs
//! (emoji) are scaled to fit their cells.

mod blink;
mod frame;
mod gpu;
mod grid;
mod image;
mod surface;
mod thread;

pub use blink::BlinkTimer;
pub use frame::{
    CellRange, Frame, FrameBuilder, FrameOptions, GlyphInstance, MAX_PREEDIT_CHARS, RectInstance,
    SEARCH_MATCH, SEARCH_SELECTED, SEARCH_TEXT, ThemeOverrides,
};
pub use gpu::{GpuContext, GpuError, MAX_IMAGE_SIDE};
pub use grid::{CellGrid, GridCell};
pub use image::Image;
pub use surface::{ImageHandle, ImageSurface, LayerSurface};
pub use thread::{
    FontFactory, RenderConfig, RenderMsg, RenderReceiver, RenderSender, RenderThread, Surface,
    clamp_size, grid_for, padding_px, render_channel, sane_scale,
};
