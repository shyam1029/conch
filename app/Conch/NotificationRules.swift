import Foundation

/// When a terminal's notification is posted and what it says. Pure, so it's testable without
/// the notification centre.
enum NotificationRules {
    /// The longest title taken from a command line, in characters.
    private static let titleLength = 60

    /// Whether the person is looking at the terminal: then nothing is posted about it. A pane
    /// isn't visible while another one is zoomed over it.
    static func isLookedAt(
        appActive: Bool, windowKey: Bool, tabSelected: Bool, paneVisible: Bool
    ) -> Bool {
        appActive && windowKey && tabSelected && paneVisible
    }

    /// One identifier for all of a terminal's program notifications, so each replaces the last
    /// instead of piling up.
    static func programIdentifier(terminal: UUID) -> String {
        "program-\(terminal.uuidString)"
    }

    /// Whether a command that ran for `seconds` is worth telling about (`after` is
    /// `notify-after`; 0 turns it off).
    static func notifies(seconds: Double, after: Double) -> Bool {
        after > 0 && seconds >= after
    }

    /// The command line on one line, shortened.
    static func title(command: String) -> String {
        let line = command.split(whereSeparator: \.isNewline).joined(separator: " ")
        if line.isEmpty { return "Command finished" }
        return line.count <= titleLength ? line : line.prefix(titleLength - 1) + "\u{2026}"
    }

    static func body(exitCode: Int32?, duration: String) -> String {
        switch exitCode {
        case 0: "Succeeded in \(duration)"
        case let code?: "Failed (exit \(code)) after \(duration)"
        case nil: "Finished after \(duration)"
        }
    }
}
