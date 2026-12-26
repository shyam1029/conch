import CoreGraphics
import Foundation
import Testing

// SavedWindows.swift and SplitTree.swift are compiled into this test bundle.

@Suite("Saved windows")
struct SavedWindowsTests {
    let terminal = SavedTerminal(profile: "work", folder: "/Users/me/src")

    func window(tabs: Int = 1, selected: Int = 0) -> SavedWindow {
        let tab = SavedTab(layout: .leaf(terminal), focused: 0)
        return SavedWindow(
            frame: CGRect(x: 100, y: 100, width: 800, height: 600),
            tabs: Array(repeating: tab, count: tabs), selected: selected)
    }

    @Test func windowsSurviveBeingSavedAndRead() throws {
        let saved = SavedWindows(windows: [window(tabs: 2, selected: 1)])
        let data = try #require(saved.encoded())
        #expect(SavedWindows.decode(data) == saved)
    }

    @Test func unusableFilesAreIgnored() throws {
        #expect(SavedWindows.decode(Data("not json".utf8)) == nil)
        var future = SavedWindows(windows: [window()])
        future.version = SavedWindows.currentVersion + 1
        #expect(SavedWindows.decode(try #require(future.encoded())) == nil, "a newer format")
        let huge = Data(repeating: 0x20, count: SavedWindows.maxBytes + 1)
        #expect(SavedWindows.decode(huge) == nil)
    }

    @Test func outOfRangeChoicesAreFixed() throws {
        var broken = window(tabs: 2, selected: 7)
        broken.tabs[0].focused = 9
        let fixed = SavedWindows(windows: [broken, window(tabs: 0)]).checked()
        #expect(fixed.windows.count == 1, "a window without tabs is dropped")
        #expect(fixed.windows[0].selected == 0)
        #expect(fixed.windows[0].tabs[0].focused == 0)
    }

    @Test func oversizedLayoutsAreLimited() {
        let many = SavedWindows(
            windows: Array(repeating: window(tabs: SavedWindows.maxTabs + 5), count: SavedWindows.maxWindows + 5)
        ).checked()
        #expect(many.windows.count == SavedWindows.maxWindows)
        #expect(many.windows[0].tabs.count == SavedWindows.maxTabs)
        var deep: SplitTree<SavedTerminal> = .leaf(terminal)
        for _ in 0..<(SavedWindows.maxPanes + 1) {
            deep = .split(axis: .vertical, ratio: 0.5, first: .leaf(terminal), second: deep)
        }
        let checked = SavedWindows(windows: [SavedWindow(
            frame: CGRect(x: 0, y: 0, width: 800, height: 600),
            tabs: [SavedTab(layout: deep, focused: 0)], selected: 0)]).checked()
        #expect(checked.windows.isEmpty, "a tab with too many panes is dropped")
    }

    @Test func aWindowStaysWhereItWasIfThatsOnAScreen() {
        let screens = [CGRect(x: 0, y: 0, width: 1440, height: 875)]
        let frame = CGRect(x: 200, y: 100, width: 800, height: 600)
        #expect(SavedWindows.placed(frame, on: screens) == frame)
    }

    @Test func aWindowOffEveryScreenComesBackOntoTheFirst() {
        let screens = [CGRect(x: 0, y: 0, width: 1440, height: 875)]
        // On a display that's no longer connected.
        let placed = SavedWindows.placed(CGRect(x: 3000, y: 200, width: 800, height: 600), on: screens)
        #expect(screens[0].contains(placed))
        #expect(placed.size == CGSize(width: 800, height: 600))
        // Bigger than the screen: shrunk to fit.
        let big = SavedWindows.placed(CGRect(x: 0, y: 0, width: 3000, height: 2000), on: screens)
        #expect(screens[0].contains(big))
    }
}
