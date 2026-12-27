import AppKit
import Observation
import Foundation

/// The config file (`~/.config/conch/config.toml`): loaded at launch, reloaded when it changes,
/// with problems shown to the person. Reading and validating the file happens in Rust
/// (`conch-config`); this is the app's side.
@MainActor
final class AppConfig {
    /// The config's profiles, for the New Tab / Window with Profile menus.
    let profiles = ProfileList()
    /// The key bindings, for the terminals and the menus.
    let keys = KeyTables()

    static let shared = AppConfig()

    /// `scrollbar` allows one. Kept here: the panes ask on every update.
    private(set) var showScrollbar = true

    private var watcher: ConfigWatcher?
    /// Problems found at launch, shown once the app is running.
    private var launchReport: ConfigReport?
    /// The problems last shown, so saving a file with the same mistake doesn't alert again.
    private var lastShown = ""
    /// The config alert on screen, if any (only one at a time).
    private var alert: NSAlert?
    /// Watches the system's light/dark appearance, for `light:…,dark:…` themes.
    private var appearanceObservation: NSKeyValueObservation?
    private var dark = false

    /// The system switched between light and dark: terminals with a theme pair switch too.
    private func appearanceChanged(dark: Bool) {
        guard dark != self.dark else { return }
        self.dark = dark
        configSetDarkAppearance(dark)
        TerminalViews.shared.applyConfig()
        TerminalWindows.shared.applyConfig()
        log("appearance \(dark ? "dark" : "light")")
    }

    /// Before any terminal starts: terminals read the config when they start.
    func loadAtLaunch() {
        // NSApp may not exist yet: read the system setting directly.
        dark = UserDefaults.standard.string(forKey: "AppleInterfaceStyle") == "Dark"
        configSetDarkAppearance(dark)
        let report = configLoadAtLaunch()
        showScrollbar = configShowScrollbar()
        if !report.messages().toString().isEmpty {
            launchReport = report
        }
        profiles.update()
        keys.update()
    }

    /// Once the app is running: starts watching the file, then shows any launch problems (after
    /// launch finishes, so they never hold it up).
    func start() {
        // KVO calls back on the thread that changed the value. AppKit changes the effective
        // appearance on the main thread (observed, not documented), and nothing in Conch sets
        // NSApp.appearance from another thread.
        appearanceObservation = NSApp.observe(\.effectiveAppearance, options: [.initial, .new]) {
            app, _ in
            MainActor.assumeIsolated {
                let dark =
                    app.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
                AppConfig.shared.appearanceChanged(dark: dark)
            }
        }
        let path = configPath().toString()
        if !path.isEmpty {
            watcher = ConfigWatcher(path: path) { [weak self] in
                self?.reload()
            }
            log("watching config")
        }
        if let report = launchReport {
            launchReport = nil
            DispatchQueue.main.async { [weak self] in
                self?.show(report, always: true)
            }
        }
    }

    /// The file changed, or (`userInitiated`) Conch > Reload Config was chosen. A file with errors
    /// keeps the previous settings, and says so.
    func reload(userInitiated: Bool = false) {
        let report = configReload()
        if report.applied() {
            showScrollbar = configShowScrollbar()
            TerminalViews.shared.applyConfig()
            TerminalWindows.shared.applyConfig()
            profiles.update()
            keys.update()
        }
        log("config reloaded (\(report.applied() ? "applied" : "kept previous"))")
        if report.messages().toString().isEmpty {
            lastShown = ""
            dismissAlert()
        } else {
            // Asked for explicitly: show the problems even if they're the ones shown before.
            show(report, always: userInitiated)
        }
    }

    /// Conch > Open Config File (⌘,). Recreates the file (with the commented defaults) if it
    /// was deleted.
    func openFile() {
        let path = configPath().toString()
        guard !path.isEmpty, configCreateIfMissing() else {
            fail("Conch couldn't find or create its config file.", detail: path)
            return
        }
        let url = URL(fileURLWithPath: path)
        // Many Macs have no app for .toml files; TextEdit can always open it.
        let app =
            NSWorkspace.shared.urlForApplication(toOpen: url)
            ?? URL(fileURLWithPath: "/System/Applications/TextEdit.app")
        NSWorkspace.shared.open([url], withApplicationAt: app, configuration: .init()) {
            [weak self] _, error in
            guard let error else { return }
            let detail = "\(path)\n\n\(error.localizedDescription)"
            DispatchQueue.main.async {
                self?.fail("Conch couldn't open its config file.", detail: detail)
            }
        }
    }

    private func show(_ report: ConfigReport, always: Bool) {
        let messages = report.messages().toString()
        guard always || messages != lastShown else { return }
        lastShown = messages
        let alert = NSAlert()
        alert.alertStyle = report.hasErrors() ? .warning : .informational
        if !report.applied() {
            alert.messageText =
                "The config file has errors. The previous settings stay until it's fixed."
        } else if report.hasErrors() {
            alert.messageText =
                "Some settings in the config file are invalid and were left at their defaults."
        } else {
            alert.messageText = "The config file has warnings."
        }
        let path = report.path().toString()
        alert.informativeText = path.isEmpty ? messages : "\(path)\n\n\(messages)"
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Open Config File")
        present(alert) { [weak self] response in
            if response == .alertSecondButtonReturn {
                self?.openFile()
            }
        }
    }

