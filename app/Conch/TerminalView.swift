import AppKit
import QuartzCore
import SwiftUI

/// A view showing one terminal running the user's login shell.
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

    private var surface: TerminalSurface?
    private var pollTimer: Timer?
    private var observers: [NSObjectProtocol] = []
    private var reportedFirstFrame = false
    private var reportedRendererStopped = false
    /// Starting failed once; don't try again on every resize.
    private var startFailed = false
    /// This view's terminal is finished (its shell exited, its window closed, or SwiftUI removed
    /// the view): never start another one, even if a late resize arrives.
    private var ended = false
    /// The visibility last sent (the render thread starts out assuming visible).
    private var lastVisible = true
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

    /// Keyboard input arrives in M1 T10; accepting first responder already lets the window's
    /// focus be tracked properly.
    override var acceptsFirstResponder: Bool { true }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        // Moving to another window (or out of one) ends this terminal; a new one starts in the
        // new window. (Views don't move between windows in M1.)
        stop()
        if window != nil {
            // A new window is the one case that starts a fresh terminal.
            ended = false
            start()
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
        let surface = TerminalSurface(pointer, size.width, size.height, size.scale)
        if let error = surface.startError() {
            startFailed = true
            report(startError: error.toString(), in: window)
            return
        }
        self.surface = surface
        lastSize = size
        reportedFirstFrame = false
        reportedRendererStopped = false
        surface.setFocused(window.isKeyWindow)
        // Visibility isn't sent now: a window that's still being shown reports itself occluded,
        // and the notification that it became visible may already have been posted. The render
        // thread assumes visible; `poll()` and occlusion notifications keep it up to date.
        lastVisible = true
        observe(window)
        let timer = Timer(timeInterval: 0.1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.poll() }
        }
        timer.tolerance = 0.05
        // `.common`: keeps polling during live resize and menu tracking.
        RunLoop.main.add(timer, forMode: .common)
        pollTimer = timer
    }

    /// Releases the surface (stopping the render thread, then the shell) and everything watching
    /// the window. Safe to call more than once. Blocks until the render thread has stopped,
    /// which is quick (at most the frame being drawn).
    func stop() {
        pollTimer?.invalidate()
        pollTimer = nil
        for observer in observers {
            NotificationCenter.default.removeObserver(observer)
        }
        observers = []
        surface = nil
        lastSize = nil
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
        alert.beginSheetModal(for: window) { [weak window] _ in
            window?.close()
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
        // A window closed with its close button isn't always removed from the view hierarchy
        // right away (SwiftUI may keep it): stop the shell when it closes.
        watch(NSWindow.willCloseNotification) { $0.end() }
        watch(NSWindow.didBecomeKeyNotification) { $0.surface?.setFocused(true) }
        watch(NSWindow.didResignKeyNotification) { $0.surface?.setFocused(false) }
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
        if let code = surface?.pollExitCode() {
            end()
            onExit?(code)
        }
    }

    private func log(_ line: String) {
        FileHandle.standardOutput.write(Data((line + "\n").utf8))
    }
}

/// `TerminalView` in SwiftUI. Closes its window when the shell exits.
struct TerminalViewRepresentable: NSViewRepresentable {
    func makeNSView(context: Context) -> TerminalView {
        let view = TerminalView(frame: .zero)
        view.onExit = { [weak view] _ in
            view?.window?.close()
        }
        TerminalViews.shared.add(view)
        return view
    }

    func updateNSView(_ nsView: TerminalView, context: Context) {}

    static func dismantleNSView(_ nsView: TerminalView, coordinator: ()) {
        nsView.onExit = nil
        nsView.end()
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

    /// Stops every terminal: render threads first, then shells, which get SIGHUP.
    func stopAll() {
        for view in views.allObjects {
            view.end()
        }
    }
}
