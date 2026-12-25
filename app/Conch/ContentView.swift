import SwiftUI

/// The window's content: one terminal filling it.
struct ContentView: View {
    var body: some View {
        TerminalViewRepresentable()
            .frame(minWidth: 320, minHeight: 160)
    }
}
