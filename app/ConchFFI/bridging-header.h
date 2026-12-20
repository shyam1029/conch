// Bridging header for the Conch app target (build setting SWIFT_OBJC_BRIDGING_HEADER).
//
// Makes the C declarations that swift-bridge generates for crates/conch-ffi visible to the app's
// Swift code. The included headers are generated: run scripts/gen-swift-bindings.sh to update them.
#include "SwiftBridgeCore.h"
#include "conch-ffi.h"
