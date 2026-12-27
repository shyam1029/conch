import AppKit
import Foundation
import SwiftUI

/// The app's entry point: menus and app-wide settings. Terminal windows are AppKit windows
/// (`TerminalWindows`), opened at launch and with File > New Window.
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
        // Terminal windows aren't SwiftUI scenes, but an App needs one: a settings scene opens
        // only from its menu item, which the config items below replace (a settings window comes
        // in M4).
        Settings {
            EmptyView()
        }
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("New Window") { TerminalWindows.shared.newWindow() }
                    .keyboardShortcut("n", modifiers: .command)
                Button("New Tab") { TerminalWindows.shared.newTab() }
                    .keyboardShortcut("t", modifiers: .command)
                ProfileMenus(profiles: AppConfig.shared.profiles)
            }
            CommandGroup(replacing: .saveItem) {
                // Conch's own Close: the focused pane in a split tab, otherwise the tab. (It
                // replaces AppKit's, whose ⌥ alternate is Close All.)
                Button("Close") {
                    // By key window, not the responder chain: with a panel such as About in
                    // front, the chain would reach the terminal window behind it.
                    // A sheet is key while it's up: Close is for the window under it.
                    guard let front = NSApp.keyWindow else { return }
                    let key = front.sheetParent ?? front
                    if let terminal = key.windowController as? TerminalWindowController {
                        terminal.closePaneOrTab(nil)
                    } else {
                        key.performClose(nil)
                    }
                }
                .keyboardShortcut("w", modifiers: .command)
            }
            CommandGroup(after: .textEditing) {
                // By key window, like Close: a panel in front mustn't send these behind it.
                Button("Find…") { keyTerminalWindow()?.showFind(nil) }
                    .keyboardShortcut("f", modifiers: .command)
                Button("Find Next") { keyTerminalWindow()?.findNext(nil) }
                    .keyboardShortcut("g", modifiers: .command)
                Button("Find Previous") { keyTerminalWindow()?.findPrevious(nil) }
                    .keyboardShortcut("g", modifiers: [.command, .shift])
                Divider()
                CommandItems()
            }
            CommandMenu("Shell") {
                // Sent to the key window's controller (its window's next responder).
                Button("Split Right") { send(#selector(TerminalWindowController.splitRight(_:))) }
                    .keyboardShortcut("d", modifiers: .command)
                Button("Split Down") { send(#selector(TerminalWindowController.splitDown(_:))) }
                    .keyboardShortcut("d", modifiers: [.command, .shift])
                Divider()
                Button("Select Pane on the Left") {
                    send(#selector(TerminalWindowController.selectPaneLeft(_:)))
                }
                .keyboardShortcut(.leftArrow, modifiers: [.command, .option])
                Button("Select Pane on the Right") {
                    send(#selector(TerminalWindowController.selectPaneRight(_:)))
                }
                .keyboardShortcut(.rightArrow, modifiers: [.command, .option])
                Button("Select Pane Above") {
                    send(#selector(TerminalWindowController.selectPaneAbove(_:)))
                }
                .keyboardShortcut(.upArrow, modifiers: [.command, .option])
                Button("Select Pane Below") {
                    send(#selector(TerminalWindowController.selectPaneBelow(_:)))
                }
                .keyboardShortcut(.downArrow, modifiers: [.command, .option])
                Divider()
                Button("Zoom Pane") { send(#selector(TerminalWindowController.toggleZoomPane(_:))) }
                    .keyboardShortcut(.return, modifiers: [.command, .shift])
            }
            CommandGroup(before: .windowList) {
                // Also ⌃⇥ / ⌃⇧⇥ (AppKit's own items), and ⌘1 to ⌘9 (TerminalView).
                Button("Show Previous Tab") {
                    NSApp.sendAction(#selector(NSWindow.selectPreviousTab(_:)), to: nil, from: nil)
                }
                .keyboardShortcut("[", modifiers: [.command, .shift])
                Button("Show Next Tab") {
                    NSApp.sendAction(#selector(NSWindow.selectNextTab(_:)), to: nil, from: nil)
                }
                .keyboardShortcut("]", modifiers: [.command, .shift])
                Divider()
            }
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
            CommandGroup(replacing: .appSettings) {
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

/// Whether the focused terminal has commands, which it keeps current: SwiftUI's menu items
/// aren't asked through `validateMenuItem`.
@MainActor @Observable
final class CommandAvailability {
    static let shared = CommandAvailability()
    var hasCommands = false
}

/// The Edit menu's items for the shell's commands, sent to the focused terminal. A view, so they
/// follow `CommandAvailability`.
private struct CommandItems: View {
    var body: some View {
        Group {
            Button("Jump to Previous Command") {
                send(#selector(TerminalView.jumpToPreviousCommand(_:)))
            }
            .keyboardShortcut(.upArrow, modifiers: .command)
            Button("Jump to Next Command") {
                send(#selector(TerminalView.jumpToNextCommand(_:)))
            }
            .keyboardShortcut(.downArrow, modifiers: .command)
            Button("Select Output") { send(#selector(TerminalView.selectCommandOutput(_:))) }
                .keyboardShortcut("a", modifiers: [.command, .shift])
            Button("Copy Output") { send(#selector(TerminalView.copyCommandOutput(_:))) }
            Button("Copy Command") { send(#selector(TerminalView.copyCommand(_:))) }
        }
        .disabled(!CommandAvailability.shared.hasCommands)
    }
}

/// The terminal window that's key (in front, taking keys), if it is one.
@MainActor
private func keyTerminalWindow() -> TerminalWindowController? {
    NSApp.keyWindow?.windowController as? TerminalWindowController
}

/// Sends a menu action along the responder chain (to the focused terminal, then its window and
/// window controller).
@MainActor
private func send(_ action: Selector) {
    NSApp.sendAction(action, to: nil, from: nil)
}

/// Opens the first window at launch; quits when the last window closes (a window closes when
/// its last shell exits).
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    /// Secure Keyboard Entry, switched on only while Conch is the active app.
    let secureInput = SecureInputController()

    func applicationWillFinishLaunching(_ notification: Notification) {
        // Before launch ends, so a click on a notification that opens the app is delivered.
        TerminalNotifications.shared.start()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        // Already active at launch: activation may have happened before this delegate was told.
        if NSApp.isActive {
            secureInput.appDidBecomeActive()
        }
        AppConfig.shared.start()
        // The windows from last time (restore-windows), else a new one.
        let restored = WindowRestore.shared.load().map { TerminalWindows.shared.restore($0) } ?? false
        if !restored {
            TerminalWindows.shared.newWindow()
        }
        WindowRestore.shared.start()
    }

    /// Clicking the Dock icon with no window open opens one (otherwise AppKit brings back a
    /// minimised window as usual).
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        if !hasVisibleWindows && TerminalWindows.shared.count == 0 {
            TerminalWindows.shared.newWindow()
            return false
        }
        return true
    }

    func applicationDidBecomeActive(_ notification: Notification) {
        secureInput.appDidBecomeActive()
    }

    func applicationDidResignActive(_ notification: Notification) {
        secureInput.appDidResignActive()
    }

    /// Asks before quitting while programs are running in terminals: quitting ends them.
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        let programs = TerminalWindows.shared.runningPrograms
        guard !programs.isEmpty else { return .terminateNow }
        let alert = NSAlert()
        alert.messageText = "Quit Conch?"
        alert.informativeText = TerminalWindowController.describe(programs, endedBy: "Quitting")
        alert.addButton(withTitle: "Quit")
        alert.addButton(withTitle: "Cancel")
        // Quit from the Dock while another app is active: the alert shouldn't hide behind it.
        NSApp.activate()
        return alert.runModal() == .alertFirstButtonReturn ? .terminateNow : .terminateCancel
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }

    func applicationWillTerminate(_ notification: Notification) {
        // While the shells still run: their folders are read now.
        WindowRestore.shared.save()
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

/// File > New Tab with Profile / New Window with Profile, listing the config's profiles
/// (hidden without any). A view, so the menus follow config reloads.
private struct ProfileMenus: View {
    let profiles: ProfileList

    var body: some View {
        if !profiles.names.isEmpty {
            Menu("New Tab with Profile") {
                ForEach(profiles.names, id: \.self) { name in
                    Button(name) { TerminalWindows.shared.newTab(profile: name) }
                }
            }
            Menu("New Window with Profile") {
                ForEach(profiles.names, id: \.self) { name in
                    Button(name) { TerminalWindows.shared.newWindow(profile: name) }
                }
            }
        }
    }
}
