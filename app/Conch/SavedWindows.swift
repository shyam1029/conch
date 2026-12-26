import CoreGraphics
import Foundation

/// A terminal as it's saved for the next launch: its profile and the folder it was in. Never its
/// command, environment or contents: those come from the config (or are gone with the shell).
struct SavedTerminal: Codable, Hashable, Sendable {
    var profile: String
    var folder: String
}

/// A tab: its panes as laid out, and which had focus.
struct SavedTab: Codable, Equatable, Sendable {
    var layout: SplitTree<SavedTerminal>
    /// The focused pane, counting panes first to last.
    var focused: Int
}

/// A window and its tabs.
struct SavedWindow: Codable, Equatable, Sendable {
    /// Where it was on screen (screen coordinates, origin at the bottom left).
    var frame: CGRect
    var tabs: [SavedTab]
    /// The tab in front.
    var selected: Int
}

/// The windows open when Conch last quit (or last saved), front to back, for reopening them at
/// launch. Read with `decode`, which checks it: the file could be from a newer Conch, damaged or
/// edited by hand.
struct SavedWindows: Codable, Equatable, Sendable {
    static let currentVersion = 1
    /// Limits on what's read back.
    static let maxBytes = 1 << 20
    static let maxWindows = 50
    static let maxTabs = 50
    static let maxPanes = 32

    var version = Self.currentVersion
    var windows: [SavedWindow]

    func encoded() -> Data? {
        try? JSONEncoder().encode(self)
    }

    /// The saved windows in `data`, checked; `nil` if it isn't a file this version can use.
    static func decode(_ data: Data) -> SavedWindows? {
        guard data.count <= maxBytes,
            let saved = try? JSONDecoder().decode(Self.self, from: data),
            saved.version == currentVersion
        else { return nil }
        return saved.checked()
    }

    /// Within the limits, with choices that point nowhere fixed: tabs with too many panes and
    /// windows without tabs (or without a usable frame) are dropped.
    func checked() -> SavedWindows {
        var result = self
        result.windows = windows.prefix(Self.maxWindows).compactMap { window in
            var window = window
            window.tabs = window.tabs.prefix(Self.maxTabs).compactMap { tab in
                let panes = tab.layout.leaves.count
                guard panes <= Self.maxPanes else { return nil }
                var tab = tab
                if !(0..<panes).contains(tab.focused) {
                    tab.focused = 0
                }
                return tab
            }
            let frame = window.frame
            let usable = [frame.minX, frame.minY, frame.width, frame.height].allSatisfy(\.isFinite)
                && frame.width >= 1 && frame.height >= 1
            guard usable, !window.tabs.isEmpty else { return nil }
            if !window.tabs.indices.contains(window.selected) {
                window.selected = 0
            }
            return window
        }
        return result
    }

    /// Where to put a window saved at `frame` on the screens connected now (`visibleFrames`,
    /// the main screen first): where it was if its title bar is on a screen (so it can be
    /// dragged), else centred on the main screen, shrunk to fit.
    static func placed(_ frame: CGRect, on visibleFrames: [CGRect]) -> CGRect {
        guard let main = visibleFrames.first else { return frame }
        let titleBar = CGRect(x: frame.minX, y: frame.maxY - 28, width: frame.width, height: 28)
        let reachable = visibleFrames.contains { screen in
            let overlap = screen.intersection(titleBar)
            return !overlap.isNull && overlap.width >= min(100, frame.width) && overlap.height > 0
        }
        if reachable {
            return frame
        }
        let size = CGSize(width: min(frame.width, main.width), height: min(frame.height, main.height))
        return CGRect(
            x: main.midX - size.width / 2, y: main.midY - size.height / 2,
            width: size.width, height: size.height)
    }
}
