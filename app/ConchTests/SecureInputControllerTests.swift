import Foundation
import Testing

// SecureInput.swift is compiled into this test bundle (no host app needed).

/// Counts the system calls instead of making them.
@MainActor
final class FakeSecureEventInput: SecureEventInput {
    var enables = 0
    var disables = 0
    /// Enables not yet matched by a Disable; the system requires them to pair up exactly.
    var held: Int { enables - disables }
    func enable() { enables += 1 }
    func disable() { disables += 1 }
}

@MainActor
@Suite("Secure Keyboard Entry")
final class SecureInputControllerTests {
    let system = FakeSecureEventInput()
    let defaults: UserDefaults
    let suiteName = "conch-tests-\(UUID().uuidString)"

    init() throws {
        defaults = try #require(UserDefaults(suiteName: suiteName))
    }

    deinit {
        // Each test gets its own settings; nothing is left behind.
        UserDefaults().removePersistentDomain(forName: suiteName)
    }

    @Test func offByDefaultAndNothingEnabled() {
        let controller = SecureInputController(system: system, defaults: defaults)
        controller.appDidBecomeActive()
        #expect(!controller.isOn)
        #expect(system.enables == 0)
    }

    @Test func turningOnEnablesOnlyWhileTheAppIsActive() {
        let controller = SecureInputController(system: system, defaults: defaults)
        controller.toggle()
        #expect(controller.isOn)
        #expect(system.held == 0, "not active yet")
        controller.appDidBecomeActive()
        #expect(system.held == 1)
        controller.appDidResignActive()
        #expect(system.held == 0, "other apps get normal input")
        controller.appDidBecomeActive()
        #expect(system.held == 1)
    }

    @Test func callsAlwaysPairUp() {
        let controller = SecureInputController(system: system, defaults: defaults)
        controller.appDidBecomeActive()
        controller.appDidBecomeActive()
        controller.toggle()
        controller.appDidBecomeActive()
        #expect(system.held == 1, "a repeated activation doesn't enable twice")
        controller.toggle()
        controller.appDidResignActive()
        controller.appDidResignActive()
        #expect(system.held == 0)
        #expect(system.enables == system.disables)
    }

    @Test func theSettingIsRemembered() {
        SecureInputController(system: system, defaults: defaults).toggle()
        let next = SecureInputController(system: FakeSecureEventInput(), defaults: defaults)
        #expect(next.isOn)
    }

    @Test func quittingReleasesIt() {
        let controller = SecureInputController(system: system, defaults: defaults)
        controller.toggle()
        controller.appDidBecomeActive()
        controller.shutdown()
        #expect(system.held == 0)
        controller.shutdown()
        #expect(system.held == 0, "shutting down twice doesn't disable twice")
    }
}
