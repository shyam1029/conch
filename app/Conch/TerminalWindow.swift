import AppKit

/// A clipboard prompt's sheet mustn't hold up closing: AppKit ignores Close (⌘W, the close
/// button) while a sheet is attached. The first ⌘W only refuses the prompt; the close button,
/// which can't mean just that, refuses it and closes.
private final class TerminalWindow: NSWindow {
    override func performClose(_ sender: Any?) {
        if (windowController as? TerminalWindowController)?.denyClipboardPrompts() == true {
            return
        }
        super.performClose(sender)
    }

    override func sendEvent(_ event: NSEvent) {
        // The close button is disabled under a sheet, so its click is caught here.
        if event.type == .leftMouseDown, attachedSheet != nil,
            let button = standardWindowButton(.closeButton),
            button.convert(button.bounds, to: nil).contains(event.locationInWindow),
            (windowController as? TerminalWindowController)?.denyClipboardPrompts() == true
        {
            performClose(nil)
            return
        }
        super.sendEvent(event)
    }
}

/// A terminal window (or tab): an AppKit window whose content is its terminals, split into panes
/// (`SplitContainerView`), tracking which one has focus. Terminal windows are AppKit rather than
/// SwiftUI scenes so tabs, splits and restoring windows can be controlled directly; the SwiftUI
/// `App` keeps the menus.
@MainActor
final class TerminalWindowController: NSWindowController, NSWindowDelegate {
    /// The panes.
    private let container: SplitContainerView
    /// The window's terminals, first to last (left to right, top to bottom).
    var terminals: [TerminalView] { container.terminals }
    /// The terminal that last had keyboard focus in this window.
    private(set) weak var focusedTerminal: TerminalView? {
        didSet { container.focused = focusedTerminal }
    }
    /// Called once the window has closed (to forget it).
    var onClose: ((TerminalWindowController) -> Void)?
    /// Where the window was before it went full screen (saved instead of the screen-sized frame).
    private(set) var frameBeforeFullScreen: CGRect?
    /// While restoring: waiting for the window to enter full screen, or fail to.
    var fullScreenWait: SettleOnce?

    init(contentSize: NSSize, styleMask: NSWindow.StyleMask) {
        let window = TerminalWindow(
            contentRect: NSRect(origin: .zero, size: contentSize),
            styleMask: styleMask,
            backing: .buffered,
            defer: false)
        window.title = "Conch"
        // Small enough for the smallest window the config allows (10 x 5 cells).
        window.contentMinSize = NSSize(
            width: min(320, contentSize.width), height: min(160, contentSize.height))
        window.collectionBehavior.insert(.fullScreenPrimary)
        // Windows are restored by Conch itself (WindowRestore), not by AppKit.
        window.isRestorable = false
        // The controller owns the window; AppKit mustn't release it on close as well.
        window.isReleasedWhenClosed = false
        window.tabbingIdentifier = "conch-terminal"
        container = SplitContainerView(frame: NSRect(origin: .zero, size: contentSize))
        container.unfocusedOpacity = configUnfocusedSplitOpacity()
        window.contentView = container
        super.init(window: window)
        window.delegate = self
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("terminal windows are made in code")
    }

    /// Adds a terminal with `profile` ("" for the top-level settings), filling the window, and
    /// focuses it.
    func addTerminal(profile: String) {
        let view = makeTerminal(profile: profile)
        container.setRoot(view)
        focus(view)
    }

    /// This tab as it's saved for the next launch: its layout, each pane's profile and folder.
    func saved() -> SavedTab? {
        guard let layout = container.terminalLayout else { return nil }
        let panes = layout.mapLeaves { view in
            // A pane that hasn't started (yet) keeps the folder it was given.
            let live = view.workingDirectory()
            return SavedTerminal(profile: view.profile, folder: live.isEmpty ? view.folder : live)
        }
        let focused = focusedTerminal.flatMap { terminals.firstIndex(of: $0) } ?? 0
        return SavedTab(layout: panes, focused: focused)
    }

