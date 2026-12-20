import SwiftUI

/// The M0 window: the app name and the versions the Rust core reports.
struct ContentView: View {
    // Both calls go through the UniFFI bridge into Rust (crates/conch-ffi).
    private let conch = conchVersion()
    private let libghostty = libghosttyVtVersion()

    var body: some View {
        VStack(spacing: 8) {
            Text("Conch")
                .font(.largeTitle.bold())
            Text("core \(conch)")
                .foregroundStyle(.secondary)
            Text("libghostty-vt \(libghostty)")
                .font(.title3.monospaced())
        }
        .padding(40)
        .frame(minWidth: 420, minHeight: 240)
    }
}

#Preview {
    ContentView()
}
