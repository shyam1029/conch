import AppKit
import QuartzCore

/// A view showing one terminal running the user's login shell, and taking its keyboard and
/// input-method input.
///
/// The view owns a `CAMetalLayer` and hands it to Rust (`TerminalSurface`, crates/conch-ffi),
/// which starts the shell and a render thread drawing into the layer. The view's only jobs are
/// forwarding what happens to the window (size, scale, visibility, focus) and noticing when the
/// shell exits. It follows the rules on `LayerSurface` (crates/conch-render/src/surface.rs): the
/// surface is created on the main thread, the layer's drawable size is never set here, and the
/// surface is released before the view goes away.
final class TerminalView: NSView {
    /// Called when the shell exits, with its exit code.
    var onExit: ((Int32) -> Void)?
    /// Called when this terminal gets keyboard focus (its window tracks the focused terminal).
    var onFocus: (() -> Void)?
    /// The profile it starts with ("" for the top-level settings); set before it's in a window.
    var profile = ""
    /// The folder it starts in (a restored terminal's), or "" for its profile's choice; set
    /// before it's in a window.
    var folder = ""
    /// Called when the terminal's title changes (see `title`).
    var onTitleChange: ((String) -> Void)?
    /// Called once the person has seen why the terminal couldn't start.
    var onStartFailed: (() -> Void)?
    /// What the terminal is called: the title its program set (OSC 0/2), otherwise the program in
    /// the foreground, otherwise the shell's name.
    private(set) var title = TerminalView.shellName
    /// Polls since the foreground program was last asked for (it's asked about once a second).
    private var pollsSinceProgramCheck = 0
    private var foregroundProgram = ""
    /// The program its profile runs instead of the login shell (`ssh`), or "" (set at start).
    private var profileProgram = ""

    /// Shells: a profile running one of these is idle at its prompt, like the login shell.
    private static let shells: Set<String> = [
        "sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "nu", "elvish", "xonsh",
    ]

    /// The login shell's name (`zsh` for /bin/zsh), the title until there's a better one.
    private static let shellName: String = {
        let shell = ProcessInfo.processInfo.environment["SHELL"] ?? ""
        let name = (shell as NSString).lastPathComponent
        return name.isEmpty ? "Conch" : name
    }()

    private var surface: TerminalSurface?
    /// Names this terminal in its notifications, so a click finds it again.
    let notificationID = UUID()

    /// Applies the reloaded config: terminal settings (scrollback, default cursor,
    /// Option-as-Alt), font and padding.
    func applyConfig() {
        surface?.applyConfig()
    }

    /// View > Make Text Bigger (⌘+, or ⌘=, by default): this terminal only, until Make Text Normal Size.
    @objc func makeTextBigger(_ sender: Any?) {
        surface?.adjustFontSize(1)
    }

    /// View > Make Text Smaller (⌘−).
    @objc func makeTextSmaller(_ sender: Any?) {
        surface?.adjustFontSize(-1)
    }

