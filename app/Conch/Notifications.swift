import AppKit
import UserNotifications

/// Posts macOS notifications about terminals and, when one is clicked, brings its terminal to
/// the front.
final class TerminalNotifications: NSObject, UNUserNotificationCenterDelegate, Sendable {
    static let shared = TerminalNotifications()

    /// The `userInfo` key holding the terminal's `notificationID`.
    private static let terminalKey = "terminal"

    /// Takes clicks on notifications (including the one that launched the app). It doesn't ask
    /// for permission.
    func start() {
        UNUserNotificationCenter.current().delegate = self
    }

    /// Posts a notification about the terminal `id`, replacing any with the same `identifier`.
    /// Permission is asked for the first time
    /// there's one to show; without it, nothing happens.
    static func post(title: String, body: String, terminal id: UUID, identifier: String) {
        Task.detached {
            let center = UNUserNotificationCenter.current()
            guard (try? await center.requestAuthorization(options: [.alert])) == true else { return }
            let content = UNMutableNotificationContent()
            content.title = title
            content.body = body
            content.userInfo = [terminalKey: id.uuidString]
            try? await center.add(
                UNNotificationRequest(identifier: identifier, content: content, trigger: nil))
        }
    }

    /// Shown even while Conch is in front: only terminals out of sight post any.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .list])
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let info = response.notification.request.content.userInfo
        if response.actionIdentifier == UNNotificationDefaultActionIdentifier,
            let id = (info[Self.terminalKey] as? String).flatMap(UUID.init(uuidString:))
        {
            Task { @MainActor in TerminalViews.shared.reveal(id) }
        }
        completionHandler()
    }
}