    private func fail(_ message: String, detail: String) {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = message
        alert.informativeText = detail
        present(alert) { _ in }
    }

    /// Shows `alert` as a sheet on a terminal window (replacing an earlier config alert), or as a
    /// dialog when there's no window.
    private func present(
        _ alert: NSAlert, then finish: @escaping (NSApplication.ModalResponse) -> Void
    ) {
        dismissAlert()
        self.alert = alert
        let done: (NSApplication.ModalResponse) -> Void = { [weak self] response in
            if self?.alert === alert {
                self?.alert = nil
            }
            finish(response)
        }
        if let window = terminalWindow() {
            alert.beginSheetModal(for: window, completionHandler: done)
        } else {
            done(alert.runModal())
        }
    }

    /// Closes the config alert on screen (the file was fixed, or a newer alert replaces it).
    private func dismissAlert() {
        guard let alert else { return }
        self.alert = nil
        alert.window.sheetParent?.endSheet(alert.window, returnCode: .cancel)
    }

    /// A window to attach a sheet to: a terminal window, not a sheet or panel (minimized, or
    /// with the app hidden, is fine: the sheet waits there instead of blocking as a dialog).
    private func terminalWindow() -> NSWindow? {
        let candidates = NSApp.windows.filter {
            $0.sheetParent == nil && !($0 is NSPanel) && $0.canBecomeMain
                && ($0.isVisible || $0.isMiniaturized || NSApp.isHidden)
        }
        if let main = NSApp.mainWindow, candidates.contains(main) {
            return main
        }
        return candidates.first
    }

    /// One line on stdout for scripts/smoke-test-app.sh (unbuffered: it's there even if the app
    /// stops right after).
    private func log(_ event: String) {
        FileHandle.standardOutput.write(Data("Conch: \(event)\n".utf8))
    }
}

/// Calls back when the config file changes, by checking twice a second whether the file (found
/// through symbolic links) has a different identity, size or modification time. Unlike watching
/// file descriptors, this keeps working however the file is replaced: an editor's rename-style
/// save, a symlinked file whose target is swapped, the folder deleted and recreated, or a folder
/// that didn't exist at first. It acts once the file has stopped changing (editors write in
/// several steps).
@MainActor
final class ConfigWatcher {
    /// What identifies a version of the file; `nil` while there's no file.
    private struct Signature: Equatable {
        let device: Int32
        let inode: UInt64
        let size: Int64
        let modifiedSeconds: Int
        let modifiedNanoseconds: Int
    }

    private let path: String
    private let onChange: @MainActor () -> Void
    private var timer: Timer?
    private var current: Signature?
    /// A new signature seen on the last check, applied once it's unchanged on the next.
    private var settling: Signature??

    init(path: String, onChange: @escaping @MainActor () -> Void) {
        self.path = path
        self.onChange = onChange
        current = Self.signature(of: path)
        let timer = Timer(timeInterval: 0.5, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.check() }
        }
        // Checks with some slack (fewer wake-ups) and keeps checking while an alert is up.
        timer.tolerance = 0.25
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    private func check() {
        let now = Self.signature(of: path)
        guard now != current else {
            settling = nil
            return
        }
        if settling == .some(now) {
            current = now
            settling = nil
            onChange()
        } else {
            settling = .some(now)
        }
    }

    private static func signature(of path: String) -> Signature? {
        var info = stat()
        guard stat(path, &info) == 0 else { return nil }
        return Signature(
            device: info.st_dev,
            inode: info.st_ino,
            size: info.st_size,
            modifiedSeconds: info.st_mtimespec.tv_sec,
            modifiedNanoseconds: info.st_mtimespec.tv_nsec)
    }
}

/// The config's profile names, observed by the menus that list them.
@MainActor
@Observable
final class ProfileList {
    private(set) var names: [String] = []

    /// Reads the names from the config in effect.
    func update() {
        let text = configProfileNames().toString()
        let names = text.isEmpty ? [] : text.components(separatedBy: "\n")
        if names != self.names {
            self.names = names
        }
    }
}

/// The key bindings in effect: the top level's (which the menus show) and each profile's.
@MainActor
@Observable
final class KeyTables {
    private(set) var global = KeyTable([])
    @ObservationIgnored private var profiles: [String: KeyTable] = [:]

    /// Reads them from the config in effect.
    func update() {
        global = Self.read("")
        profiles = [:]
        // Or an old key would still work.
        refreshMenus()
    }

    /// The bindings of a terminal started with `profile` ("" for the top level).
    func table(for profile: String) -> KeyTable {
        if profile.isEmpty {
            return global
        }
        if let table = profiles[profile] {
            return table
        }
        let table = Self.read(profile)
        profiles[profile] = table
        return table
    }

    private static func read(_ profile: String) -> KeyTable {
        KeyTable(
            configKeyBindings(profile).map { entry in
                let character = entry.character().toString()
                let action = entry.action().toString()
                return KeyBinding(
                    modifiers: KeyModifiers(rawValue: entry.modifiers()),
                    keyCode: character.isEmpty ? entry.keyCode() : nil, character: character,
                    effect: action.isEmpty ? .text(entry.text().toString()) : .action(action))
            })
    }
}
