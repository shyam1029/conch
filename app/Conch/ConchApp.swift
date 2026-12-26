import AppKit
import Foundation
import SwiftUI

/// The app's entry point: one window with a terminal running the login shell.
@main
struct ConchApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate

    init() {
        // Holding a key repeats it, as terminals expect, instead of opening the accent picker
        // (which would also let the repeats through). Terminal.app and Ghostty do the same.
        UserDefaults.standard.register(defaults: ["ApplePressAndHoldEnabled": false])

        // Before any terminal starts: they read the config when they start.
        AppConfig.shared.loadAtLaunch()

        // Written to stdout on launch, so the bridge can be checked from the command line
        // (scripts/smoke-test-app.sh). FileHandle writes are unbuffered, so the line appears
        // even if the app is stopped right after.
        let conch = conchVersion().toString()
        let libghostty = libghosttyVtVersion().toString()
        let line = "Conch \(conch) (libghostty-vt \(libghostty))\n"
        FileHandle.standardOutput.write(Data(line.utf8))
    }

    var body: some Scene {
        WindowGroup("Conch") {
            ContentView()
        }
        // About 80 x 24 cells of 13 pt Menlo.
        .defaultSize(width: 660, height: 420)
        .commands {
            CommandGroup(before: .toolbar) {
                // Sent to the focused terminal (the first responder), so each terminal has its
                // own size.
                Button("Make Text Bigger") {
                    NSApp.sendAction(#selector(TerminalView.makeTextBigger(_:)), to: nil, from: nil)
                }
                // ⌘+ (and the keypad's +); ⌘= works too (TerminalView.performKeyEquivalent).
                .keyboardShortcut("+", modifiers: .command)
                Button("Make Text Smaller") {
                    NSApp.sendAction(#selector(TerminalView.makeTextSmaller(_:)), to: nil, from: nil)
                }
                .keyboardShortcut("-", modifiers: .command)
                Button("Make Text Normal Size") {
                    NSApp.sendAction(
                        #selector(TerminalView.makeTextNormalSize(_:)), to: nil, from: nil)
                }
                .keyboardShortcut("0", modifiers: .command)
                Divider()
            }
            CommandGroup(after: .appSettings) {
                Button("Open Config File") { AppConfig.shared.openFile() }
                    .keyboardShortcut(",", modifiers: .command)
                Button("Reload Config") { AppConfig.shared.reload(userInitiated: true) }
                    .keyboardShortcut(",", modifiers: [.command, .shift])
                Divider()
                SecureKeyboardEntryToggle(controller: appDelegate.secureInput)
            }
        }
    }
}

/// Quits when the last window closes (it closes when its shell exits).
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    /// Secure Keyboard Entry, switched on only while Conch is the active app.
    let secureInput = SecureInputController()

    func applicationDidFinishLaunching(_ notification: Notification) {
        // Already active at launch: activation may have happened before this delegate was told.
        if NSApp.isActive {
            secureInput.appDidBecomeActive()
        }
        AppConfig.shared.start()
    }

    func applicationDidBecomeActive(_ notification: Notification) {
        secureInput.appDidBecomeActive()
    }

    func applicationDidResignActive(_ notification: Notification) {
        secureInput.appDidResignActive()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }

    func applicationWillTerminate(_ notification: Notification) {
        secureInput.shutdown()
        TerminalViews.shared.stopAll()
    }
}

/// The Conch menu's Secure Keyboard Entry item. A view, so the checkmark follows the setting
/// (reading `isOn` in `body` is what SwiftUI observes).
private struct SecureKeyboardEntryToggle: View {
    let controller: SecureInputController

    var body: some View {
        let isOn = controller.isOn
        Toggle("Secure Keyboard Entry", isOn: Binding(get: { isOn }, set: { _ in controller.toggle() }))
    }
}