    /// View > Make Text Normal Size (⌘0): back to the config's `font-size`.
    @objc func makeTextNormalSize(_ sender: Any?) {
        surface?.resetFontSize()
    }
    private var pollTimer: Timer?
    private var observers: [NSObjectProtocol] = []
    private var reportedFirstFrame = false
    private var reportedRendererStopped = false
    /// Starting failed once; don't try again on every resize.
    private var startFailed = false
    /// This view's terminal is finished (its shell exited, or its window closed or let it go):
    /// never start another one, even if a late resize arrives.
    private var ended = false
    /// The visibility last sent (the render thread starts out assuming visible).
    private var lastVisible = true
    /// Text the input method inserted during the current `keyDown` (`nil` outside one).
    private var keyText: [String]?
    /// Whether the input method passed the key being handled on as a command (see `doCommand`).
    private var keyCommandRequested = false
    /// Delivers key-ups while ⌘ is held, which AppKit doesn't send to the view (see `start`).
    private var keyUpMonitor: Any?
    /// The input method's composition text (dead key, Japanese input…), shown by Rust at the
    /// cursor.
    private var markedText = ""
    /// Keys whose press was sent to the program, so only those get a release.
    private var keysDown: Set<UInt16> = []
    /// This view's own tracking area (for mouse-moved events), replaced when it updates.
    private var mouseArea: NSTrackingArea?
    /// Repeats while a selection is dragged past the top or bottom, scrolling that way.
    private var autoscrollTimer: Timer?
    /// Where the pointer was last dragged (pixels from the view's top-left), and the modifiers.
    private var autoscrollPoint: (x: Double, y: Double, flags: UInt64)?
    /// The axis the current scroll gesture moves along (chosen at its start, kept through its
    /// momentum), so a slightly diagonal swipe doesn't switch between them.
    private var scrollSideways: Bool?
    /// Whether a paste confirmation sheet is up (only one at a time).
    private var confirmingPaste = false
    /// The clipboard prompt that's up: the request it asks about, and its sheet.
    private var clipboardSheet: (id: UInt64, window: NSWindow)?
    /// The link ⌘ was pressed on with the mouse, opened if the button is released on it.
    private var pressedLink: String?
    /// Whether a link is underlined under the pointer.
    private var hoveringLink = false
    /// Where the hovered link goes, shown while it's underlined.
    private var linkLabel: LinkLabel?
    /// The last size sent, so unchanged sizes aren't sent again.
    private var lastSize: (width: UInt32, height: UInt32, scale: Double)?

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        // Rust draws the layer's contents; AppKit must never redraw it.
        layerContentsRedrawPolicy = .never
    }

    required init?(coder: NSCoder) {
        fatalError("TerminalView is created in code")
    }

    override func makeBackingLayer() -> CALayer {
        let layer = CAMetalLayer()
        layer.isOpaque = true
        // During a live resize the old frame stays pinned to the top left (where the text
        // starts) until the next one is drawn, instead of being stretched.
        layer.contentsGravity = .topLeft
        return layer
    }

    override var acceptsFirstResponder: Bool { true }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        // A terminal lives as long as its view is in use, not as long as it's in one window:
        // splitting re-parents views, which takes them out of the window for a moment. Its
        // window controller ends it (`end()`) when its pane or window closes.
        stopWatchingWindow()
        guard let window else { return }
        if surface == nil {
            start()
        } else {
            (layer as? CAMetalLayer)?.contentsScale = window.backingScaleFactor
            observe(window)
            surface?.setFocused(window.isKeyWindow && window.firstResponder === self)
            sendSize()
        }
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        if surface == nil { start() } else { sendSize() }
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        if surface == nil { start() } else { sendSize() }
    }

    // MARK: - Surface lifecycle

    /// Starts the terminal once the view is in a window and has a real size (so the shell
    /// starts at the right size instead of being resized right away).
    private func start() {
        guard surface == nil, !ended, !startFailed, let window, !bounds.isEmpty,
            let metalLayer = layer as? CAMetalLayer, let size = pixelSize()
        else { return }
        metalLayer.contentsScale = window.backingScaleFactor
        // The layer's address, for Rust to take its own reference to it (see
        // `TerminalSurface::from_layer_pointer`).
        let pointer = UInt(bitPattern: Unmanaged.passUnretained(metalLayer).toOpaque())
        let surface = TerminalSurface(pointer, size.width, size.height, size.scale, profile, folder)
        profileProgram = configProfileProgram(profile).toString()
        let notice = surface.startNotice().toString()
        if !notice.isEmpty {
            // The profile's program couldn't start; the login shell runs instead. Say why, without
            // closing anything.
            log("Conch: \(notice)")
            let alert = NSAlert()
            alert.messageText = "The profile\u{2019}s program couldn\u{2019}t start"
            alert.informativeText = notice
            DispatchQueue.main.async { [weak window] in
                guard let window else { return }
                alert.beginSheetModal(for: window)
            }
        }
        if let error = surface.startError() {
            startFailed = true
            report(startError: error.toString(), in: window)
            return
        }
        self.surface = surface
        lastSize = size
        reportedFirstFrame = false
        reportedRendererStopped = false
        // Focused only as the window's first responder (it becomes that just below, or the
        // window's controller makes it so); a split window has one focused pane.
        surface.setFocused(window.isKeyWindow && window.firstResponder === self)
        // Visibility isn't sent now: a window that's still being shown reports itself occluded,
        // and the notification that it became visible may already have been posted. The render
        // thread assumes visible; `poll()` and occlusion notifications keep it up to date.
        lastVisible = true
        observe(window)
        // Unless another terminal has the focus already: a restored tab's focused pane is chosen
        // before its panes start.
        if !(window.firstResponder is TerminalView) {
            window.makeFirstResponder(self)
        }
        let timer = Timer(timeInterval: 0.1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.poll() }
        }
        timer.tolerance = 0.05
        // `.common`: keeps polling during live resize and menu tracking.
        RunLoop.main.add(timer, forMode: .common)
        pollTimer = timer
        // While ⌘ is held, AppKit keeps key-ups from the view; a program that got ⌘+key (the
        // kitty protocol) must still hear its release. Only keys whose press was sent count.
        keyUpMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyUp) { [weak self] event in
            let handled = MainActor.assumeIsolated { self?.commandKeyUp(event) ?? false }
            return handled ? nil : event
        }
    }

    /// Releases the surface (stopping the render thread, then the shell) and everything watching
    /// the window. Safe to call more than once. Blocks until the render thread has stopped,
    /// which is quick (at most the frame being drawn).
    func stop() {
        pollTimer?.invalidate()
        pollTimer = nil
        if let keyUpMonitor {
            NSEvent.removeMonitor(keyUpMonitor)
            self.keyUpMonitor = nil
        }
        stopAutoscroll()
        stopFollowingScroll()
        stopWatchingWindow()
        cancelComposition()
        denyClipboardPrompt()
        pressedLink = nil
        hoveringLink = false
        showTarget(nil)
        surface = nil
        lastSize = nil
        keyText = nil
        keysDown = []
    }

    /// Stops following the window's key, visibility and closing notifications.
    private func stopWatchingWindow() {
        for observer in observers {
            NotificationCenter.default.removeObserver(observer)
        }
        observers = []
    }

    /// Stops the terminal for good: no later resize starts another one.
    func end() {
        ended = true
        stop()
    }

    /// Shows why the terminal couldn't start, then closes the window.
    private func report(startError message: String, in window: NSWindow) {
        log("Conch: the terminal couldn't start: \(message)")
        let alert = NSAlert()
        alert.alertStyle = .critical
        alert.messageText = "The terminal couldn't start"
        alert.informativeText = message
        alert.beginSheetModal(for: window) { [weak self] _ in
            // Its window controller takes the pane away (closing the window if it was the last).
            self?.onStartFailed?()
        }
    }

    private func observe(_ window: NSWindow) {
        let center = NotificationCenter.default
        func watch(_ name: Notification.Name, _ action: @escaping @MainActor (TerminalView) -> Void) {
            let observer = center.addObserver(forName: name, object: window, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated {
                    if let self { action(self) }
                }
            }
            observers.append(observer)
        }
        // A closed window isn't always taken out of the view hierarchy right away: stop the shell
        // when it closes (its window controller ends it too).
        watch(NSWindow.willCloseNotification) { $0.end() }
        watch(NSWindow.didBecomeKeyNotification) { view in
            view.surface?.setFocused(view.window?.firstResponder === view)
        }
        watch(NSWindow.didResignKeyNotification) { view in
            view.stopAutoscroll()
            view.cancelComposition()
            view.keysDown = []
            view.surface?.setFocused(false)
        }
        watch(NSWindow.didChangeOcclusionStateNotification) { $0.syncVisibility() }
    }

    // MARK: - Forwarding

    /// The view's size in pixels and its scale, or `nil` without a window or a usable size.
    private func pixelSize() -> (width: UInt32, height: UInt32, scale: Double)? {
        guard let window else { return nil }
        let pixels = convertToBacking(bounds).size
        guard pixels.width.isFinite, pixels.height.isFinite else { return nil }
        let width = UInt32(clamping: Int(max(1, pixels.width.rounded())))
        let height = UInt32(clamping: Int(max(1, pixels.height.rounded())))
        return (width, height, Double(window.backingScaleFactor))
    }

    private func sendSize() {
        guard let surface, let window, let metalLayer = layer as? CAMetalLayer,
            let size = pixelSize()
        else { return }
        if let last = lastSize, last == size { return }
        // Allowed from the main thread: it doesn't change drawables (the render thread sets
        // the drawable size from the size sent here).
        metalLayer.contentsScale = window.backingScaleFactor
        surface.resize(size.width, size.height, size.scale)
        lastSize = size
    }

    /// Sends the window's current visibility if it changed. Called on occlusion notifications
    /// and on every poll, so a reading taken too early is corrected within a tenth of a second.
    private func syncVisibility() {
        guard let surface, let window else { return }
        let visible = window.occlusionState.contains(.visible)
        if visible != lastVisible {
            surface.setVisible(visible)
            lastVisible = visible
        }
    }

    private func poll() {
        updateCommandAvailability()
        syncVisibility()
        if !reportedFirstFrame, let surface, surface.framesPresented() > 0 {
            reportedFirstFrame = true
            // Checked by scripts/smoke-test-app.sh.
            log("Conch: first frame presented (\(surface.columns())x\(surface.rows()))")
        }
        if !reportedRendererStopped, let surface, !surface.isRendering() {
            reportedRendererStopped = true
            log("Conch: the renderer stopped unexpectedly")
        }
        // No local reference to the surface is kept past this point, so `stop()` really
        // releases it (stopping the render thread) before the window closes.
        updateTitle()
        postNotifications()
        if let written = surface?.takeClipboardWrite() {
            put(onPasteboard: written.toString())
        }
        serveClipboardRequest()
        updateLinkHover()
        onScrollbarUpdate?()
        if let code = surface?.pollExitCode() {
            end()
            onExit?(code)
        }
    }

    /// Tells the person about long commands that finished, and passes on programs' notifications,
    /// unless they're looking at this terminal. Both are taken either way.
    private func postNotifications() {
        guard let surface, let window else { return }
        let lookedAt = NotificationRules.isLookedAt(
            appActive: NSApp.isActive,
            windowKey: window.isKeyWindow || window.attachedSheet?.isKeyWindow == true,
            tabSelected: (window.tabGroup?.selectedWindow ?? window) === window,
            paneVisible: !isHiddenOrHasHiddenAncestor)
        while let finished = surface.takeFinishedCommand() {
            guard !lookedAt,
                NotificationRules.notifies(seconds: finished.seconds(), after: configNotifyAfter())
            else { continue }
            TerminalNotifications.post(
                title: NotificationRules.title(command: finished.command().toString()),
                body: NotificationRules.body(
                    exitCode: finished.exitCode(), duration: finished.durationText().toString()),
                terminal: notificationID, identifier: UUID().uuidString)
        }
        while let notification = surface.takeNotification() {
            guard !lookedAt, configProgramNotifications() else { continue }
            let given = notification.title().toString()
            TerminalNotifications.post(
                title: given.isEmpty ? title : given, body: notification.body().toString(),
                terminal: notificationID,
                identifier: NotificationRules.programIdentifier(terminal: notificationID))
        }
    }

    /// Keeps the Edit menu's command items, Cut and Delete enabled or not for the focus.
    private func updateCommandAvailability() {
        guard let surface, let window, window.isKeyWindow else { return }
        // The focused terminal speaks for its window; with none focused (the find field),
        // there's nothing to act on.
        let focused = window.firstResponder
        guard focused === self || !(focused is TerminalView) else { return }
        if CommandAvailability.shared.terminalFocused != (focused === self) {
            CommandAvailability.shared.terminalFocused = focused === self
            refreshMenus()
        }
        let available = focused === self && surface.hasCommands()
        if CommandAvailability.shared.hasCommands != available {
            CommandAvailability.shared.hasCommands = available
        }
    }

    private func updateTitle() {
        guard let surface else { return }
        pollsSinceProgramCheck += 1
        if pollsSinceProgramCheck >= 10 {
            pollsSinceProgramCheck = 0
            foregroundProgram = surface.foregroundProgram().toString()
        }
        let set = surface.title().toString()
        let fallback = profileProgram.isEmpty ? Self.shellName : profileProgram
        let title = !set.isEmpty ? set : !foregroundProgram.isEmpty ? foregroundProgram : fallback
        if title != self.title {
            self.title = title
            onTitleChange?(title)
        }
    }

    // MARK: - Find (the find bar drives these)

    /// The find bar's last text, so reopening it (or Find Next) searches for it again.
    var lastFindText = ""

    /// Finds `text` on screen and in the scrollback, highlighting the matches (as a regular
    /// expression while the find bar's `.*` is on).
    func find(_ text: String) {
        surface?.find(text, FindBar.regex)
    }

    /// Selects the next (older) match and scrolls to it.
    func findNext() {
        surface?.findNext()
        followScroll()
    }

    /// Selects the previous (newer) match and scrolls to it.
    func findPrevious() {
        surface?.findPrevious()
        followScroll()
    }

    /// Closes the search: no more highlights.
    func endFind() {
        surface?.endFind()
    }

    /// The search's progress for the find bar: matches found, the selected one's place (newest
    /// first, or nil), whether it's still looking through the scrollback, and why the regular
    /// expression can't be used, if it can't.
    func searchStatus() -> (total: Int, selected: Int?, searching: Bool, problem: String?) {
        guard let surface else { return (0, nil, false, nil) }
        let selected = surface.searchSelected()
        return (
            Int(clamping: surface.searchTotal()), selected < 0 ? nil : Int(clamping: selected),
            surface.isSearching(),
            surface.isSearchInvalid()
                ? "Invalid pattern" : surface.isSearchTooLarge() ? "Pattern too large" : nil
        )
    }

    // MARK: - Scrollbar (the pane's scroller drives these)

    /// Called on every poll, and each screen refresh just after a scroll, for the pane's
    /// scrollbar.
    var onScrollbarUpdate: (() -> Void)?
    /// Runs for a moment after the view was asked to scroll.
    private var scrollLink: CADisplayLink?
    private var followScrollUntil: CFTimeInterval = 0

    /// The IO thread moves the view a moment after it's asked, and nothing tells the app when:
    /// watches for a short while, so the scrollbar doesn't wait for the next poll.
    private func followScroll() {
        followScrollUntil = CACurrentMediaTime() + 0.25
        guard scrollLink == nil else { return }
        let link = displayLink(target: self, selector: #selector(scrollTick(_:)))
        link.add(to: .main, forMode: .common)
        scrollLink = link
    }

    @objc private func scrollTick(_ link: CADisplayLink) {
        onScrollbarUpdate?()
        if CACurrentMediaTime() > followScrollUntil {
            stopFollowingScroll()
        }
    }

    private func stopFollowingScroll() {
        // The link holds on to this view until then.
        scrollLink?.invalidate()
        scrollLink = nil
    }

    var alternateScreen: Bool { surface?.alternateScreen() ?? false }

    /// The view's place in the history.
    func scrollPosition() -> ScrollbarMath.Position {
        guard let position = surface?.scrollPosition() else { return .init() }
        return .init(total: position.total, offset: position.offset, len: position.len)
    }

    /// Where the find matches are, if that changed since generation `seen`.
    func searchMarks(seen: UInt64) -> MarkList? {
        surface?.searchMarks(seen)
    }

    /// Scrolls so that `row` (counted from the oldest) is at the top.
    func scroll(toRow row: UInt64) {
        surface?.scrollToRow(row)
        followScroll()
    }

    /// The selected text, or "" without a selection.
    func selectedText() -> String {
        surface?.selectionText()?.toString() ?? ""
    }

    // MARK: - Clearing and scrolling (menus and bound keys)

    /// Edit > Clear Buffer: the history, and the screen too at the shell's prompt.
    func clearBuffer() {
        surface?.clearBuffer()
    }

    /// Edit > Clear Scrollback: the history only.
    func clearScrollback() {
        surface?.clearScrollback()
    }

    /// Does a `scroll-…` action.
    func scrollHistory(_ action: String) {
        switch action {
        case "scroll-line-up": surface?.scrollLines(-1)
        case "scroll-line-down": surface?.scrollLines(1)
        case "scroll-page-up": surface?.scrollPages(-1)
        case "scroll-page-down": surface?.scrollPages(1)
        case "scroll-to-top": surface?.scrollToEnd(false)
        case "scroll-to-bottom": surface?.scrollToEnd(true)
        default: break
        }
        followScroll()
    }

    /// The program in the foreground if it isn't the shell (such as `vim`): closing this terminal
    /// would interrupt it.
    /// The folder the terminal is in (the one its shell reported, else the shell's own), or ""
    /// if it isn't known.
    func workingDirectory() -> String {
        surface?.workingDirectory().toString() ?? ""
    }

    func runningProgram() -> String? {
        guard let surface else { return nil }
        let program = surface.foregroundProgram().toString()
        if !program.isEmpty {
            return program
        }
        // A profile's own program (such as `ssh host`) is what closing would end, unless it's a
        // shell waiting at its prompt.
        let profile = profileProgram
        return profile.isEmpty || Self.shells.contains(profile) ? nil : profile
    }

    private func log(_ line: String) {
        FileHandle.standardOutput.write(Data((line + "\n").utf8))
    }
}

