//! Turning wheel and trackpad deltas into whole lines. Trackpads report small fractional
//! amounts in points; they're added up until they make a whole line, so slow scrolling still
//! moves and nothing is lost between events.

/// Lines per notch of a classic mouse wheel (what most terminals use).
const LINES_PER_NOTCH: f64 = 3.0;

/// Accumulates scroll deltas into whole lines.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollAccumulator {
    /// Part of a line not scrolled yet: negative up, positive down.
    pending: f64,
}

impl ScrollAccumulator {
    /// Adds `AppKit`'s `scrollingDeltaY` (positive when the content moves down, which shows
    /// older output) and returns the whole lines to scroll now: negative up (older), positive
    /// down. `precise` deltas (trackpads, Magic Mouse) are in points and become lines of
    /// `cell_height_points`; others are wheel notches of three lines.
    pub fn add(&mut self, delta_y: f64, precise: bool, cell_height_points: f64) -> i32 {
        if !delta_y.is_finite() {
            return 0;
        }
        let lines = if precise {
            -delta_y / cell_height_points.max(1.0)
        } else {
            -delta_y * LINES_PER_NOTCH
        };
        // A change of direction starts over, so leftovers never delay the reversal.
        if self.pending != 0.0 && lines != 0.0 && self.pending.signum() != lines.signum() {
            self.pending = 0.0;
        }
        self.pending += lines;
        let whole = self.pending.trunc();
        self.pending -= whole;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "clamped to the i32 range first"
        )]
        let whole = whole.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        whole
    }

    /// Forgets any partial line (when a scroll gesture ends).
    pub fn reset(&mut self) {
        self.pending = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wheel_notch_is_three_lines() {
        let mut scroll = ScrollAccumulator::default();
        assert_eq!(
            scroll.add(1.0, false, 16.0),
            -3,
            "content moves down: older output, up"
        );
        assert_eq!(scroll.add(-1.0, false, 16.0), 3);
    }

    #[test]
    fn trackpad_points_add_up_to_lines() {
        let mut scroll = ScrollAccumulator::default();
        assert_eq!(scroll.add(10.0, true, 16.0), 0, "less than a line");
        assert_eq!(
            scroll.add(10.0, true, 16.0),
            -1,
            "20 points: one line, 4 left over"
        );
        assert_eq!(
            scroll.add(28.0, true, 16.0),
            -2,
            "4 + 28 = 32 points: two lines"
        );
    }

    #[test]
    fn changing_direction_drops_the_leftover() {
        let mut scroll = ScrollAccumulator::default();
        assert_eq!(scroll.add(12.0, true, 16.0), 0);
        assert_eq!(
            scroll.add(-16.0, true, 16.0),
            1,
            "a full line down, not 4 points less"
        );
    }

    #[test]
    fn nonsense_is_ignored() {
        let mut scroll = ScrollAccumulator::default();
        assert_eq!(scroll.add(f64::NAN, true, 16.0), 0);
        assert_eq!(scroll.add(f64::INFINITY, false, 16.0), 0);
        assert_eq!(
            scroll.add(5.0, true, 0.0),
            -5,
            "a zero cell height counts as one point"
        );
        assert_eq!(scroll.add(1e300, false, 16.0), i32::MIN, "clamped");
    }
}
