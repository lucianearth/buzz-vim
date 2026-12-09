import Foundation
import UserNotifications

/// A hurting-ask alert arrived: post its delivery receipt (the push's
/// `push_id`) for aei's ask-push, which counts alerts with none. The alert
/// itself shows as sent.
final class NotificationService: UNNotificationServiceExtension {
    private var handler: ((UNNotificationContent) -> Void)?
    private var content: UNNotificationContent?
    private let lock = NSLock()

    override func didReceive(_ request: UNNotificationRequest,
                             withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void) {
        handler = contentHandler
        content = request.content
        guard let pushId = request.content.userInfo["push_id"] as? String else { return finish() }
        Task {
            try? await Link.post(["type": "receipt", "push_id": pushId, "at": Int(Date().timeIntervalSince1970)])
            finish()
        }
    }

    override func serviceExtensionTimeWillExpire() {
        finish()
    }

    /// Hand the content back once, whichever comes first.
    private func finish() {
        lock.lock()
        let h = handler
        handler = nil
        lock.unlock()
        if let content { h?(content) }
    }
}