// MARK: - Keyboard

extension TerminalView {
    override func keyDown(with event: NSEvent) {
        guard surface != nil else {
            super.keyDown(with: event)
            return
        }
        if applyBinding(event) == .handled {
            return
        }
        // ⌘ combinations are app shortcuts (the menus had their turn). One no menu took goes
        // only to a program using the kitty keyboard protocol, which reports it as Super+key;
        // otherwise it mustn't type its letter into the shell.
        if event.modifierFlags.contains(.command) {
            if surface?.kittyKeyboardFlags() ?? 0 != 0 {
                send(event, action: event.isARepeat ? 1 : 0, text: "")
            }
            return
        }
        // The input method sees every key first: it may insert text, start or update a
        // composition (dead keys, Japanese input…), or leave the key alone.
        let wasComposing = hasMarkedText()
        keyText = []
        keyCommandRequested = false
        interpretKeyEvents([event])
        let inserted = keyText ?? []
        keyText = nil
        let actions = KeyComposition.actions(
            wasComposing: wasComposing, stillComposing: hasMarkedText(), inserted: inserted,
            commandRequested: keyCommandRequested, keyText: event.characters ?? "")
        for action in actions {
            switch action {
            case .commit(let text):
                surface?.insertText(text)
            case .key(let text):
                // Not text (arrows, Return, Ctrl+C…): Rust encodes it from the key itself.
                send(event, action: event.isARepeat ? 1 : 0, text: text)
            }
        }
    }

