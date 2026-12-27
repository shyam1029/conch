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
                ActionButton("New Window", "new-window")
                ActionButton("New Tab", "new-tab")
                ProfileMenus(profiles: AppConfig.shared.profiles)
            }
            CommandGroup(replacing: .saveItem) {
                // Conch's own Close: the focused pane in a split tab, otherwise the tab. (It
                // replaces AppKit's, whose ⌥ alternate is Close All.)
                ActionButton("Close", "close")
                ActionButton("Close Window", "close-window")
            }
            // Conch's own, so they show the config's shortcuts. Sent along the responder chain,
            // so they work in the find field too.
            CommandGroup(replacing: .pasteboard) {
                FieldItem("Cut", #selector(NSText.cut(_:)), key: "x")
                ActionButton("Copy", "copy")
                ActionButton("Paste", "paste")
                FieldItem("Delete", #selector(NSText.delete(_:)))
                ActionButton("Select All", "select-all")
            }
            CommandGroup(after: .textEditing) {
                ActionButton("Find\u{2026}", "find")
                ActionButton("Find Next", "find-next")
                ActionButton("Find Previous", "find-previous")
                ActionButton("Use Selection for Find", "use-selection-for-find")
                Divider()
                ActionButton("Clear Buffer", "clear-buffer")
                ActionButton("Clear Scrollback", "clear-scrollback")
                Divider()
                CommandItems()
            }
            CommandMenu("Shell") {
                ActionButton("Split Right", "split-right")
                ActionButton("Split Down", "split-down")
                Divider()
                ActionButton("Select Pane on the Left", "select-pane-left")
                ActionButton("Select Pane on the Right", "select-pane-right")
                ActionButton("Select Pane Above", "select-pane-up")
                ActionButton("Select Pane Below", "select-pane-down")
                ActionButton("Previous Pane", "previous-pane")
                ActionButton("Next Pane", "next-pane")
                Divider()
                ActionButton("Zoom Pane", "zoom-pane")
            }
            CommandGroup(before: .windowList) {
                ActionButton("Show Previous Tab", "previous-tab")
                ActionButton("Show Next Tab", "next-tab")
                Divider()
            }
            CommandGroup(before: .toolbar) {
                ActionButton("Make Text Bigger", "font-bigger")
                ActionButton("Make Text Smaller", "font-smaller")
                ActionButton("Make Text Normal Size", "font-reset")
                Divider()
                ActionButton("Scroll to Top", "scroll-to-top")
                ActionButton("Scroll to Bottom", "scroll-to-bottom")
                ActionButton("Page Up", "scroll-page-up")
                ActionButton("Page Down", "scroll-page-down")
                ActionButton("Line Up", "scroll-line-up")
                ActionButton("Line Down", "scroll-line-down")
                Divider()
            }
            CommandGroup(replacing: .appSettings) {
                ActionButton("Open Config File", "open-config")
                ActionButton("Reload Config", "reload-config")
                Divider()
                SecureKeyboardEntryToggle(controller: appDelegate.secureInput)
            }
        }
    }
}

/// Cut and Delete: for text fields (the find field), disabled while a terminal has the focus, so
/// ⌘X stays the program's.
private struct FieldItem: View {
    let title: String
    let action: Selector
    let key: KeyEquivalent?

    init(_ title: String, _ action: Selector, key: KeyEquivalent? = nil) {
        self.title = title
        self.action = action
        self.key = key
    }

    var body: some View {
        Button(title) { send(action) }
            .keyboardShortcut(key.map { KeyboardShortcut($0, modifiers: .command) })
            .disabled(CommandAvailability.shared.terminalFocused)
    }
}

/// SwiftUI brings a menu's items up to date only when the menu opens, so until then an old
/// shortcut or a stale disabled item would still decide what a key does. Asking the menus to
/// update does the same, after a moment: asked at once, SwiftUI hasn't seen the change yet.
@MainActor
func refreshMenus() {
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) {
        for menu in NSApp?.mainMenu?.items.compactMap(\.submenu) ?? [] {
            menu.delegate?.menuNeedsUpdate?(menu)
        }
    }
}

/// A menu item for an action, showing the key bound to it (which follows config reloads).
private struct ActionButton: View {
    let title: String
    let action: String

    init(_ title: String, _ action: String) {
        self.title = title
        self.action = action
    }

    var body: some View {
        Button(title) { _ = AppActions.perform(action) }
            .keyboardShortcut(shortcut)
    }

    private var shortcut: KeyboardShortcut? {
        guard let binding = AppConfig.shared.keys.global.shortcut(for: action),
            let key = binding.menuKey
        else { return nil }
        var modifiers: EventModifiers = []
        if binding.modifiers.contains(.command) { modifiers.insert(.command) }
        if binding.modifiers.contains(.control) { modifiers.insert(.control) }
        if binding.modifiers.contains(.option) { modifiers.insert(.option) }
        if binding.modifiers.contains(.shift) { modifiers.insert(.shift) }
        return KeyboardShortcut(KeyEquivalent(key), modifiers: modifiers)
    }
}

