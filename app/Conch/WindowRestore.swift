import AppKit

/// Saves the windows, tabs and splits (each terminal's profile and folder) when Conch quits and
/// every 30 seconds, and reads them back at launch (`restore-windows`). The file is
/// `$XDG_STATE_HOME/conch/windows.json` if that variable is set, else in Application Support.
@MainActor
final class WindowRestore {
    static let shared = WindowRestore()

    private var timer: Timer?
    /// What was written last, so an unchanged state isn't written again.
    private var lastSaved: Data?

    private var fileURL: URL? {
        let environment = ProcessInfo.processInfo.environment
        if let state = environment["XDG_STATE_HOME"], state.hasPrefix("/") {
            return URL(fileURLWithPath: state, isDirectory: true)
                .appendingPathComponent("conch/windows.json")
        }
        guard
            let support = FileManager.default.urls(
                for: .applicationSupportDirectory, in: .userDomainMask
            ).first
        else { return nil }
        return support.appendingPathComponent(Bundle.main.bundleIdentifier ?? "Conch", isDirectory: true)
            .appendingPathComponent("windows.json")
    }

    /// The windows saved last time, if restoring is on and the file can be used. With restoring
    /// off, forgets them. A file that can't be used (from a newer Conch, or damaged) is kept
    /// beside it as `windows.json.bak` rather than replaced.
    func load() -> SavedWindows? {
        guard let url = fileURL else { return nil }
        guard configRestoreWindows() else {
            forget(url)
            return nil
        }
        guard FileManager.default.fileExists(atPath: url.path) else { return nil }
        let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
        let data = size <= SavedWindows.maxBytes ? try? Data(contentsOf: url) : nil
        guard let data, let saved = SavedWindows.decode(data) else {
            let backup = url.appendingPathExtension("bak")
            try? FileManager.default.removeItem(at: backup)
            try? FileManager.default.moveItem(at: url, to: backup)
            log("Conch: the saved windows couldn't be read; kept as \(backup.lastPathComponent)")
            return nil
        }
        lastSaved = data
        return saved
    }

    /// Starts saving every 30 seconds, so a crash loses little.
    func start() {
        timer?.invalidate()
        timer = Timer.scheduledTimer(withTimeInterval: 30, repeats: true) { _ in
            MainActor.assumeIsolated { WindowRestore.shared.save() }
        }
    }

    /// Saves the windows now; with restoring turned off, forgets any saved ones instead.
    func save() {
        guard let url = fileURL else { return }
        guard configRestoreWindows() else {
            forget(url)
            return
        }
        guard let data = TerminalWindows.shared.savedState().encoded(), data != lastSaved else {
            return
        }
        do {
            // Only for this user: it lists folders they worked in.
            try FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(), withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700])
            try data.write(to: url, options: [.atomic])
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
            lastSaved = data
        } catch {
            log("Conch: couldn't save the windows: \(error.localizedDescription)")
        }
    }

    /// Deletes the saved windows, and any copy of an unreadable file: they list folders.
    private func forget(_ url: URL) {
        try? FileManager.default.removeItem(at: url)
        try? FileManager.default.removeItem(at: url.appendingPathExtension("bak"))
        lastSaved = nil
    }

    private func log(_ line: String) {
        FileHandle.standardOutput.write(Data((line + "\n").utf8))
    }
}
