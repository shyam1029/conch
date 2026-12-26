import AppKit

/// A terminal window: an AppKit window whose content holds the window's terminal views (one for
/// now; splits come later), tracking which one has focus. Terminal windows are AppKit rather than
/// SwiftUI scenes so tabs, splits and restoring windows can be controlled directly; the SwiftUI
/// `App` keeps the menus.
@MainActor
final class TerminalWindowController: NSWindowController, NSWindowDelegate {
    /// The window's terminals, in the order they were added.
    private(set) var terminals: [TerminalView] = []
    /// The terminal that last had keyboard focus in this window.
    private(set) weak var focusedTerminal: TerminalView?
    /// Called once the window has closed (to forget it).
    var onClose: ((TerminalWindowController) -> Void)?

    init(contentSize: NSSize, styleMask: NSWindow.StyleMask) {
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: contentSize),
            styleMask: styleMask,
            backing: .buffered,
            defer: false)
        window.title = "Conch"
        // Small enough for the smallest window the config allows (10 x 5 cells).
        window.contentMinSize = NSSize(
            width: min(320, contentSize.width), height: min(160, contentSize.height))
        window.collectionBehavior.insert(.fullScreenPrimary)
        // Windows are restored by Conch itself later (M2 T11), not by AppKit.
        window.isRestorable = false
        // The controller owns the window; AppKit mustn't release it on close as well.
        window.isReleasedWhenClosed = false
        window.tabbingIdentifier = "conch-terminal"
        window.contentView = NSView(frame: NSRect(origin: .zero, size: contentSize))
        super.init(window: window)
        window.delegate = self
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("terminal windows are made in code")
    }

    /// Adds a terminal running the login shell, filling the window, and focuses it.
    func addTerminal() {
        guard let content = window?.contentView else { return }
        let view = TerminalView(frame: content.bounds)
        view.autoresizingMask = [.width, .height]
        view.onExit = { [weak self, weak view] _ in
            guard let self, let view else { return }
            self.remove(view)
        }
        view.onFocus = { [weak self, weak view] in
            self?.focusedTerminal = view
        }
        terminals.append(view)
        TerminalViews.shared.add(view)
        content.addSubview(view)
        focusedTerminal = view
        window?.makeFirstResponder(view)
    }

    /// A terminal's program ended: it goes, and the window closes with its last terminal.
    private func remove(_ view: TerminalView) {
        view.onExit = nil
        view.onFocus = nil
        view.end()
        view.removeFromSuperview()
        terminals.removeAll { $0 === view }
        if focusedTerminal === view {
            focusedTerminal = terminals.last
        }
        if let next = focusedTerminal {
            window?.makeFirstResponder(next)
        }
        if terminals.isEmpty {
            window?.close()
        }
    }

    func windowWillClose(_ notification: Notification) {
        // Every terminal in the window ends with it (their shells get SIGHUP).
        for view in terminals {
            view.onExit = nil
            view.onFocus = nil
            view.end()
        }
        terminals.removeAll()
        // Forgotten after AppKit has finished closing the window (the registry holds the last
        // reference to this controller and its window).
        Task { @MainActor [self] in
            self.onClose?(self)
        }
    }
}

/// Every open terminal window: made here and kept alive until it closes.
@MainActor
final class TerminalWindows {
    static let shared = TerminalWindows()
    private var controllers: [TerminalWindowController] = []

    /// How many terminal windows are open.
    var count: Int { controllers.count }

    /// The terminal window in front: the main window (it stays main while a sheet such as the
    /// paste confirmation is key), if it's a terminal window.
    private var frontWindow: NSWindow? {
        controllers.first { $0.window?.isMainWindow == true }?.window
    }

    /// Opens a window with one terminal, sized to the config's `window-columns` and
    /// `window-rows` (at most the screen's visible area), cascaded from the window in front or
    /// centred on the screen.
    @discardableResult
    func newWindow() -> TerminalWindowController {
        let previous = frontWindow
        // One screen for both the size (cells depend on its scale) and the position.
        let screen = previous?.screen ?? NSScreen.main
        let scale = Double(screen?.backingScaleFactor ?? 2)
        let requested = configWindowSize(scale)
        var size = NSSize(width: requested.width, height: requested.height)
        let styleMask: NSWindow.StyleMask = [.titled, .closable, .miniaturizable, .resizable]
        if let visible = screen?.visibleFrame {
            let limit = NSWindow.contentRect(forFrameRect: visible, styleMask: styleMask).size
            size = NSSize(width: min(size.width, limit.width), height: min(size.height, limit.height))
        }
        let controller = TerminalWindowController(contentSize: size, styleMask: styleMask)
        controller.onClose = { [weak self] closed in
            self?.controllers.removeAll { $0 === closed }
        }
        controllers.append(controller)
        if let window = controller.window {
            if let previous {
                let topLeft = NSPoint(x: previous.frame.minX, y: previous.frame.maxY)
                window.setFrameTopLeftPoint(window.cascadeTopLeft(from: topLeft))
            } else if let visible = screen?.visibleFrame {
                let frame = window.frame
                window.setFrameOrigin(
                    NSPoint(
                        x: visible.midX - frame.width / 2,
                        y: visible.midY - frame.height / 2))
            } else {
                window.center()
            }
        }
        controller.showWindow(nil)
        controller.addTerminal()
        return controller
    }
}
