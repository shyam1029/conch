import Foundation
import SwiftUI

/// The app's entry point.
///
/// M0: a single window showing versions reported by the Rust core, proving the Swift ↔ Rust
/// bridge (swift-bridge, ADR-0007) works end to end. The terminal view arrives in M1.
@main
struct ConchApp: App {
    init() {
        // Written to stdout on launch, so the bridge can be checked from the command line
        // (scripts/smoke-test-app.sh). FileHandle writes are unbuffered, so the line appears
        // even if the app is stopped right after.
        let conch = conchVersion().toString()
        let libghostty = libghosttyVtVersion().toString()
        let line = "Conch \(conch) (libghostty-vt \(libghostty))\n"
        FileHandle.standardOutput.write(Data(line.utf8))
    }

    var body: some Scene {
        WindowGroup("Conch") {
            ContentView()
        }
    }
}
