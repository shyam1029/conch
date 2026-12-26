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

    /// The windows saved last time, if restoring is on and the file can be used.
    func load() -> SavedWindows? {
        guard configRestoreWindows(), let url = fileURL else { return nil }
        let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
        guard size > 0, size <= SavedWindows.maxBytes, let data = try? Data(contentsOf: url) else {
            return nil
        }
        lastSaved = data
        return SavedWindows.decode(data)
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
            try? FileManager.default.removeItem(at: url)
            lastSaved = nil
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
            FileHandle.standardOutput.write(
                Data("Conch: couldn't save the windows: \(error.localizedDescription)\n".utf8))
        }
    }
}
