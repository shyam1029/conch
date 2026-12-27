import Testing

struct ScrollbarMathTests {
    private let history = ScrollbarMath.Position(total: 1000, offset: 450, len: 100)

    @Test func theKnobShowsTheViewsPlaceAndShare() {
        let knob = ScrollbarMath.knob(history)
        #expect(knob.value == 0.5)
        #expect(knob.proportion == 0.1)
    }

    @Test func aKnobPositionIsARow() {
        #expect(ScrollbarMath.row(atValue: 0, in: history) == 0)
        #expect(ScrollbarMath.row(atValue: 0.5, in: history) == 450)
        #expect(ScrollbarMath.row(atValue: 1, in: history) == 900)
        #expect(ScrollbarMath.row(atValue: 2, in: history) == 900)
        #expect(ScrollbarMath.row(atValue: .nan, in: history) == 0)
    }

    @Test func thereIsNoScrollbarWithoutHistoryOrInFullScreenPrograms() {
        #expect(ScrollbarMath.isShown(history, alternateScreen: false))
        #expect(!ScrollbarMath.isShown(history, alternateScreen: true))
        let screenOnly = ScrollbarMath.Position(total: 100, offset: 0, len: 100)
        #expect(!ScrollbarMath.isShown(screenOnly, alternateScreen: false))
    }

    @Test func scrollingRevealsItButOutputDoesNot() {
        func at(_ offset: UInt64, of total: UInt64) -> ScrollbarMath.Position {
            .init(total: total, offset: offset, len: 100)
        }
        // Output at the bottom moves the view along with it.
        #expect(!ScrollbarMath.reveals(from: at(900, of: 1000), to: at(950, of: 1050)))
        // Output while scrolled up leaves the view where it is.
        #expect(!ScrollbarMath.reveals(from: at(500, of: 1000), to: at(500, of: 1050)))
        #expect(ScrollbarMath.reveals(from: at(900, of: 1000), to: at(890, of: 1000)))
        #expect(ScrollbarMath.reveals(from: at(890, of: 1000), to: at(900, of: 1000)))
    }

    @Test func marksShareAPixelRow() {
        let rows: [UInt32] = [0, 1, 2, 500, 999]
        #expect(ScrollbarMath.markPixels(rows: rows, total: 1000, height: 100) == [0, 50, 99])
        #expect(ScrollbarMath.markPixels(rows: rows, total: 0, height: 100) == [])
        #expect(ScrollbarMath.markPixels(rows: rows, total: 1000, height: 0) == [])
        let many = (0..<4096).map { UInt32($0) }
        #expect(ScrollbarMath.markPixels(rows: many, total: 4096, height: 300).count == 300)
    }

    @Test func aClickNearAMarkFindsItsRow() {
        let rows: [UInt32] = [100, 500, 520]
        func row(at pixel: Double) -> UInt32? {
            ScrollbarMath.markRow(near: pixel, rows: rows, total: 1000, height: 100, reach: 3)
        }
        #expect(row(at: 11) == 100)
        #expect(row(at: 52.4) == 520)
        #expect(row(at: 30) == nil)
    }

    @Test func aMarkedRowIsBroughtToTheMiddle() {
        #expect(ScrollbarMath.offset(centring: 500, in: history) == 450)
        #expect(ScrollbarMath.offset(centring: 10, in: history) == 0)
        #expect(ScrollbarMath.offset(centring: 999, in: history) == 900)
    }
}
