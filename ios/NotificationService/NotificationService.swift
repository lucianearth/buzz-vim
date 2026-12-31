import Foundation
import UserNotifications

/// Two senders push to this app's one APNs token:
/// - Buzz's push gateway: a content-free "Reconnect to your relay now".
///   This fetches the newest event the lease would have woken us for and
///   says it the way tab 0 does (`push_note`), falling back to a plain line
///   when that can't be found in time.
/// - aei's ask-push: a hurting ask's Time Sensitive alert, already written
///   (title, body, category ASK), carrying the ask's id in `ask` and its
///   `push_id`. It shows as sent; this only posts the delivery receipt that
///   ask-push counts alerts by.
/// An `ask` key is what tells them apart: the gateway's wakes carry none.
/// Its waiting asks' alerts are not `mutable-content`: they never come here.
final class NotificationService: UNNotificationServiceExtension {
    private let lock = NSLock()
    private var handler: ((UNNotificationContent) -> Void)?
    private var content = UNMutableNotificationContent()

    override func didReceive(_ request: UNNotificationRequest,
                             withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void) {
        handler = contentHandler
        content = (request.content.mutableCopy() as? UNMutableNotificationContent) ?? UNMutableNotificationContent()
        // The same test as the app's (`Alerts.ask`): an event id in `ask`.
        if let ask = request.content.userInfo["ask"] as? String, AlertLink.isEventId(ask) {
            return askAlert(request.content.userInfo)
        }
        content.title = "Buzz Vim"
        content.body = "Something new needs you"
        content.sound = .default
        guard let secret = Keychain.read(), let relay = Keychain.read(account: "relay"),
              let subs = PushState.load().leased else {
            finish()
            return
        }
        Task {
            let note = await pushNote(relayUrl: relay, secret: secret, subscriptions: subs)
            let fresh: Bool = lock.withLock {
                // Too late: the fallback has gone out already.
                guard handler != nil else { return false }
                content.title = note.title
                content.body = note.body
                if let link = note.link { content.userInfo["link"] = link }
                return true
            }
            guard fresh else { return }
            finish()
        }
    }

    /// ask-push's alert: shown as sent, after its receipt is posted (or
    /// the time runs out). A push_id is a uuid; anything else gets no post.
    private func askAlert(_ info: [AnyHashable: Any]) {
        guard let pushId = info["push_id"] as? String, UUID(uuidString: pushId) != nil else { return finish() }
        Task {
            do {
                try await AlertLink.post(["type": "receipt", "push_id": pushId, "at": Int(Date().timeIntervalSince1970)])
            } catch {
                NSLog("buzz-vim alerts: receipt %@ failed: %@", pushId, "\(error)")
            }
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
        h?(content)
    }
}
