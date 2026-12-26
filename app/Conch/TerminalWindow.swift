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

    init(contentSize: NSSize) {
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: contentSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false)
        window.title = "Conch"
        window.contentMinSize = NSSize(width: 320, height: 160)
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
        onClose?(self)
    }
}

/// Every open terminal window: made here and kept alive until it closes.
@MainActor
final class TerminalWindows {
    static let shared = TerminalWindows()
    private var controllers: [TerminalWindowController] = []

    /// The terminal with keyboard focus in the key window, if it's a terminal window.
    var focusedTerminal: TerminalView? {
        controllers.first { $0.window?.isKeyWindow == true }?.focusedTerminal
    }

    /// How many terminal windows are open.
    var count: Int { controllers.count }

    /// Opens a window with one terminal, sized to the config's `window-columns` and
    /// `window-rows`, offset from the key window so it doesn't cover it exactly.
    @discardableResult
    func newWindow() -> TerminalWindowController {
        let screen = NSApp.keyWindow?.screen ?? NSScreen.main
        let scale = Double(screen?.backingScaleFactor ?? 2)
        let size = NSSize(width: configWindowWidth(scale), height: configWindowHeight(scale))
        let controller = TerminalWindowController(contentSize: size)
        controller.onClose = { [weak self] closed in
            self?.controllers.removeAll { $0 === closed }
        }
        let previous = controllers.first { $0.window?.isKeyWindow == true }?.window
        controllers.append(controller)
        if let window = controller.window {
            if let previous {
                let topLeft = NSPoint(x: previous.frame.minX, y: previous.frame.maxY)
                window.setFrameTopLeftPoint(window.cascadeTopLeft(from: topLeft))
            } else {
                window.center()
            }
        }
        controller.showWindow(nil)
        controller.addTerminal()
        return controller
    }
}
