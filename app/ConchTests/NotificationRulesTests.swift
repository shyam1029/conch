import Foundation
import Testing

// NotificationRules.swift is compiled into this test bundle.

@Suite("Notifications")
struct NotificationRulesTests {
    @Test func aTerminalIsLookedAtOnlyWhenActiveKeyAndSelected() {
        #expect(NotificationRules.isLookedAt(appActive: true, windowKey: true, tabSelected: true, paneVisible: true))
        #expect(!NotificationRules.isLookedAt(appActive: false, windowKey: true, tabSelected: true, paneVisible: true))
        #expect(!NotificationRules.isLookedAt(appActive: true, windowKey: false, tabSelected: true, paneVisible: true))
        #expect(!NotificationRules.isLookedAt(appActive: true, windowKey: true, tabSelected: false, paneVisible: true))
    }

    @Test func onlyLongEnoughCommandsNotifyAndZeroIsOff() {
        #expect(NotificationRules.notifies(seconds: 10, after: 10))
        #expect(!NotificationRules.notifies(seconds: 9.9, after: 10))
        #expect(!NotificationRules.notifies(seconds: 100, after: 0))
    }

    @Test func theTitleIsTheCommandLineShortened() {
        #expect(NotificationRules.title(command: "make test") == "make test")
        #expect(NotificationRules.title(command: "a \\\nb") == "a \\ b")
        #expect(NotificationRules.title(command: "") == "Command finished")
        let long = NotificationRules.title(command: String(repeating: "x", count: 100))
        #expect(long == String(repeating: "x", count: 59) + "\u{2026}")
    }

    @Test func theBodySaysHowItEnded() {
        #expect(NotificationRules.body(exitCode: 0, duration: "12s") == "Succeeded in 12s")
        #expect(NotificationRules.body(exitCode: 1, duration: "12s") == "Failed (exit 1) after 12s")
        #expect(NotificationRules.body(exitCode: nil, duration: "12s") == "Finished after 12s")
    }

    @Test func aPaneHiddenByZoomIsNotLookedAt() {
        #expect(
            !NotificationRules.isLookedAt(
                appActive: true, windowKey: true, tabSelected: true, paneVisible: false))
    }

    @Test func aTerminalsProgramNotificationsReplaceEachOther() {
        let terminal = UUID()
        #expect(
            NotificationRules.programIdentifier(terminal: terminal)
                == "program-\(terminal.uuidString)")
    }
}
