//! A glyph atlas: one big texture that many small glyph bitmaps are packed into, so the GPU can
//! draw a whole screen of text from a single texture.
//!
//! Packing uses *shelves*: rows of glyphs of similar height, filled left to right. That's simple,
//! fast and wastes little space for text, where most glyphs are about the same height. When the
//! atlas is full it doubles in size (up to [`MAX_ATLAS_SIZE`]); the caller decides what to do
//! beyond that (the glyph cache clears it and starts over).

/// The largest atlas side, in pixels (Metal supports 16384 on Apple silicon; 8192 is plenty and
/// keeps an atlas at most 256 MiB even in BGRA).
pub const MAX_ATLAS_SIZE: u32 = 8192;

/// Empty pixels kept between glyphs so texture filtering never bleeds one into another.
pub(crate) const PADDING: u32 = 1;

/// Pixel format of an atlas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AtlasFormat {
    /// One byte per pixel: coverage for ordinary text, tinted with the text colour when drawn.
    Gray8,
    /// Four bytes per pixel, premultiplied BGRA: colour glyphs such as emoji.
    Bgra8,
}

impl AtlasFormat {
    /// Bytes per pixel.
    pub fn bytes_per_pixel(self) -> u32 {
        match self {
            AtlasFormat::Gray8 => 1,
            AtlasFormat::Bgra8 => 4,
        }
    }
}

/// A rectangle in an atlas, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct AtlasRect {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

impl AtlasRect {
    fn union(self, other: AtlasRect) -> AtlasRect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        AtlasRect {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }
}

/// A row of glyphs.
#[derive(Debug, Clone, Copy)]
struct Shelf {
    y: u32,
    height: u32,
    next_x: u32,
}

/// A square glyph atlas, kept on the CPU; the renderer uploads [`take_dirty`](Atlas::take_dirty)
/// regions to its GPU texture, and recreates the texture whenever
/// [`generation`](Atlas::generation) changes.
#[derive(Debug, Clone)]
pub struct Atlas {
    format: AtlasFormat,
    size: u32,
    /// Largest size [`grow`](Self::grow) may reach ([`MAX_ATLAS_SIZE`] unless lowered).
    max_size: u32,
    data: Vec<u8>,
    shelves: Vec<Shelf>,
    /// Top of the space below the last shelf.
    next_shelf_y: u32,
    dirty: Option<AtlasRect>,
    generation: u64,
}

