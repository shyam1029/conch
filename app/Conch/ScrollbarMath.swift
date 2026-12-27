/// A pane's scrollbar arithmetic, apart from AppKit.
enum ScrollbarMath {
    /// The view's place in the history, in rows.
    struct Position: Equatable {
        var total: UInt64 = 0
        /// The first visible row.
        var offset: UInt64 = 0
        /// Visible rows.
        var len: UInt64 = 0

        /// The last offset: the view at the live screen.
        var bottom: UInt64 { total > len ? total - len : 0 }
    }

    /// Whether there's anything to scroll: full-screen programs have no history.
    static func isShown(_ position: Position, alternateScreen: Bool) -> Bool {
        !alternateScreen && position.total > position.len
    }

    /// The scroller's value (0 at the top) and knob proportion.
    static func knob(_ position: Position) -> (value: Double, proportion: Double) {
        guard position.total > position.len else { return (1, 1) }
        return (
            Double(min(position.offset, position.bottom)) / Double(position.bottom),
            Double(position.len) / Double(position.total)
        )
    }

    /// The top row for a scroller value.
    static func row(atValue value: Double, in position: Position) -> UInt64 {
        guard value.isFinite else { return 0 }
        return UInt64((min(max(value, 0), 1) * Double(position.bottom)).rounded())
    }

    /// Whether a change of place should show an overlay scroller: the view moved, other than by
    /// following new output at the bottom.
    static func reveals(from old: Position, to new: Position) -> Bool {
        old.offset != new.offset && !(old.offset == old.bottom && new.offset == new.bottom)
    }

    private static func markPixel(_ row: UInt32, total: UInt64, height: Int) -> Int {
        min(Int((Double(row) + 0.5) / Double(total) * Double(height)), height - 1)
    }

    /// The pixel rows (from the top of a track `height` pixels tall) to mark for `rows`, which
    /// are ascending: each once, however many matches share it.
    static func markPixels(rows: [UInt32], total: UInt64, height: Int) -> [Int] {
        guard total > 0, height > 0 else { return [] }
        var pixels: [Int] = []
        for row in rows {
            let pixel = markPixel(row, total: total, height: height)
            if pixels.last != pixel {
                pixels.append(pixel)
            }
        }
        return pixels
    }

    /// The marked row nearest `pixel`, if one is within `reach` pixels.
    static func markRow(
        near pixel: Double, rows: [UInt32], total: UInt64, height: Int, reach: Double
    ) -> UInt32? {
        guard total > 0, height > 0 else { return nil }
        func distance(_ row: UInt32) -> Double {
            abs(Double(markPixel(row, total: total, height: height)) - pixel)
        }
        let nearest = rows.min { distance($0) < distance($1) }
        return nearest.flatMap { distance($0) <= reach ? $0 : nil }
    }

    /// The top row that puts `row` in the middle of the view.
    static func offset(centring row: UInt64, in position: Position) -> UInt64 {
        let half = position.len / 2
        return min(row > half ? row - half : 0, position.bottom)
    }
}