    /// A key-up with ⌘ held, for this view: sent like any release (see `start`). Whether it was.
    private func commandKeyUp(_ event: NSEvent) -> Bool {
        guard event.modifierFlags.contains(.command), event.window === window,
            window?.firstResponder === self, keysDown.contains(event.keyCode)
        else { return false }
        keyUp(with: event)
        return true
    }

    /// A modifier key alone (Shift, Control, Option, ⌘) went down or up: reported only to a
    /// program that asked the kitty keyboard protocol for all keys.
    override func flagsChanged(with event: NSEvent) {
        updateLinkHover()
        guard let surface, surface.kittyKeyboardFlags() & 8 != 0 else {
            super.flagsChanged(with: event)
            return
        }
        // macOS reports Caps Lock once per press, as the lock turning on or off, never its
        // release: sent as a press and a release together.
        if event.keyCode == Self.capsLockKey {
            for action: UInt8 in [0, 2] {
                surface.keyEvent(
                    action, event.keyCode, UInt64(event.modifierFlags.rawValue), "", 0, false)
            }
            return
        }
        guard let mask = Self.modifierKeyMasks[event.keyCode] else {
            super.flagsChanged(with: event)
            return
        }
        // Which side's key, from the device-dependent bits: releasing one Shift while the other
        // is held still leaves `.shift` set.
        let down = event.modifierFlags.rawValue & mask != 0
        // A release only for a press that was sent (focus may have moved in between).
        if down {
            keysDown.insert(event.keyCode)
        } else if keysDown.remove(event.keyCode) == nil {
            return
        }
        // Not `send`: a modifier key event has no characters to ask for.
        surface.keyEvent(
            down ? 0 : 2, event.keyCode, UInt64(event.modifierFlags.rawValue), "", 0, false)
    }

    /// Caps Lock's virtual key code (kVK_CapsLock).
    private static let capsLockKey: UInt16 = 0x39

    /// Modifier keys' virtual key codes and their device-dependent flag bits (IOKit's
    /// `NX_DEVICE…KEYMASK`).
    private static let modifierKeyMasks: [UInt16: UInt] = [
        0x38: 0x02, 0x3C: 0x04,  // left, right Shift
        0x3B: 0x01, 0x3E: 0x2000,  // left, right Control
        0x3A: 0x20, 0x3D: 0x40,  // left, right Option
        0x37: 0x08, 0x36: 0x10,  // left, right Command
    ]

    override func keyUp(with event: NSEvent) {
        guard surface != nil else {
            super.keyUp(with: event)
            return
        }
        // Releases matter only to programs using the kitty keyboard protocol; Rust decides. Only
        // keys whose press was sent get one (not keys the input method used).
        if keysDown.remove(event.keyCode) != nil {
            send(event, action: 2, text: "")
        }
    }

    /// AppKit offers key equivalents to views before the menus. Bound keys are taken here:
    /// SwiftUI refreshes a menu item only when its menu opens, so a stale disabled one would
    /// swallow the key (and a taken key fires once: the menu never sees it). Control
    /// combinations AppKit would otherwise keep (Ctrl+Tab, Ctrl+Return…) go to the terminal.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard event.type == .keyDown, window?.firstResponder === self, surface != nil else {
            return super.performKeyEquivalent(with: event)
        }
        switch applyBinding(event) {
        case .handled:
            return true
        case .program:
            // Not for the menus either.
            keyDown(with: event)
            return true
        case .passOn:
            break
        }
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if flags.contains(.control) && !flags.contains(.command) {
            keyDown(with: event)
            return true
        }
        if keepsFromMenus(KeyPress(event)) {
            keyDown(with: event)
            return true
        }
        return super.performKeyEquivalent(with: event)
    }

    private enum KeyOutcome {
        /// The binding did its work.
        case handled
        /// The key is bound, but it's the program's or the input method's just now.
        case program
        /// Unbound, or there was nothing for the action to do: the key goes on as usual.
        case passOn
    }

    private var keyTable: KeyTable {
        AppConfig.shared.keys.table(for: profile)
    }

    /// Does what the key is bound to in this terminal, if anything.
    private func applyBinding(_ event: NSEvent) -> KeyOutcome {
        guard let surface else { return .passOn }
        let resolution = keyTable.resolve(
            KeyPress(event), kittyKeyboard: surface.kittyKeyboardFlags() != 0,
            atPrompt: surface.atPrompt(), composing: hasMarkedText(),
            alternateScreen: surface.alternateScreen())
        switch resolution {
        case .unbound:
            return .passOn
        case .program:
            return .program
        case .apply(let binding):
            switch binding.effect {
            case .text(let text):
                surface.sendText(text)
                return .handled
            case .action(let action):
                return perform(action) ? .handled : .passOn
            }
        }
    }

    /// Whether the action did anything. Copy and Paste are checked as their menu items are.
    private func perform(_ action: String) -> Bool {
        let checked: [String: Selector] = ["copy": #selector(copy(_:)), "paste": #selector(paste(_:))]
        if let selector = checked[action],
            !validateMenuItem(NSMenuItem(title: "", action: selector, keyEquivalent: ""))
        {
            return false
        }
        return AppActions.perform(action)
    }

    /// Whether a menu would take a key that this terminal keeps: one its profile unbound, Copy
    /// or Paste with nothing to do (their menu items are always enabled), or an unbound ⌘X (Cut
    /// is for text fields).
    private func keepsFromMenus(_ press: KeyPress) -> Bool {
        guard let binding = keyTable.binding(for: press) else {
            return (press.modifiers == .command && press.character.lowercased() == "x")
                || AppConfig.shared.keys.global.binding(for: press) != nil
        }
        return binding.effect == .action("copy") || binding.effect == .action("paste")
    }

    /// Commands the input system derives from keys (moveLeft:, insertNewline:…) aren't used:
    /// the key itself is sent to the program. Overridden so AppKit doesn't beep. One exception:
    /// an input method cancelling with Escape while still composing.
    override func doCommand(by selector: Selector) {
        if selector == #selector(cancelOperation(_:)) && hasMarkedText() {
            cancelComposition()
        }
        // During a key-down, the key itself is sent (see `keyDown`): the command only says the
        // input method passed it on (Korean input commits a syllable on Return and passes it on).
        if keyText != nil {
            keyCommandRequested = true
        }
    }

    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted {
            surface?.setFocused(window?.isKeyWindow == true)
            onFocus?()
        }
        return accepted
    }

    /// Losing keyboard focus ends any composition (cancelled, as Terminal.app does).
    override func resignFirstResponder() -> Bool {
        cancelComposition()
        keysDown = []
        let resigned = super.resignFirstResponder()
        if resigned {
            surface?.setFocused(false)
        }
        return resigned
    }

    private func send(_ event: NSEvent, action: UInt8, text: String) {
        // The key's character on the current layout without any modifiers ("a" for Shift+A,
        // "1" for Shift+1), which the kitty protocol and Option-as-Alt need.
        let unshifted =
            event.characters(byApplyingModifiers: [])?.unicodeScalars.first?.value ?? 0
        if action != 2 {
            keysDown.insert(event.keyCode)
        }
        surface?.keyEvent(
            action, event.keyCode, UInt64(event.modifierFlags.rawValue), text, unshifted, false)
    }
}

