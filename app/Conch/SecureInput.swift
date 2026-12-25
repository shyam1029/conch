import Carbon
import Foundation
import Observation

/// The system's secure input switch: while it's on, other apps can't read keystrokes (event taps,
/// key loggers). Behind a protocol so tests can count the calls.
@MainActor
protocol SecureEventInput: AnyObject {
    func enable()
    func disable()
}

/// The real switch (`EnableSecureEventInput` / `DisableSecureEventInput`).
@MainActor
final class SystemSecureEventInput: SecureEventInput {
    func enable() { EnableSecureEventInput() }
    func disable() { DisableSecureEventInput() }
}

/// Secure Keyboard Entry, as in Terminal.app: a remembered setting that turns the system's secure
/// input on while Conch is the active app, so password prompts typed here can't be read by other
/// apps. The system counts Enable and Disable calls and stays on until they pair up, so this
/// keeps track of whether it holds one and never calls either twice.
///
/// It doesn't stop the input method in use (which sees every keystroke by design).
@MainActor
@Observable
final class SecureInputController {
    static let defaultsKey = "SecureKeyboardEntry"

    /// The setting (remembered across launches).
    private(set) var isOn: Bool
    @ObservationIgnored private let system: SecureEventInput
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private var appActive = false
    /// Whether this controller has an Enable that hasn't been matched by a Disable yet.
    @ObservationIgnored private var holding = false

    init(system: SecureEventInput = SystemSecureEventInput(), defaults: UserDefaults = .standard) {
        self.system = system
        self.defaults = defaults
        isOn = defaults.bool(forKey: Self.defaultsKey)
    }

    /// The menu item: turns the setting on or off and remembers it.
    func toggle() {
        isOn.toggle()
        defaults.set(isOn, forKey: Self.defaultsKey)
        update()
    }

    func appDidBecomeActive() {
        appActive = true
        update()
    }

    func appDidResignActive() {
        appActive = false
        update()
    }

    /// Releases the system switch (on quit).
    func shutdown() {
        appActive = false
        update()
    }

    private func update() {
        let wanted = isOn && appActive
        if wanted, !holding {
            system.enable()
            holding = true
        } else if !wanted, holding {
            system.disable()
            holding = false
        }
    }
}
