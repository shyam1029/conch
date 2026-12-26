import AppKit
import Foundation

/// The config file (`~/.config/conch/config.toml`): loaded at launch, reloaded when it changes,
/// with problems shown to the person. Reading and validating the file happens in Rust
/// (`conch-config`); this is the app's side.
@MainActor
final class AppConfig {
    static let shared = AppConfig()

    private var watcher: ConfigWatcher?
    /// Problems found at launch, shown once the app is running.
    private var launchReport: ConfigReport?
    /// The problems last shown, so saving a file with the same mistake doesn't alert again.
    private var lastShown = ""

    /// Before any terminal starts: terminals read the config when they start.
    func loadAtLaunch() {
        let report = configLoadAtLaunch()
        if !report.messages().toString().isEmpty {
            launchReport = report
        }
    }

    /// Once the app is running: shows launch problems and starts watching the file.
    func start() {
        if let report = launchReport {
            launchReport = nil
            show(report)
        }
        let path = configPath().toString()
        guard !path.isEmpty else { return }
        watcher = ConfigWatcher(path: path) { [weak self] in
            self?.reload()
        }
    }

    /// The file changed, or Conch > Reload Config was chosen. A file with errors keeps the
    /// previous settings (and says so).
    func reload() {
        let report = configReload()
        if report.applied() {
            TerminalViews.shared.applyConfig()
        }
        // For scripts/smoke-test-app.sh (unbuffered, so it's there even if the app stops).
        let line = "Conch: config reloaded (\(report.applied() ? "applied" : "kept previous"))\n"
        FileHandle.standardOutput.write(Data(line.utf8))
        if report.messages().toString().isEmpty {
            lastShown = ""
        } else {
            show(report)
        }
    }

    /// Conch > Open Config File (⌘,).
    func openFile() {
        let path = configPath().toString()
        guard !path.isEmpty else { return }
        let url = URL(fileURLWithPath: path)
        // Many Macs have no app for .toml files; TextEdit can always open it.
        if NSWorkspace.shared.urlForApplication(toOpen: url) != nil {
            NSWorkspace.shared.open(url)
        } else {
            let textEdit = URL(fileURLWithPath: "/System/Applications/TextEdit.app")
            NSWorkspace.shared.open(
                [url], withApplicationAt: textEdit, configuration: NSWorkspace.OpenConfiguration())
        }
    }

    private func show(_ report: ConfigReport) {
        let messages = report.messages().toString()
        guard messages != lastShown else { return }
        lastShown = messages
        let alert = NSAlert()
        alert.alertStyle = report.hasErrors() ? .warning : .informational
        if !report.applied() {
            alert.messageText = "The config file has errors. The previous settings stay until it's fixed."
        } else if report.hasErrors() {
            alert.messageText = "Some settings in the config file are invalid and were left at their defaults."
        } else {
            alert.messageText = "The config file has warnings."
        }
        alert.informativeText = "\(report.path().toString())\n\n\(messages)"
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Open Config File")
        let finish: (NSApplication.ModalResponse) -> Void = { [weak self] response in
            if response == .alertSecondButtonReturn {
                self?.openFile()
            }
        }
        if let window = NSApp.keyWindow ?? NSApp.windows.first(where: \.isVisible) {
            alert.beginSheetModal(for: window, completionHandler: finish)
        } else {
            finish(alert.runModal())
        }
    }
}

/// Calls back (once, shortly after the last event) when the config file changes. Watches both
/// the file and its folder: editors often save by writing a new file and renaming it over the old
/// one, which the folder sees; the file watch catches in-place writes.
@MainActor
final class ConfigWatcher {
    private let path: String
    private let onChange: @MainActor () -> Void
    private var folderSource: DispatchSourceFileSystemObject?
    private var fileSource: DispatchSourceFileSystemObject?
    private var pending: DispatchWorkItem?

    init(path: String, onChange: @escaping @MainActor () -> Void) {
        self.path = path
        self.onChange = onChange
        let folder = (path as NSString).deletingLastPathComponent
        folderSource = watch(folder, events: [.write, .rename, .delete])
        watchFile()
    }

    private func watch(_ path: String, events: DispatchSource.FileSystemEvent)
        -> DispatchSourceFileSystemObject?
    {
        let descriptor = open(path, O_EVTONLY)
        guard descriptor >= 0 else { return nil }
        let source = DispatchSource.makeFileSystemObjectSource(
            fileDescriptor: descriptor, eventMask: events, queue: .main)
        source.setEventHandler { [weak self] in
            MainActor.assumeIsolated { self?.changed() }
        }
        source.setCancelHandler { close(descriptor) }
        source.resume()
        return source
    }

    /// (Re)watches the file itself: after a rename-style save it's a new file.
    private func watchFile() {
        fileSource?.cancel()
        fileSource = watch(path, events: [.write, .extend, .delete, .rename])
    }

    private func changed() {
        watchFile()
        // Editors write in several steps; act once they're done.
        pending?.cancel()
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.onChange() }
        }
        pending = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3, execute: work)
    }
}