extension KeyPress {
    /// From a key-down. With ⌘, the character is the one the layout gives with ⌘ held (Latin on
    /// Cyrillic or Greek layouts, QWERTY on "Dvorak - QWERTY ⌘"), as menu shortcuts have it.
    init(_ event: NSEvent) {
        let flags = event.modifierFlags
        var modifiers: KeyModifiers = []
        if flags.contains(.command) { modifiers.insert(.command) }
        if flags.contains(.control) { modifiers.insert(.control) }
        if flags.contains(.option) { modifiers.insert(.option) }
        if flags.contains(.shift) { modifiers.insert(.shift) }
        self.init(
            modifiers: modifiers, keyCode: event.keyCode,
            character: event.characters(
                byApplyingModifiers: flags.contains(.command) ? .command : []) ?? "",
            shifted: event.characters(byApplyingModifiers: .shift) ?? "")
    }
}

// MARK: - Copy and paste

extension TerminalView: NSMenuItemValidation {
    /// Edit > Paste (⌘V): pasted the way the program expects (marked as a paste if it asked,
    /// without control characters). Several lines into a program that would run each one as a
    /// command are pasted only after confirmation.
    @objc func paste(_ sender: Any?) {
        guard let surface, !confirmingPaste,
            let text = NSPasteboard.general.string(forType: .string)
        else { return }
        // With `confirm-paste = false` in the config, multi-line pastes go through unasked.
        switch surface.paste(text, !configConfirmPaste()) {
        case 1: confirmPaste(text)
        case 3: pasteRefused()
        case 4: NSSound.beep()  // a clipboard prompt is being answered
        default: break
        }
    }

    /// Edit > Select All (⌘A): the scrollback and the screen.
    @objc override func selectAll(_ sender: Any?) {
        surface?.selectAll()
    }

    /// Edit > Copy (⌘C): the selection to the pasteboard.
    @objc func copy(_ sender: Any?) {
        copySelection()
    }

    /// Puts the selected text on the general pasteboard; nothing happens without a selection.
    func copySelection() {
        // Asks for the text directly: `hasSelection()` can lag the mouse events just sent (a fast
        // double click), while this request is queued behind them. It waits at most 500 ms.
        put(onPasteboard: surface?.selectionText()?.toString())
    }

    fileprivate func put(onPasteboard text: String?) {
        guard let text, !text.isEmpty else { return }
        let pasteboard = NSPasteboard.general
        // The same text again (a repeated copy) leaves the pasteboard and clipboard managers be.
        guard pasteboard.string(forType: .string) != text else { return }
        pasteboard.clearContents()
        pasteboard.setString(text, forType: .string)
    }

    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        if menuItem.action == #selector(copy(_:)) {
            return surface?.hasSelection() == true
        }
        if menuItem.action == #selector(paste(_:)) {
            // Asks whether there's text without reading it (it may be large or provided lazily).
            return surface != nil && !confirmingPaste
                && NSPasteboard.general.canReadObject(forClasses: [NSString.self], options: nil)
        }
        return true
    }

    /// The paste couldn't be queued: the program isn't reading its input, or the text is more
    /// than the 4 MB that may wait for it. Says so, rather than freezing or dropping it silently.
    private func pasteRefused() {
        // One notice at a time (repeated ⌘V while it's up just beeps).
        guard let window, window.attachedSheet == nil else {
            NSSound.beep()
            return
        }
        let alert = NSAlert()
        alert.messageText = "Couldn\u{2019}t paste"
        alert.informativeText =
            "The program isn\u{2019}t reading its input fast enough, or the text is over 4 MB."
        alert.beginSheetModal(for: window)
    }

    private func confirmPaste(_ text: String) {
        guard let window else { return }
        var lines = text.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline)
        if lines.count > 1, lines.last?.isEmpty == true {
            lines.removeLast()  // a final line break doesn't start another line
        }
        let preview = lines.prefix(3)
            .map { $0.count > 80 ? $0.prefix(80) + "…" : $0 }
            .joined(separator: "\n")
        let alert = NSAlert()
        alert.messageText =
            lines.count == 1 ? "Paste text with a line break?" : "Paste \(lines.count) lines?"
        alert.informativeText =
            "The program here doesn't mark pasted text, so each line may run as a command.\n\n"
            + preview + (lines.count > 3 ? "\n…" : "")
        let pasteButton = alert.addButton(withTitle: "Paste")
        let cancelButton = alert.addButton(withTitle: "Cancel")
        // Return cancels; pasting takes a deliberate click (or Space on the button).
        pasteButton.keyEquivalent = ""
        cancelButton.keyEquivalent = "\r"
        confirmingPaste = true
        alert.beginSheetModal(for: window) { [weak self] response in
            guard let self else { return }
            confirmingPaste = false
            guard response == .alertFirstButtonReturn, let surface else { return }
            switch surface.paste(text, true) {
            // After the confirmation sheet has gone.
            case 3: DispatchQueue.main.async { self.pasteRefused() }
            case 4: NSSound.beep()
            default: break
            }
        }
    }
}

// MARK: - Programs and the clipboard

extension TerminalView {
    /// Answers a program's read of the clipboard: straight away if the settings or an earlier
    /// answer allow it, otherwise by asking. Its output waits meanwhile (Rust refuses after 60
    /// seconds, and the question then goes).
    fileprivate func serveClipboardRequest() {
        guard let surface, let window else { return }
        if let sheet = clipboardSheet {
            if surface.clipboardRequest()?.id() != sheet.id {
                dismissClipboardSheet()
            }
            return
        }
        guard let request = surface.clipboardRequest() else { return }
        let id = request.id()
        guard request.ask() else {
            allowClipboardRead(id, remember: false)
            return
        }
        // One sheet at a time; this one waits its turn.
        guard window.attachedSheet == nil else { return }
        let alert = NSAlert()
        alert.messageText = ClipboardRules.title(program: request.program().toString())
        alert.informativeText =
            "It would get the text you last copied, which may be private. Deny unless you expect this."
        let always = NSButton(
            checkboxWithTitle: "Always allow for this program in this terminal", target: nil,
            action: nil)
        if request.canRemember() {
            alert.accessoryView = always
        }
        let allow = alert.addButton(withTitle: "Allow")
        let deny = alert.addButton(withTitle: "Deny")
        // Return denies: typing when the question appears mustn't hand over the clipboard.
        allow.keyEquivalent = ""
        deny.keyEquivalent = "\r"
        clipboardSheet = (id, alert.window)
        alert.beginSheetModal(for: window) { [weak self] response in
            guard let self else { return }
            if clipboardSheet?.id == id {
                clipboardSheet = nil
            }
            if response == .alertFirstButtonReturn {
                allowClipboardRead(id, remember: always.state == .on)
            } else {
                // Ignored if the request has already gone.
                self.surface?.denyClipboardRead(id)
            }
        }
    }

