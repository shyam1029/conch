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
        return layer
    }

    /// Keyboard input arrives in M1 T10; accepting first responder already lets the window's
    /// focus be tracked properly.
    override var acceptsFirstResponder: Bool { true }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil {
            start()
        } else {
            stop()
        }
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        sendSize()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        sendSize()
    }

    // MARK: - Surface lifecycle

    private func start() {
        guard surface == nil, let window, let metalLayer = layer as? CAMetalLayer else { return }
        metalLayer.contentsScale = window.backingScaleFactor
        let size = pixelSize()
        // The layer's address, for Rust to take its own reference to it (see
        // `TerminalSurface::from_layer_pointer`).
        let pointer = UInt(bitPattern: Unmanaged.passUnretained(metalLayer).toOpaque())
        let surface = TerminalSurface(pointer, size.width, size.height, size.scale)
        if let error = surface.startError() {
            log("Conch: the terminal couldn't start: \(error.toString())")
            return
        }
        self.surface = surface
        surface.setFocused(window.isKeyWindow)
        surface.setVisible(window.occlusionState.contains(.visible))
        observe(window)
        let timer = Timer(timeInterval: 0.1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.poll() }
        }
        RunLoop.main.add(timer, forMode: .common)
        pollTimer = timer
    }

    /// Releases the surface (stopping the render thread, then the shell) and everything watching
    /// the window.
    private func stop() {
        pollTimer?.invalidate()
        pollTimer = nil
        for observer in observers {
            NotificationCenter.default.removeObserver(observer)
        }
        observers = []
        surface = nil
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
        watch(NSWindow.didBecomeKeyNotification) { $0.surface?.setFocused(true) }
        watch(NSWindow.didResignKeyNotification) { $0.surface?.setFocused(false) }
        watch(NSWindow.didChangeOcclusionStateNotification) { view in
            let visible = view.window?.occlusionState.contains(.visible) ?? false
            view.surface?.setVisible(visible)
        }
    }

    // MARK: - Forwarding

    private func pixelSize() -> (width: UInt32, height: UInt32, scale: Double) {
        let scale = window?.backingScaleFactor ?? 2
        let pixels = convertToBacking(bounds).size
        let width = UInt32(clamping: Int(max(1, pixels.width.rounded())))
        let height = UInt32(clamping: Int(max(1, pixels.height.rounded())))
        return (width, height, Double(scale))
    }

    private func sendSize() {
        guard let surface, let window, let metalLayer = layer as? CAMetalLayer else { return }
        // Allowed from the main thread: it doesn't change drawables (the render thread sets
        // the drawable size from the size sent here).
        metalLayer.contentsScale = window.backingScaleFactor
        let size = pixelSize()
        surface.resize(size.width, size.height, size.scale)
    }

    private func poll() {
        guard let surface else { return }
        if !reportedFirstFrame, surface.framesPresented() > 0 {
            reportedFirstFrame = true
            // Checked by scripts/smoke-test-app.sh.
            log("Conch: first frame presented (\(surface.columns())x\(surface.rows()))")
        }
        if !surface.isRendering() {
            log("Conch: the renderer stopped unexpectedly")
        }
        if let code = surface.pollExitCode() {
            stop()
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
        return view
    }

    func updateNSView(_ nsView: TerminalView, context: Context) {}
}