    /// Reopens a saved tab: its panes as they were, each with a new shell in its folder.
    func restore(_ tab: SavedTab) {
        let layout = tab.layout.mapLeaves { saved in
            let view = makeTerminal(profile: saved.profile)
            view.folder = saved.folder
            return view
        }
        container.setLayout(layout)
        let views = layout.leaves
        if let view = views.indices.contains(tab.focused) ? views[tab.focused] : views.first {
            focus(view)
        }
    }

    /// A new terminal (it starts its shell once it's in the window), wired to this window.
    private func makeTerminal(profile: String) -> TerminalView {
        let view = TerminalView(frame: container.bounds)
        view.profile = profile
        view.onExit = { [weak self, weak view] _ in
            guard let self, let view else { return }
            self.remove(view)
        }
        view.onFocus = { [weak self, weak view] in
            guard let self, let view else { return }
            self.focusedTerminal = view
            self.window?.title = view.title
        }
        view.onTitleChange = { [weak self, weak view] title in
            guard let self, let view, self.focusedTerminal === view else { return }
            self.window?.title = title
        }
        view.onStartFailed = { [weak self, weak view] in
            guard let self, let view else { return }
            self.remove(view)
        }
        TerminalViews.shared.add(view)
        return view
    }

    private func focus(_ view: TerminalView) {
        focusedTerminal = view
        window?.title = view.title
        window?.makeFirstResponder(view)
    }

    /// Brings this window (or tab) to the front with `view`'s pane shown and focused.
    func reveal(_ view: TerminalView) {
        NSApp.activate()
        window?.deminiaturize(nil)
        window?.makeKeyAndOrderFront(nil)
        container.unzoom(unless: view)
        focus(view)
    }

    /// A terminal goes (its program ended, or its pane was closed): its neighbour gets the space
    /// and the focus, and the window closes with its last terminal.
    private func remove(_ view: TerminalView) {
        view.onExit = nil
        view.onFocus = nil
        view.onTitleChange = nil
        view.onStartFailed = nil
        let next =
            [SplitDirection.left, .up, .right, .down].lazy
            .compactMap { self.container.adjacent(to: view, toward: $0) }.first
        view.end()
        guard container.remove(view) else {
            window?.close()
            return
        }
        if focusedTerminal === view || focusedTerminal == nil {
            focusedTerminal = nil
            if let next = next ?? terminals.last {
                focus(next)
            }
        }
    }

    // MARK: - Panes (menu actions, sent to the key window's controller)

    /// Shell > Split Right (⌘D).
    @objc func splitRight(_ sender: Any?) { split(.horizontal) }

    /// Shell > Split Down (⌘⇧D).
    @objc func splitDown(_ sender: Any?) { split(.vertical) }

    private func split(_ axis: SplitAxis) {
        // Not behind a sheet (a close confirmation, a paste confirmation).
        guard window?.attachedSheet == nil, let current = focusedTerminal ?? terminals.last
        else { return }
        // A new pane starts with the same profile as the one it splits.
        let view = makeTerminal(profile: current.profile)
        container.split(current, axis: axis, adding: view)
        focus(view)
    }

    @objc func selectPaneLeft(_ sender: Any?) { moveFocus(.left) }
    @objc func selectPaneRight(_ sender: Any?) { moveFocus(.right) }
    @objc func selectPaneAbove(_ sender: Any?) { moveFocus(.up) }
    @objc func selectPaneBelow(_ sender: Any?) { moveFocus(.down) }
    @objc func selectPreviousPane(_ sender: Any?) { cycleFocus(-1) }
    @objc func selectNextPane(_ sender: Any?) { cycleFocus(1) }

    private func cycleFocus(_ step: Int) {
        guard let current = focusedTerminal, let next = container.pane(step, from: current)
        else { return }
        focus(next)
    }