    private func allowClipboardRead(_ id: UInt64, remember: Bool) {
        let text = NSPasteboard.general.string(forType: .string) ?? ""
        surface?.allowClipboardRead(id, text, remember)
    }

    /// Refuses the request being asked about and takes its sheet down, so it can't hold up
    /// closing. Whether there was one.
    @discardableResult
    func denyClipboardPrompt() -> Bool {
        guard let sheet = clipboardSheet else { return false }
        surface?.denyClipboardRead(sheet.id)
        dismissClipboardSheet()
        return true
    }

    private func dismissClipboardSheet() {
        guard let sheet = clipboardSheet?.window else { return }
        clipboardSheet = nil
        sheet.sheetParent?.endSheet(sheet, returnCode: .abort)
    }
}

// MARK: - Links

extension TerminalView {
    /// This Mac's name, as `file://` links made here carry it.
    private static let hostName: String = {
        var name = [CChar](repeating: 0, count: 256)
        return gethostname(&name, name.count - 1) == 0 ? String(cString: name) : ""
    }()

    /// The link under an event's position: where it goes and, for a hyperlink, what it shows.
    private func link(at event: NSEvent) -> (url: String, shown: String?)? {
        let position = pixelPosition(of: event)
        return surface?.linkAt(position.x, position.y).map {
            ($0.url().toString(), $0.shown()?.toString())
        }
    }

    /// Underlines the link under the pointer while ⌘ is held, and shows the pointing hand. Reads
    /// the current state, so whatever changed it (⌘, the mouse, scrolling, output) ends here.
    fileprivate func updateLinkHover() {
        guard let surface else { return }
        var link: String?
        if let window, window.isKeyWindow, window.attachedSheet == nil,
            NSEvent.modifierFlags.contains(.command)
        {
            let point = window.mouseLocationOutsideOfEventStream
            if window.contentView?.hitTest(point) === self {
                let local = convert(point, from: nil)
                let scale = window.backingScaleFactor
                link = surface.hoverLink(
                    Double(local.x * scale), Double((bounds.height - local.y) * scale))?.toString()
            }
        }
        showTarget(link)
        if link != nil {
            NSCursor.pointingHand.set()
            hoveringLink = true
        } else if hoveringLink {
            surface.clearLink()
            NSCursor.arrow.set()
            hoveringLink = false
        }
    }

    /// Shows where the hovered link goes at the bottom left, as a browser does: what a
    /// hyperlink shows needn't be it. `nil` takes it away.
    private func showTarget(_ link: String?) {
        guard let link else {
            linkLabel?.removeFromSuperview()
            linkLabel = nil
            return
        }
        let label = linkLabel ?? LinkLabel(labelWithString: "")
        if linkLabel == nil {
            linkLabel = label
            addSubview(label)
        }
        let rgb = configBackgroundRgb(profile)
        let channels = [16, 8, 0].map { CGFloat((rgb >> $0) & 0xFF) / 255 }
        let dark = 0.299 * channels[0] + 0.587 * channels[1] + 0.114 * channels[2] < 0.5
        label.drawsBackground = true
        label.backgroundColor = NSColor(
            srgbRed: channels[0], green: channels[1], blue: channels[2], alpha: 1)
        label.textColor = dark ? .white : .black
        label.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        label.lineBreakMode = .byTruncatingMiddle
        label.stringValue = LinkRules.shown(link)
        label.sizeToFit()
        label.setFrameOrigin(.zero)
        label.setFrameSize(
            NSSize(width: min(label.frame.width, bounds.width), height: label.frame.height))
    }

    /// Opens a ⌘-clicked link, asking first unless it's one that's safe to open. A hyperlink
    /// that shows one host and goes to another is always asked about.
    private func open(link: String, shown: String?) {
        guard let warning = LinkRules.mismatchWarning(shown: shown, target: link) else {
            open(link: link)
            return
        }
        confirmOpening(link, question: warning) { [weak self] in
            // Already asked: a link that would be asked about anyway isn't asked twice.
            if LinkRules.directURL(link, hostName: Self.hostName) != nil {
                // After this sheet has gone, so a file can bring up its own.
                Task { @MainActor in self?.open(link: link) }
            } else if let url = URL(string: link) {
                NSWorkspace.shared.open(url)
            }
        }
    }

    private func open(link: String) {
        guard let url = LinkRules.directURL(link, hostName: Self.hostName) else {
            confirmOpening(link) {
                if let url = URL(string: link) {
                    NSWorkspace.shared.open(url)
                }
            }
            return
        }
        if url.isFileURL {
            open(file: url)
        } else {
            NSWorkspace.shared.open(url)
        }
    }

    /// Opens a file on this Mac, judged by what its symbolic links lead to.
    private func open(file link: URL) {
        let keys: Set<URLResourceKey> = [
            .isDirectoryKey, .isRegularFileKey, .isPackageKey, .isExecutableKey, .isAliasFileKey,
            .contentTypeKey,
        ]
        // Between this check and the open, another process on this Mac could swap the file;
        // that takes something already running here, so it's accepted.
        // `realpath` rather than `resolvingSymlinksInPath`, which leaves /tmp and /var as they are.
        guard let resolved = realpath(link.path(percentEncoded: false), nil) else {
            NSSound.beep()
            return
        }
        let file = URL(fileURLWithPath: String(cString: resolved))
        free(resolved)
        guard let values = try? file.resourceValues(forKeys: keys) else {
            NSSound.beep()
            return
        }
        let action = LinkRules.fileAction(
            LinkRules.FileFacts(
                isDirectory: values.isDirectory == true,
                isRegularFile: values.isRegularFile == true, isPackage: values.isPackage == true,
                isExecutable: values.isExecutable == true, isAlias: values.isAliasFile == true,
                type: values.contentType, pathExtension: file.pathExtension))
        switch action {
        case .open: NSWorkspace.shared.open(file)
        case .reveal: NSWorkspace.shared.activateFileViewerSelecting([file])
        case .ask:
            confirmOpening(file.path(percentEncoded: false)) { NSWorkspace.shared.open(file) }
        }
    }

    /// `question` with `shown` (a link or a file's path); `open` runs if they say so.
    private func confirmOpening(
        _ shown: String, question: String = "Open this link?",
        open: @escaping @MainActor () -> Void
    ) {
        guard let window, window.attachedSheet == nil else {
            NSSound.beep()
            return
        }
        let alert = NSAlert()
        alert.messageText = question
        alert.informativeText = LinkRules.shown(shown)
        let openButton = alert.addButton(withTitle: "Open")
        let cancelButton = alert.addButton(withTitle: "Cancel")
        openButton.keyEquivalent = ""
        cancelButton.keyEquivalent = "\r"
        alert.beginSheetModal(for: window) { response in
            if response == .alertFirstButtonReturn {
                open()
            }
        }
    }

    /// The context menu's Copy Link.
    @objc func copyLink(_ sender: Any?) {
        put(onPasteboard: (sender as? NSMenuItem)?.representedObject as? String)
    }
}

