import SwiftUI

/// The M0 window: the app name and the versions the Rust core reports.
struct ContentView: View {
    // Both calls go through swift-bridge into Rust (crates/conch-ffi). They return a `RustString`
    // (a string owned by Rust); `toString()` copies it into a Swift `String`.
    private let conch = conchVersion().toString()
    private let libghostty = libghosttyVtVersion().toString()

    // SPIKE S2/S3: the window shows the Metal spike view instead (spike branch only).
    var body: some View {
        SpikeViewRepresentable()
            .frame(minWidth: 480, minHeight: 300)
    }
}

#Preview {
    ContentView()
}