    private func moveFocus(_ direction: SplitDirection) {
        guard let current = focusedTerminal,
            let next = container.neighbor(of: current, toward: direction)
        else { return }
        focus(next)
    }

    // MARK: - Find

    /// Edit > Find… (⌘F): the find bar on the focused pane.
    @objc func showFind(_ sender: Any?) {
        guard window?.attachedSheet == nil, let current = focusedTerminal else { return }
        container.showFindBar(for: current)
    }

    /// Edit > Use Selection for Find (⌘E): the find bar, searching for the selection's first line.
    /// Nothing without a selection. No pasteboard is touched.
    @objc func useSelectionForFind(_ sender: Any?) {
        guard let current = focusedTerminal else { return }
        let text = KeyTable.findText(from: current.selectedText())
        guard !text.isEmpty else { return }
        // The selection is looked for as it is, not as a pattern: `.*` goes off.
        FindBar.setRegex(false)
        current.lastFindText = text
        showFind(sender)
    }

    /// Edit > Find Next (⌘G): the next (older) match; opens the find bar if it's closed.
    @objc func findNext(_ sender: Any?) {
        guard let current = focusedTerminal else { return }
        if !container.hasFindBar(current) {
            // Reopens it with the last text (searched again), then moves to the first match.
            showFind(sender)
        }
        current.findNext()
    }

    /// Edit > Find Previous (⌘⇧G): the previous (newer) match.
    @objc func findPrevious(_ sender: Any?) {
        guard let current = focusedTerminal else { return }
        if !container.hasFindBar(current) {
            showFind(sender)
        }
        current.findPrevious()
    }

    /// Shell > Zoom Pane (⌘⇧↵): the focused pane fills the tab, or goes back.
    @objc func toggleZoomPane(_ sender: Any?) {
        guard let current = focusedTerminal else { return }
        container.toggleZoom(current)
        window?.makeFirstResponder(current)
    }

    /// File > Close (⌘W): the focused pane in a split tab, otherwise the tab (or window).
    @objc func closePaneOrTab(_ sender: Any?) {
        if terminals.count > 1 {
            closePane(sender)
        } else {
            window?.performClose(sender)
        }
    }