/// The hovered link's target: only shown, so the pointer goes through to the terminal.
private final class LinkLabel: NSTextField {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

// MARK: - Commands

/// The commands the shell ran (with shell integration).
extension TerminalView {
    /// Edit > Jump to Previous Command (⌘↑).
    @objc func jumpToPreviousCommand(_ sender: Any?) {
        surface?.jumpToPrompt(-1)
        followScroll()
    }

    /// Edit > Jump to Next Command (⌘↓).
    @objc func jumpToNextCommand(_ sender: Any?) {
        surface?.jumpToPrompt(1)
        followScroll()
    }

    /// Edit > Select Output (⌘⇧A): what the last command printed.
    @objc func selectCommandOutput(_ sender: Any?) {
        surface?.selectOutput()
    }

    /// Edit > Copy Command (the last one), or the context menu's (the clicked one).
    @objc func copyCommand(_ sender: Any?) {
        put(onPasteboard: surface?.commandText(Self.command(of: sender))?.toString())
    }

    /// Edit > Copy Output, or the context menu's, like `copyCommand`.
    @objc func copyCommandOutput(_ sender: Any?) {
        put(onPasteboard: surface?.outputText(Self.command(of: sender))?.toString())
    }

    /// The command a context-menu item is for; 0 (the last one) from the Edit menu.
    private static func command(of sender: Any?) -> UInt64 {
        (sender as? NSMenuItem)?.representedObject as? UInt64 ?? 0
    }
}

// MARK: - Mouse

extension TerminalView {
    /// Motion is reported to programs that track the mouse, so the view needs mouse-moved
    /// events while its window is key.
    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        // Only this view's own area is replaced; AppKit may keep others on the view.
        if let mouseArea {
            removeTrackingArea(mouseArea)
        }
        let area = NSTrackingArea(
            rect: .zero, options: [.mouseMoved, .activeInKeyWindow, .inVisibleRect],
            owner: self)
        addTrackingArea(area)
        mouseArea = area
    }

    // ⌘-click on a link is the terminal's, even while the program tracks the mouse (which can't
    // see ⌘ anyway): neither the press nor its drag and release are reported or select.
    override func mouseDown(with event: NSEvent) {
        pressedLink = event.modifierFlags.contains(.command) ? link(at: event)?.url : nil
        if pressedLink == nil {
            mouse(event, action: 0, button: 1)
        } else if window?.firstResponder !== self {
            window?.makeFirstResponder(self)
        }
    }
    override func mouseUp(with event: NSEvent) {
        stopAutoscroll()
        guard let pressed = pressedLink else {
            mouse(event, action: 1, button: 1)
            return
        }
        pressedLink = nil
        // Not if the pointer left it (or it scrolled away) before the release.
        if let released = link(at: event), released.url == pressed {
            open(link: released.url, shown: released.shown)
        }
    }
    override func mouseDragged(with event: NSEvent) {
        guard pressedLink == nil else { return }
        mouse(event, action: 2, button: 1)
        updateAutoscroll(event)
    }
    // A right-click goes to a program that tracks the mouse; otherwise it shows the context
    // menu (`menu(for:)`). Control-click doesn't come here: AppKit asks `menu(for:)` first, and
    // while the program tracks the mouse (no menu) it arrives as a Control-left click.
    override func rightMouseDown(with event: NSEvent) {
        if surface?.mouseTracking() == true {
            mouse(event, action: 0, button: 2)
        } else {
            // The menu's actions (Split, Find) are for the pane that was clicked.
            if window?.firstResponder !== self {
                window?.makeFirstResponder(self)
            }
            super.rightMouseDown(with: event)
        }
    }

