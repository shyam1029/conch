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
//! All positions are pixels from the top-left of the terminal area, y down.

mod frame;
mod grid;

pub use frame::{Frame, FrameBuilder, GlyphInstance, RectInstance};
pub use grid::{CellGrid, GridCell};