/// A process-wide unique generation number.
fn next_generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Atlas {
    /// Creates an empty `size` × `size` atlas.
    ///
    /// # Panics
    ///
    /// If `size` is zero or larger than [`MAX_ATLAS_SIZE`].
    pub fn new(format: AtlasFormat, size: u32) -> Self {
        assert!(
            (1..=MAX_ATLAS_SIZE).contains(&size),
            "atlas size {size} out of range"
        );
        Self {
            format,
            size,
            max_size: MAX_ATLAS_SIZE,
            data: vec![0; byte_len(format, size)],
            shelves: Vec::new(),
            next_shelf_y: 0,
            dirty: None,
            generation: next_generation(),
        }
    }

    /// Reserves space for a `width` × `height` bitmap, or returns `None` if it doesn't fit (or
    /// is empty). Doesn't grow the atlas; see [`grow`](Self::grow).
    pub fn allocate(&mut self, width: u32, height: u32) -> Option<AtlasRect> {
        if width == 0 || height == 0 || width > self.size || height > self.size {
            return None;
        }
        // The best existing shelf: tall enough, not much taller (to limit wasted space), with
        // room left; prefer the tightest.
        let side = self.size;
        // Shelves are rounded up to a multiple of 4, so small glyphs may use a shelf up to that.
        let tallest_ok = (height + height / 2).max(height.next_multiple_of(4));
        let fits =
            |s: &Shelf| s.height >= height && s.height <= tallest_ok && s.next_x + width <= side;
        let best = self
            .shelves
            .iter()
            .enumerate()
            .filter(|(_, s)| fits(s))
            .min_by_key(|(_, s)| s.height)
            .map(|(index, _)| index);
        let index = if let Some(index) = best {
            index
        } else {
            // Round new shelves up to a multiple of 4 so glyphs of nearly the same height share
            // them instead of each opening its own.
            let shelf_height = height.next_multiple_of(4).min(side);
            if self.next_shelf_y + shelf_height > side {
                return None;
            }
            self.shelves.push(Shelf {
                y: self.next_shelf_y,
                height: shelf_height,
                next_x: 0,
            });
            self.next_shelf_y += shelf_height + PADDING;
            self.shelves.len() - 1
        };
        let row = &mut self.shelves[index];
        let rect = AtlasRect {
            x: row.next_x,
            y: row.y,
            width,
            height,
        };
        row.next_x += width + PADDING;
        Some(rect)
    }

    /// Copies a bitmap into `rect` (from [`allocate`](Self::allocate)), row by row, and marks it
    /// for upload.
    ///
    /// # Panics
    ///
    /// If `pixels` isn't exactly `rect.width × rect.height` pixels, or `rect` lies outside.
    pub fn write(&mut self, rect: AtlasRect, pixels: &[u8]) {
        let bpp = self.format.bytes_per_pixel() as usize;
        let row_len = rect.width as usize * bpp;
        assert_eq!(
            pixels.len(),
            row_len * rect.height as usize,
            "wrong number of pixels for a {}x{} glyph",
            rect.width,
            rect.height
        );
        let inside =
            |start: u32, len: u32| start.checked_add(len).is_some_and(|end| end <= self.size);
        assert!(
            inside(rect.x, rect.width) && inside(rect.y, rect.height),
            "{rect:?} outside a {} atlas",
            self.size
        );
        let stride = self.size as usize * bpp;
        for (row, src) in pixels.chunks_exact(row_len).enumerate() {
            let start = (rect.y as usize + row) * stride + rect.x as usize * bpp;
            self.data[start..start + row_len].copy_from_slice(src);
        }
        self.mark_dirty(rect);
    }

    /// Sets the size [`grow`](Self::grow) may reach (to bound memory, or in tests). Clamped to
    /// between the current size and [`MAX_ATLAS_SIZE`].
    pub fn set_max_size(&mut self, max_size: u32) {
        self.max_size = max_size.clamp(self.size, MAX_ATLAS_SIZE);
    }

    /// Doubles the atlas size, keeping all contents and allocations. Returns `false` (and
    /// changes nothing) at the maximum size. Changes the [`generation`](Self::generation).
    pub fn grow(&mut self) -> bool {
        let new_size = self.size * 2;
        if new_size > self.max_size {
            return false;
        }
        let bpp = self.format.bytes_per_pixel() as usize;
        let mut data = vec![0; byte_len(self.format, new_size)];
        let (old_stride, new_stride) = (self.size as usize * bpp, new_size as usize * bpp);
        for (row, src) in self.data.chunks_exact(old_stride).enumerate() {
            let start = row * new_stride;
            data[start..start + old_stride].copy_from_slice(src);
        }
        self.data = data;
        self.size = new_size;
        self.generation = next_generation();
        self.dirty = Some(self.full());
        true
    }

    /// Frees all space and zeroes the contents. Changes the [`generation`](Self::generation).
    pub fn clear(&mut self) {
        self.data.fill(0);
        self.shelves.clear();
        self.next_shelf_y = 0;
        self.generation = next_generation();
        self.dirty = Some(self.full());
    }

    /// The area written since the last [`take_dirty`](Self::take_dirty), if any, without
    /// clearing it (so an upload that fails can be retried).
    pub fn dirty(&self) -> Option<AtlasRect> {
        self.dirty
    }

    /// The area written since the last call (to upload to the GPU), if any.
    pub fn take_dirty(&mut self) -> Option<AtlasRect> {
        self.dirty.take()
    }

    /// The pixels, row by row (`size × size × bytes_per_pixel` bytes).
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Side length in pixels.
    pub fn size(&self) -> u32 {
        self.size
    }

    /// The size [`grow`](Self::grow) may reach.
    pub fn max_size(&self) -> u32 {
        self.max_size
    }

    /// Pixel format.
    pub fn format(&self) -> AtlasFormat {
        self.format
    }

    /// Changes whenever the atlas is resized or cleared: the GPU texture must be recreated (and
    /// fully uploaded). Unique across all atlases in the process, so a GPU copy can't mistake
    /// one atlas for another. Growing keeps every allocated rectangle valid (pixel positions don't move;
    /// only the size changes, so divide by [`size`](Self::size) at draw time); clearing frees them.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn mark_dirty(&mut self, rect: AtlasRect) {
        self.dirty = Some(self.dirty.map_or(rect, |dirty| dirty.union(rect)));
    }

    fn full(&self) -> AtlasRect {
        AtlasRect {
            x: 0,
            y: 0,
            width: self.size,
            height: self.size,
        }
    }
}