    /// The context menu (right-click or Control-click), when the program doesn't track the
    /// mouse. It's for the pane that was clicked (which gets the focus) and its window.
    override func menu(for event: NSEvent) -> NSMenu? {
        guard surface?.mouseTracking() != true else { return nil }
        if window?.firstResponder !== self {
            window?.makeFirstResponder(self)
        }
        cancelComposition()
        let controller = window?.windowController
        let menu = NSMenu()
        // `name`: the action whose shortcut the item shows.
        func add(_ title: String, _ action: Selector, _ name: String, target: AnyObject?) -> NSMenuItem {
            let item = menu.addItem(withTitle: title, action: action, keyEquivalent: "")
            item.target = target
            if let binding = AppConfig.shared.keys.global.shortcut(for: name),
                let key = binding.menuKey
            {
                item.keyEquivalent = String(key)
                var mask: NSEvent.ModifierFlags = []
                if binding.modifiers.contains(.command) { mask.insert(.command) }
                if binding.modifiers.contains(.control) { mask.insert(.control) }
                if binding.modifiers.contains(.option) { mask.insert(.option) }
                if binding.modifiers.contains(.shift) { mask.insert(.shift) }
                item.keyEquivalentModifierMask = mask
            }
            return item
        }
        _ = add("Copy", #selector(copy(_:)), "copy", target: self)
        _ = add("Paste", #selector(paste(_:)), "paste", target: self)
        _ = add("Select All", #selector(selectAll(_:)), "select-all", target: self)
        let position = pixelPosition(of: event)
        if let link = surface?.linkAt(position.x, position.y)?.url().toString() {
            menu.addItem(.separator())
            add("Copy Link", #selector(copyLink(_:)), "", target: self).representedObject = link
        }
        let command = surface?.commandAt(position.x, position.y) ?? 0
        if command != 0 {
            menu.addItem(.separator())
            add("Copy Command", #selector(copyCommand(_:)), "", target: self).representedObject = command
            add("Copy Output", #selector(copyCommandOutput(_:)), "", target: self)
                .representedObject = command
        }
        menu.addItem(.separator())
        _ = add(
            "Split Right", #selector(TerminalWindowController.splitRight(_:)), "split-right",
            target: controller)
        _ = add(
            "Split Down", #selector(TerminalWindowController.splitDown(_:)), "split-down",
            target: controller)
        menu.addItem(.separator())
        _ = add(
            "Find\u{2026}", #selector(TerminalWindowController.showFind(_:)), "find",
            target: controller)
        return menu
    }
    override func rightMouseUp(with event: NSEvent) { mouse(event, action: 1, button: 2) }
    override func rightMouseDragged(with event: NSEvent) { mouse(event, action: 2, button: 2) }
    // AppKit reports every other button as `otherMouse…`; only the middle one (button 2) is
    // reported. Back and forward buttons aren't terminal mouse buttons.
    override func otherMouseDown(with event: NSEvent) { middleMouse(event, action: 0) }
    override func otherMouseUp(with event: NSEvent) { middleMouse(event, action: 1) }
    override func otherMouseDragged(with event: NSEvent) { middleMouse(event, action: 2) }
    override func mouseMoved(with event: NSEvent) {
        mouse(event, action: 2, button: 0)
        updateLinkHover()
    }

    override func scrollWheel(with event: NSEvent) {
        guard let surface else {
            super.scrollWheel(with: event)
            return
        }
        let position = pixelPosition(of: event)
        let flags = UInt64(event.modifierFlags.rawValue)
        let precise = event.hasPreciseScrollingDeltas
        let momentum = !event.momentumPhase.isEmpty
        let began = event.phase.contains(.began) || event.phase.contains(.mayBegin)
        // A mouse wheel has no gesture phases: each event is its own gesture.
        let phaseless = event.phase.isEmpty && event.momentumPhase.isEmpty
        if began || phaseless {
            scrollSideways = nil
        }
        if began {
            // Leftovers from the last gesture don't count, on either axis. (Not for a wheel:
            // a slow notch moves a fraction of a line, and the fractions must add up.)
            surface.scroll(0, precise, false, true, flags, position.x, position.y)
            surface.scrollSideways(0, precise, false, true, flags, position.x, position.y)
        }
        let dx = event.scrollingDeltaX
        let dy = event.scrollingDeltaY
        if scrollSideways == nil, dx != 0 || dy != 0 {
            // Sideways (also Shift+wheel on a mouse) only for a program tracking the mouse: the
            // terminal itself doesn't scroll sideways.
            scrollSideways = surface.mouseTracking() && abs(dx) > abs(dy)
        }
        if scrollSideways == true {
            surface.scrollSideways(dx, precise, momentum, false, flags, position.x, position.y)
        } else if dy != 0 {
            surface.scroll(dy, precise, momentum, false, flags, position.x, position.y)
            followScroll()
        }
    }

    /// While the left button drags with the pointer above or below the view, keeps scrolling
    /// that way (the selection follows); stops once the pointer is back inside.
    private func updateAutoscroll(_ event: NSEvent) {
        let position = pixelPosition(of: event)
        let height = Double(bounds.height * (window?.backingScaleFactor ?? 2))
        guard position.y < 0 || position.y > height else {
            stopAutoscroll()
            return
        }
        autoscrollPoint = (position.x, position.y, UInt64(event.modifierFlags.rawValue))
        guard autoscrollTimer == nil else { return }
        let timer = Timer(timeInterval: 0.05, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.autoscrollStep() }
        }
        RunLoop.main.add(timer, forMode: .common)
        autoscrollTimer = timer
        autoscrollStep()
    }

    private func autoscrollStep() {
        // The release may never arrive here (a menu or sheet took it): stop once the button is up.
        guard window != nil, NSEvent.pressedMouseButtons & 1 != 0, let point = autoscrollPoint else {
            stopAutoscroll()
            return
        }
        surface?.autoscroll(point.x, point.y, point.flags)
        followScroll()
    }

    private func stopAutoscroll() {
        autoscrollTimer?.invalidate()
        autoscrollTimer = nil
        autoscrollPoint = nil
    }

    private func middleMouse(_ event: NSEvent, action: UInt8) {
        if event.buttonNumber == 2 {
            mouse(event, action: action, button: 3)
        }
    }

    /// Sends a mouse event to Rust (`action` 0 press, 1 release, 2 motion; `button` 0 none,
    /// 1 left, 2 right, 3 middle), which reports it to the program if it tracks the mouse.
    private func mouse(_ event: NSEvent, action: UInt8, button: UInt8) {
        guard let surface else { return }
        if action == 0 {
            if window?.firstResponder !== self {
                window?.makeFirstResponder(self)
            }
            // A click ends any composition in progress (the preedit would stay stuck otherwise).
            cancelComposition()
        }
        let position = pixelPosition(of: event)
        surface.mouseEvent(
            action, button, UInt64(event.modifierFlags.rawValue), position.x, position.y)
        // Copy-on-select (`copy-on-select` in the config): whatever the left button selected
        // goes to the pasteboard on release.
        if action == 1, button == 1, configCopyOnSelect() {
            copySelection()
        }
    }

    /// The event's position in pixels from the view's top-left, as Rust measures.
    fileprivate func pixelPosition(of event: NSEvent) -> (x: Double, y: Double) {
        let point = convert(event.locationInWindow, from: nil)
        let scale = window?.backingScaleFactor ?? 2
        return (Double(point.x * scale), Double((bounds.height - point.y) * scale))
    }
}

// MARK: - Input methods

// AppKit calls the input-method protocol on the main thread only; `@preconcurrency` checks that
// at run time instead of at compile time (the SDK protocol predates Swift concurrency).
extension TerminalView: @preconcurrency NSTextInputClient {
    func insertText(_ string: Any, replacementRange: NSRange) {
        let text = Self.plainText(string)
        unmarkText()
        guard !text.isEmpty else { return }
        if keyText != nil {
            // During keyDown: sent (as a key event or committed text) once it returns.
            keyText?.append(text)
        } else {
            // Without a key: the emoji picker, dictation, a composition committed by a click.
            surface?.insertText(text)
        }
    }

    func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        markedText = Self.plainText(string)
        surface?.setPreedit(markedText)
    }

    func unmarkText() {
        guard !markedText.isEmpty else { return }
        markedText = ""
        surface?.setPreedit("")
    }

    /// Ends a composition without committing it: tells the input method too (it would otherwise
    /// keep composing into a view that no longer shows it).
    func cancelComposition() {
        guard hasMarkedText() else { return }
        inputContext?.discardMarkedText()
        unmarkText()
    }

    /// The insertion point: the end of the composition while composing, else the start (there's
    /// no document to select in).
    func selectedRange() -> NSRange {
        NSRange(location: (markedText as NSString).length, length: 0)
    }

    func markedRange() -> NSRange {
        markedText.isEmpty
            ? NSRange(location: NSNotFound, length: 0)
            : NSRange(location: 0, length: (markedText as NSString).length)
    }

    func hasMarkedText() -> Bool {
        !markedText.isEmpty
    }

    func attributedSubstring(
        forProposedRange range: NSRange, actualRange: NSRangePointer?
    ) -> NSAttributedString? {
        nil
    }

    func validAttributesForMarkedText() -> [NSAttributedString.Key] {
        []
    }

    /// Where the input method puts its candidate window: under the cursor's cell, in screen
    /// coordinates.
    func firstRect(forCharacterRange range: NSRange, actualRange: NSRangePointer?) -> NSRect {
        actualRange?.pointee = range
        guard let window else { return .zero }
        guard let surface else {
            // Not running: the view's bottom-left corner rather than the screen's.
            return window.convertToScreen(convert(NSRect(origin: .zero, size: .zero), to: nil))
        }
        let pixels = surface.cursorRect()
        let scale = window.backingScaleFactor
        // Rust measures in pixels from the top-left; the view's points start at the bottom-left.
        let width = pixels.width / scale
        let height = pixels.height / scale
        let local = NSRect(
            x: pixels.x / scale, y: bounds.height - pixels.y / scale - height,
            width: width, height: height)
        return window.convertToScreen(convert(local, to: nil))
    }

    func characterIndex(for point: NSPoint) -> Int {
        NSNotFound
    }

    private static func plainText(_ string: Any) -> String {
        (string as? NSAttributedString)?.string ?? (string as? String) ?? ""
    }
}

/// Every live terminal view, so they can all be stopped when the app quits (quitting exits the
/// process without tearing windows down).
@MainActor
final class TerminalViews {
    static let shared = TerminalViews()
    private let views = NSHashTable<TerminalView>.weakObjects()

    func add(_ view: TerminalView) {
        views.add(view)
    }

    /// Brings the terminal a notification was about to the front, if it's still there.
    func reveal(_ id: UUID) {
        guard let view = views.allObjects.first(where: { $0.notificationID == id }),
            let controller = view.window?.windowController as? TerminalWindowController
        else { return }
        controller.reveal(view)
    }

    /// Applies the reloaded config to every terminal.
    func applyConfig() {
        for view in views.allObjects {
            view.applyConfig()
        }
    }

    /// Stops every terminal: render threads first, then shells, which get SIGHUP.
    func stopAll() {
        for view in views.allObjects {
            view.end()
        }
    }
}