    /// File > Close Window (⌘⇧W): every tab, asking once about all their running programs.
    /// Cancel keeps the whole window.
    func closeWindow() {
        guard let window else { return }
        let tabs = (window.tabbedWindows ?? [window])
            .compactMap { $0.windowController as? TerminalWindowController }
        // As ⌘W does: a clipboard prompt is refused first, and that's all.
        if tabs.map({ $0.denyClipboardPrompts() }).contains(true) { return }
        // A question is already being asked.
        guard tabs.allSatisfy({ $0.window?.attachedSheet == nil }) else { return }
        // `close()` doesn't ask `windowShouldClose`.
        let closeAll = { tabs.forEach { $0.window?.close() } }
        let programs = tabs.flatMap(\.runningPrograms)
        guard !programs.isEmpty else {
            closeAll()
            return
        }
        let alert = NSAlert()
        alert.messageText = "Close this window?"
        alert.informativeText = Self.describe(programs, endedBy: "Closing")
        alert.addButton(withTitle: "Close")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window) { response in
            guard response == .alertFirstButtonReturn else { return }
            closeAll()
        }
    }

    /// Refuses any clipboard prompt that's up in this window. Whether there was one.
    @discardableResult
    func denyClipboardPrompts() -> Bool {
        terminals.map { $0.denyClipboardPrompt() }.contains(true)
    }

    /// Closes the focused pane, asking first if a program is running in it.
    @objc func closePane(_ sender: Any?) {
        // The sheet may be another pane's: refusing it is all this does.
        if denyClipboardPrompts() { return }
        guard let view = focusedTerminal, let window, window.attachedSheet == nil else { return }
        guard let program = view.runningProgram() else {
            remove(view)
            return
        }
        let alert = NSAlert()
        alert.messageText = "Close this pane?"
        alert.informativeText = Self.describe([program], endedBy: "Closing")
        alert.addButton(withTitle: "Close")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window) { [weak self, weak view] response in
            guard response == .alertFirstButtonReturn, let self, let view else { return }
            self.remove(view)
        }
    }

    /// Picks up a reloaded config's pane dimming (and the themes' backgrounds to dim toward).
    func applyConfig() {
        container.unfocusedOpacity = configUnfocusedSplitOpacity()
        container.updateDimColors()
    }

    /// The programs running in this window's terminals (other than their shells).
    var runningPrograms: [String] {
        terminals.compactMap { $0.runningProgram() }
    }

    /// Asks before closing a window (or tab) whose terminals are running programs: closing ends
    /// them.
    func windowShouldClose(_ sender: NSWindow) -> Bool {
        let programs = runningPrograms
        if programs.isEmpty {
            return true
        }
        let alert = NSAlert()
        let isTab = (sender.tabbedWindows?.count ?? 1) > 1
        alert.messageText = isTab ? "Close this tab?" : "Close this window?"
        alert.informativeText = Self.describe(programs, endedBy: "Closing")
        alert.addButton(withTitle: "Close")
        alert.addButton(withTitle: "Cancel")
        // The tab asking comes to the front (closing several tabs at once asks in each busy one).
        sender.makeKeyAndOrderFront(nil)
        alert.beginSheetModal(for: sender) { [weak sender] response in
            // `close()` doesn't ask `windowShouldClose` again.
            guard response == .alertFirstButtonReturn else { return }
            sender?.close()
        }
        return false
    }

    /// "“vim” is still running. Closing ends it." / "2 programs (vim, ssh) are still running.
    /// Quitting ends them."
    static func describe(_ programs: [String], endedBy action: String) -> String {
        if programs.count == 1 {
            return "\u{201C}\(programs[0])\u{201D} is still running. \(action) ends it."
        }
        let names = programs.joined(separator: ", ")
        return "\(programs.count) programs (\(names)) are still running. \(action) ends them."
    }

    /// The tab bar's + button.
    @objc override func newWindowForTab(_ sender: Any?) {
        TerminalWindows.shared.newTab()
    }

    func windowWillEnterFullScreen(_ notification: Notification) {
        guard let window else { return }
        // Every tab: any of them may be in front when the windows are saved.
        for tab in window.tabbedWindows ?? [window] {
            (tab.windowController as? TerminalWindowController)?.frameBeforeFullScreen = tab.frame
        }
    }

    func windowDidEnterFullScreen(_ notification: Notification) {
        settleFullScreen()
    }

    func windowDidFailToEnterFullScreen(_ window: NSWindow) {
        settleFullScreen()
    }

    private func settleFullScreen() {
        let wait = fullScreenWait
        fullScreenWait = nil
        wait?.settle()
    }

    func windowDidExitFullScreen(_ notification: Notification) {
        guard let window else { return }
        // So a tab moved to another full-screen window doesn't bring this frame with it.
        for tab in window.tabbedWindows ?? [window] {
            (tab.windowController as? TerminalWindowController)?.frameBeforeFullScreen = nil
        }
    }

    func windowWillClose(_ notification: Notification) {
        // The wait's timeout still moves the restore on to the next window.
        fullScreenWait = nil
        // Every terminal in the window ends with it (their shells get SIGHUP).
        for view in terminals {
            view.onExit = nil
            view.onFocus = nil
            view.onTitleChange = nil
            view.end()
            container.remove(view)
        }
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

    /// A window controller, kept until its window closes.
    private func makeController(
        contentSize: NSSize, styleMask: NSWindow.StyleMask
    ) -> TerminalWindowController {
        let controller = TerminalWindowController(contentSize: contentSize, styleMask: styleMask)
        controller.onClose = { [weak self] closed in
            self?.controllers.removeAll { $0 === closed }
        }
        controllers.append(controller)
        return controller
    }

    /// The windows as they're saved for the next launch: front to back, each with its tabs in
    /// order.
    func savedState() -> SavedWindows {
        let ordered = NSApp.orderedWindows.compactMap { $0.windowController as? TerminalWindowController }
        // Minimised windows aren't in `orderedWindows`: they go last.
        let all = ordered + controllers.filter { controller in !ordered.contains { $0 === controller } }
        var windows: [SavedWindow] = []
        // Each tab group once, where its front tab is in the order.
        for controller in all {
            guard let front = controller.window,
                (front.tabGroup?.selectedWindow ?? front) === front
            else { continue }
            let group = front.tabbedWindows ?? [front]
            var tabs: [SavedTab] = []
            var selected = 0
            for tabWindow in group {
                guard let tabController = tabWindow.windowController as? TerminalWindowController,
                    let tab = tabController.saved()
                else { continue }
                if tabWindow === front {
                    selected = tabs.count
                }
                tabs.append(tab)
            }
            if !tabs.isEmpty {
                let fullScreen = group.contains { $0.styleMask.contains(.fullScreen) }
                let before = ([front] + group).lazy.compactMap {
                    ($0.windowController as? TerminalWindowController)?.frameBeforeFullScreen
                }.first
                windows.append(
                    SavedWindow(
                        frame: (fullScreen ? before : nil) ?? front.frame, tabs: tabs,
                        selected: selected, fullScreen: fullScreen,
                        minimised: group.contains(where: \.isMiniaturized)))
            }
        }
        return SavedWindows(windows: windows)
    }

    /// Reopens saved windows, back to front (so the front one ends up in front), each terminal
    /// with a new shell in its folder. Returns whether any window opened.
    @discardableResult
    func restore(_ saved: SavedWindows) -> Bool {
        let screens = NSScreen.screens.map(\.visibleFrame)
        let styleMask: NSWindow.StyleMask = [.titled, .closable, .miniaturizable, .resizable]
        var fronts: [(window: NSWindow, frame: CGRect, saved: SavedWindow)] = []
        for savedWindow in saved.windows.reversed() {
            let frame = SavedWindows.placed(savedWindow.frame, on: screens)
            let content = NSWindow.contentRect(forFrameRect: frame, styleMask: styleMask).size
            var first: NSWindow?
            var previous: NSWindow?
            var front: NSWindow?
            for (index, tab) in savedWindow.tabs.enumerated() {
                let controller = makeController(contentSize: content, styleMask: styleMask)
                // Where it was, not offset from the other windows.
                controller.shouldCascadeWindows = false
                guard let window = controller.window else { continue }
                window.setFrame(frame, display: false)
                if let previous {
                    // After the tab before it, keeping the saved order.
                    previous.addTabbedWindow(window, ordered: .above)
                } else {
                    first = window
                    // Its own window, even with "Prefer tabs: Always" (reset below).
                    window.tabbingMode = .disallowed
                    controller.showWindow(nil)
                }
                previous = window
                controller.restore(tab)
                if index == savedWindow.selected {
                    front = window
                }
            }
            first?.tabbingMode = .automatic
            if let window = front ?? first {
                window.tabGroup?.selectedWindow = window
                fronts.append((window, frame, savedWindow))
            }
        }
        // Stacked back to front once all exist (the order they were made in isn't kept), and put
        // back where they were: showing a window can move it off another window's title bar.
        for (window, frame, _) in fronts {
            window.orderFront(nil)
            window.setFrame(frame, display: true)
        }
        let key = fronts.last { !$0.saved.minimised }?.window
        key?.makeKeyAndOrderFront(nil)
        let minimised = fronts.filter { $0.saved.minimised }.map(\.window)
        // From their normal frames, set above, so leaving full screen returns there.
        let fullScreen = fronts.filter { $0.saved.fullScreen && !$0.saved.minimised }.map(\.window)
        // After launching has finished, which AppKit needs for either.
        DispatchQueue.main.async {
            self.enterFullScreen(fullScreen[...]) {
                // Last: a window minimised while another goes full screen stays on screen.
                // Not one closed in the meantime.
                minimised.filter { $0.windowController != nil }.forEach { $0.miniaturize(nil) }
                if !fullScreen.isEmpty {
                    key?.makeKeyAndOrderFront(nil)
                }
            }
        }
        return !fronts.isEmpty
    }

    /// Puts `windows` in full screen one at a time (macOS refuses one while another is still on
    /// its way), then calls `done`. A window that doesn't report back (the app is hidden, say, or
    /// it was closed) is given up on after a few seconds.
    private func enterFullScreen(
        _ windows: ArraySlice<NSWindow>, then done: @escaping @MainActor () -> Void
    ) {
        guard let window = windows.first else {
            done()
            return
        }
        // Closed since it was restored.
        guard let controller = window.windowController as? TerminalWindowController else {
            enterFullScreen(windows.dropFirst(), then: done)
            return
        }
        controller.fullScreenWait = SettleOnce(timeout: .seconds(3)) { [weak self] in
            // After the notification has been handled, so AppKit has finished the transition.
            Task { @MainActor in
                self?.enterFullScreen(windows.dropFirst(), then: done)
            }
        }
        window.toggleFullScreen(nil)
    }

    /// Picks up a reloaded config in every window.
    func applyConfig() {
        for controller in controllers {
            controller.applyConfig()
        }
    }

    /// Every program running in any terminal (other than the shells), for confirming Quit.
    var runningPrograms: [String] {
        controllers.flatMap(\.runningPrograms)
    }

    /// Opens a new tab next to the window in front, with one terminal (a new window if there's
    /// no terminal window in front).
    @discardableResult
    func newTab(profile: String? = nil) -> TerminalWindowController {
        let profile = profile ?? configDefaultProfile().toString()
        guard let front = frontWindow else { return newWindow(profile: profile) }
        let styleMask = front.styleMask.intersection([.titled, .closable, .miniaturizable, .resizable])
        let content = front.contentRect(forFrameRect: front.frame).size
        let controller = makeController(contentSize: content, styleMask: styleMask)
        if let window = controller.window {
            front.addTabbedWindow(window, ordered: .above)
            window.makeKeyAndOrderFront(nil)
        }
        controller.addTerminal(profile: profile)
        return controller
    }

    /// Opens a window with one terminal, sized to the config's `window-columns` and
    /// `window-rows` (at most the screen's visible area), cascaded from the window in front or
    /// centred on the screen.
    @discardableResult
    func newWindow(profile: String? = nil) -> TerminalWindowController {
        let profile = profile ?? configDefaultProfile().toString()
        let previous = frontWindow
        // One screen for both the size (cells depend on its scale) and the position.
        let screen = previous?.screen ?? NSScreen.main
        let scale = Double(screen?.backingScaleFactor ?? 2)
        let requested = configWindowSize(scale, profile)
        // A legacy scrollbar is beside the columns, not over them.
        var size = NSSize(
            width: requested.width + TerminalScroller.reservedWidth, height: requested.height)
        let styleMask: NSWindow.StyleMask = [.titled, .closable, .miniaturizable, .resizable]
        if let visible = screen?.visibleFrame {
            let limit = NSWindow.contentRect(forFrameRect: visible, styleMask: styleMask).size
            size = NSSize(width: min(size.width, limit.width), height: min(size.height, limit.height))
        }
        let controller = makeController(contentSize: size, styleMask: styleMask)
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
        controller.addTerminal(profile: profile)
        return controller
    }
}
