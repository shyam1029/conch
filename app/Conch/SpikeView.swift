// SPIKE S2/S3 (M1 T0): Swift view hands its CAMetalLayer to Rust; a Rust thread presents frames.
// Throwaway, on spike/m1-render-spikes only; never merged.
import AppKit
import QuartzCore
import SwiftUI

final class SpikeMetalView: NSView {
    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override func makeBackingLayer() -> CALayer { CAMetalLayer() }

    var metalLayer: CAMetalLayer { layer as! CAMetalLayer }
}

struct SpikeViewRepresentable: NSViewRepresentable {
    func makeNSView(context: Context) -> SpikeMetalView {
        let view = SpikeMetalView(frame: NSRect(x: 0, y: 0, width: 480, height: 300))
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { SpikeRun.start(view: view) }
        return view
    }

    func updateNSView(_ nsView: SpikeMetalView, context: Context) {}
}

/// Explicitly claims thread safety for a value Swift can't check (here: a Rust object whose Rust
/// side is thread-safe).
final class UncheckedSendable<T>: @unchecked Sendable {
    let value: T
    init(_ value: T) { self.value = value }
}

@MainActor
enum SpikeRun {
    static var surface: SpikeSurface?

    static func log(_ s: String) {
        FileHandle.standardOutput.write(Data(("spike: " + s + "\n").utf8))
    }

    static func start(view: SpikeMetalView) {
        let layer = view.metalLayer
        let scale = view.window?.backingScaleFactor ?? 2
        layer.contentsScale = scale
        let ptr = UInt(bitPattern: Unmanaged.passUnretained(layer).toOpaque())
        surface = SpikeSurface(ptr, UInt32(view.bounds.width * scale), UInt32(view.bounds.height * scale))
        log("surface created; main thread = \(Thread.isMainThread)")

        // S2: use the Rust object from a background task (Swift 6 concurrency check). A plain
        // capture is rejected by Swift 6 (the generated class isn't Sendable), so it goes through
        // an explicit @unchecked Sendable box; Rust guarantees thread safety (atomics + Mutex).
        let box = UncheckedSendable(surface!)
        Task.detached {
            try? await Task.sleep(for: .milliseconds(700))
            let n = box.value.frames_drawn()
            await MainActor.run { log("background task read frames_drawn = \(n)") }
        }

        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
            log("frames drawn after ~1 s of rendering: \(surface?.frames_drawn() ?? 0)")
            while let e = surface?.poll_event() { log("event: \(e.toString())") }
            surface = nil // last reference: Swift deinit -> Rust Drop (prints a line)
            log("released the Swift reference")
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { exit(0) }
        }
    }
}