/// What each action does, for the menus and for bound keys.
@MainActor
enum AppActions {
    /// Performs the action called `action`; `false` if there was nothing for it to do (no other
    /// tab to go to).
    static func perform(_ action: String) -> Bool {
        let key = NSApp.keyWindow
        let tabs = key?.tabbedWindows ?? []
        if let index = KeyTable.tabIndex(of: action, tabs: tabs.count) {
            guard tabs.count > 1 else { return false }
            if index < tabs.count {
                tabs[index].makeKeyAndOrderFront(nil)
            }
            return true
        }
        switch action {
        case "new-window": TerminalWindows.shared.newWindow()
        case "new-tab": TerminalWindows.shared.newTab()
        case "close": close()
        case "close-window": closeWindow()
        case "toggle-full-screen": keyTerminalWindow()?.window?.toggleFullScreen(nil)
        case "previous-tab":
            guard tabs.count > 1 else { return false }
            send(#selector(NSWindow.selectPreviousTab(_:)))
        case "next-tab":
            guard tabs.count > 1 else { return false }
            send(#selector(NSWindow.selectNextTab(_:)))
        // Sent to the key window's controller (its window's next responder).
        case "split-right": send(#selector(TerminalWindowController.splitRight(_:)))
        case "split-down": send(#selector(TerminalWindowController.splitDown(_:)))
        case "select-pane-left": send(#selector(TerminalWindowController.selectPaneLeft(_:)))
        case "select-pane-right": send(#selector(TerminalWindowController.selectPaneRight(_:)))
        case "select-pane-up": send(#selector(TerminalWindowController.selectPaneAbove(_:)))
        case "select-pane-down": send(#selector(TerminalWindowController.selectPaneBelow(_:)))
        case "previous-pane": send(#selector(TerminalWindowController.selectPreviousPane(_:)))
        case "next-pane": send(#selector(TerminalWindowController.selectNextPane(_:)))
        case "zoom-pane": send(#selector(TerminalWindowController.toggleZoomPane(_:)))
        case "copy": send(#selector(TerminalView.copy(_:)))
        case "paste": send(#selector(TerminalView.paste(_:)))
        case "select-all": send(#selector(TerminalView.selectAll(_:)))
        // By key window, like Close: a panel in front mustn't send these behind it.
        case "find": keyTerminalWindow()?.showFind(nil)
        case "find-next": keyTerminalWindow()?.findNext(nil)
        case "find-previous": keyTerminalWindow()?.findPrevious(nil)
        // Sent to the focused terminal (the first responder), so each has its own size.
        case "use-selection-for-find": keyTerminalWindow()?.useSelectionForFind(nil)
        // By key window too, so they work from the find field.
        case "clear-buffer": keyTerminalWindow()?.focusedTerminal?.clearBuffer()
        case "clear-scrollback": keyTerminalWindow()?.focusedTerminal?.clearScrollback()
        case "scroll-line-up", "scroll-line-down", "scroll-page-up", "scroll-page-down",
            "scroll-to-top", "scroll-to-bottom":
            keyTerminalWindow()?.focusedTerminal?.scrollHistory(action)
        case "font-bigger": send(#selector(TerminalView.makeTextBigger(_:)))
        case "font-smaller": send(#selector(TerminalView.makeTextSmaller(_:)))
        case "font-reset": send(#selector(TerminalView.makeTextNormalSize(_:)))
        case "previous-command": send(#selector(TerminalView.jumpToPreviousCommand(_:)))
        case "next-command": send(#selector(TerminalView.jumpToNextCommand(_:)))
        case "select-output": send(#selector(TerminalView.selectCommandOutput(_:)))
        case "copy-output": send(#selector(TerminalView.copyCommandOutput(_:)))
        case "copy-command": send(#selector(TerminalView.copyCommand(_:)))
        case "open-config": AppConfig.shared.openFile()
        case "reload-config": AppConfig.shared.reload(userInitiated: true)
        default: return false
        }
        return true
    }

    /// By key window, not the responder chain: with a panel such as About in front, the chain
    /// would reach the terminal window behind it. A sheet is key while it's up: Close is for the
    /// window under it.
    private static func close() {
        guard let key = windowToClose() else { return }
        if let terminal = key.windowController as? TerminalWindowController {
            terminal.closePaneOrTab(nil)
        } else {
            key.performClose(nil)
        }
    }

    private static func closeWindow() {
        guard let key = windowToClose() else { return }
        if let terminal = key.windowController as? TerminalWindowController {
            terminal.closeWindow()
        } else {
            key.performClose(nil)
        }
    }

    private static func windowToClose() -> NSWindow? {
        guard let front = NSApp.keyWindow else { return nil }
        return front.sheetParent ?? front
    }
}

/// Whether the focused terminal has commands, which it keeps current: SwiftUI's menu items
/// aren't asked through `validateMenuItem`.
@MainActor @Observable
final class CommandAvailability {
    static let shared = CommandAvailability()
    var hasCommands = false
    var terminalFocused = false
}

/// The Edit menu's items for the shell's commands, sent to the focused terminal. A view, so they
/// follow `CommandAvailability`.
private struct CommandItems: View {
    var body: some View {
        Group {
            ActionButton("Jump to Previous Command", "previous-command")
            ActionButton("Jump to Next Command", "next-command")
            ActionButton("Select Output", "select-output")
            ActionButton("Copy Output", "copy-output")
            ActionButton("Copy Command", "copy-command")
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