fn byte_len(format: AtlasFormat, size: u32) -> usize {
    size as usize * size as usize * format.bytes_per_pixel() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u32, y: u32, width: u32, height: u32) -> AtlasRect {
        AtlasRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn new_atlas_is_empty_and_clean() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 64);
        assert_eq!(atlas.size(), 64);
        assert_eq!(atlas.data().len(), 64 * 64);
        assert!(atlas.data().iter().all(|&b| b == 0));
        assert_eq!(atlas.take_dirty(), None);
    }

    #[test]
    fn bgra_atlas_uses_four_bytes_per_pixel() {
        let atlas = Atlas::new(AtlasFormat::Bgra8, 32);
        assert_eq!(atlas.data().len(), 32 * 32 * 4);
        assert_eq!(AtlasFormat::Bgra8.bytes_per_pixel(), 4);
    }

    #[test]
    fn allocations_never_overlap_and_keep_a_gap() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 128);
        let mut rects = Vec::new();
        while let Some(r) = atlas.allocate(10, 14) {
            rects.push(r);
        }
        assert!(rects.len() > 50, "packed only {}", rects.len());
        for (i, a) in rects.iter().enumerate() {
            assert!(
                a.x + a.width <= 128 && a.y + a.height <= 128,
                "{a:?} outside"
            );
            for b in &rects[i + 1..] {
                let apart = a.x + a.width + PADDING <= b.x
                    || b.x + b.width + PADDING <= a.x
                    || a.y + a.height + PADDING <= b.y
                    || b.y + b.height + PADDING <= a.y;
                assert!(apart, "{a:?} and {b:?} touch");
            }
        }
    }

    #[test]
    fn shorter_glyphs_reuse_a_taller_shelf() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 128);
        let tall = atlas.allocate(10, 20).expect("tall");
        let short = atlas.allocate(10, 16).expect("short");
        assert_eq!(short.y, tall.y, "same shelf");
        assert!(short.x > tall.x);
    }

    #[test]
    fn too_large_requests_fail() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 32);
        assert_eq!(atlas.allocate(40, 4), None);
        assert_eq!(atlas.allocate(0, 4), None, "empty glyphs aren't stored");
    }

    #[test]
    fn writing_copies_rows_and_marks_the_area_dirty() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 16);
        let r = atlas.allocate(2, 3).expect("room");
        atlas.write(r, &[1, 2, 3, 4, 5, 6]);
        let row = |y: u32| {
            let start = ((r.y + y) * 16 + r.x) as usize;
            atlas.data()[start..start + 2].to_vec()
        };
        assert_eq!(
            (row(0), row(1), row(2)),
            (vec![1, 2], vec![3, 4], vec![5, 6])
        );
        assert_eq!(atlas.take_dirty(), Some(r));
        assert_eq!(atlas.take_dirty(), None, "taken");
    }

    #[test]
    fn dirty_area_is_the_union_of_writes() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 64);
        let a = atlas.allocate(4, 4).expect("a");
        let b = atlas.allocate(4, 4).expect("b");
        atlas.write(a, &[9; 16]);
        atlas.write(b, &[9; 16]);
        let dirty = atlas.take_dirty().expect("dirty");
        assert_eq!(dirty, rect(a.x, a.y, b.x + b.width - a.x, 4));
    }

    #[test]
    #[should_panic(expected = "pixels")]
    fn writing_the_wrong_amount_of_pixels_panics() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 16);
        let r = atlas.allocate(2, 2).expect("room");
        atlas.write(r, &[1, 2, 3]);
    }

    #[test]
    fn growing_doubles_the_size_and_keeps_contents() {
        let mut atlas = Atlas::new(AtlasFormat::Bgra8, 16);
        let r = atlas.allocate(2, 1).expect("room");
        atlas.write(r, &[1, 2, 3, 4, 5, 6, 7, 8]);
        let generation = atlas.generation();
        assert!(atlas.grow());
        assert_eq!(atlas.size(), 32);
        assert_ne!(
            atlas.generation(),
            generation,
            "the GPU texture must be recreated"
        );
        let start = ((r.y * 32 + r.x) * 4) as usize;
        assert_eq!(&atlas.data()[start..start + 8], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            atlas.take_dirty(),
            Some(rect(0, 0, 32, 32)),
            "everything re-uploads"
        );
        // Existing allocations stay valid and new space opens up.
        assert!(atlas.allocate(20, 20).is_some());
    }

    #[test]
    fn growth_stops_at_the_maximum() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 16);
        atlas.set_max_size(32);
        assert!(atlas.grow());
        assert!(!atlas.grow());
        assert_eq!(atlas.size(), 32);
    }

    #[test]
    fn max_size_is_clamped() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 64);
        atlas.set_max_size(8);
        assert_eq!(atlas.max_size(), 64, "never below the current size");
        atlas.set_max_size(1 << 20);
        assert_eq!(atlas.max_size(), MAX_ATLAS_SIZE);
    }

    #[test]
    fn growing_keeps_every_row_of_a_glyph_below_the_top() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 16);
        atlas.allocate(16, 3).expect("first shelf");
        let r = atlas.allocate(3, 4).expect("second shelf");
        assert!(r.y > 0);
        let pixels: Vec<u8> = (1..=12).collect();
        atlas.write(r, &pixels);
        assert!(atlas.grow());
        for row in 0..4 {
            let start = ((r.y + row) * 32 + r.x) as usize;
            let expected = &pixels[(row * 3) as usize..(row * 3 + 3) as usize];
            assert_eq!(&atlas.data()[start..start + 3], expected, "row {row}");
        }
    }

    #[test]
    fn mixed_sizes_never_overlap_across_growth() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 32);
        let mut rects = Vec::new();
        let mut seed: u32 = 12345;
        for _ in 0..400 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let (w, h) = (3 + (seed >> 8) % 38, 3 + (seed >> 16) % 38);
            let rect = loop {
                if let Some(rect) = atlas.allocate(w, h) {
                    break rect;
                }
                assert!(atlas.grow(), "ran out of room at {} glyphs", rects.len());
            };
            rects.push(rect);
        }
        let size = atlas.size();
        for (i, a) in rects.iter().enumerate() {
            assert!(a.x + a.width <= size && a.y + a.height <= size);
            for b in &rects[i + 1..] {
                let apart = a.x + a.width + PADDING <= b.x
                    || b.x + b.width + PADDING <= a.x
                    || a.y + a.height + PADDING <= b.y
                    || b.y + b.height + PADDING <= a.y;
                assert!(apart, "{a:?} and {b:?} touch");
            }
        }
    }

    #[test]
    fn small_glyphs_share_rounded_shelves() {
        for height in [1, 2, 5] {
            let mut atlas = Atlas::new(AtlasFormat::Gray8, 256);
            let ys: Vec<u32> = (0..10)
                .map(|_| atlas.allocate(10, height).expect("room").y)
                .collect();
            assert!(ys.iter().all(|&y| y == ys[0]), "height {height}: {ys:?}");
        }
    }

    #[test]
    fn much_taller_glyphs_get_a_new_shelf() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 128);
        let short = atlas.allocate(10, 8).expect("short");
        let tall = atlas.allocate(10, 20).expect("tall");
        assert_ne!(short.y, tall.y);
    }

    #[test]
    fn a_full_row_continues_on_a_new_shelf_until_the_atlas_is_full() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 16);
        let first = atlas.allocate(10, 4).expect("first");
        let second = atlas.allocate(10, 4).expect("second");
        assert_ne!(first.y, second.y, "no room left in the first row");
        while atlas.allocate(10, 4).is_some() {}
        assert_eq!(atlas.allocate(10, 4), None);
    }

    #[test]
    fn generations_are_unique_across_atlases_and_dirty_can_be_peeked() {
        let mut a = Atlas::new(AtlasFormat::Gray8, 16);
        let b = Atlas::new(AtlasFormat::Gray8, 16);
        assert_ne!(a.generation(), b.generation());
        let r = a.allocate(2, 2).expect("room");
        a.write(r, &[1; 4]);
        assert_eq!(a.dirty(), Some(r));
        assert_eq!(a.dirty(), Some(r), "peeking keeps it");
        assert_eq!(a.take_dirty(), Some(r));
        assert_eq!(a.dirty(), None);
    }

    #[test]
    fn clearing_marks_everything_dirty() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 16);
        atlas.clear();
        assert_eq!(atlas.take_dirty(), Some(rect(0, 0, 16, 16)));
    }

    #[test]
    #[should_panic(expected = "outside")]
    fn writing_outside_the_atlas_panics() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 16);
        atlas.write(rect(u32::MAX, 0, 2, 1), &[1, 2]);
    }

    #[test]
    fn clearing_frees_all_space() {
        let mut atlas = Atlas::new(AtlasFormat::Gray8, 16);
        while atlas.allocate(6, 6).is_some() {}
        let generation = atlas.generation();
        atlas.clear();
        assert_ne!(atlas.generation(), generation);
        assert!(atlas.allocate(6, 6).is_some());
        assert!(atlas.data().iter().all(|&b| b == 0));
    }
}
