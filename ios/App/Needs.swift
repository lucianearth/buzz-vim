import SwiftUI
import UserNotifications

/// The notification center's delegate for ask-push's ASK alerts
/// (Alerts.swift): a tap opens the Control tab, where the open asks are
/// (lucian 5a32d06c); any other tap (a push) opens its link. The
/// watcher's state no longer notifies locally: a channel waits on him
/// through an ask, and ask-push pushes those.
final class Notifier: NSObject, UNUserNotificationCenterDelegate {
    /// One for the app: the delegate is set at launch (`Alerts.launch`),
    /// before any login, so an action on the alert that launched the app
    /// lands here.
    static let shared = Notifier()
    weak var model: Model?

    /// Asked at every login, so a phone that allowed alerts and sounds
    /// (build 68 and before) is asked for the badge too.
    func authorize() {
        let c = UNUserNotificationCenter.current()
        c.delegate = self
        c.requestAuthorization(options: [.alert, .sound, .badge]) { _, _ in
            // A count set before the answer didn't take.
            DispatchQueue.main.async { self.model?.resetBadge() }
        }
    }

    /// Quiet while the app is open (lucian, 2026-10-21): no banner, no sound;
    /// it lands in Notification Center, and the tab's 🚩 and the bell show it.
    /// A hurting ask's alert still shows: prod is hurting. A waiting ask's
    /// says so in `level`. A pushed badge counts only while the app has no
    /// count of its own (Model.setBadge); a push of the badge alone lists nothing.
    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification,
                                withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void) {
        let content = notification.request.content
        let info = content.userInfo
        let hurting = Alerts.ask(info) != nil && info["level"] as? String != "waiting"
        let badgeOnly = content.title.isEmpty && content.body.isEmpty
        let show: UNNotificationPresentationOptions = badgeOnly ? [] : hurting ? [.banner, .sound, .list] : [.list]
        DispatchQueue.main.async {
            guard let m = self.model, let c = m.client, c.openRequestCount() == nil else {
                return completionHandler(show)
            }
            m.resetBadge()
            completionHandler(show.union(.badge))
        }
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                withCompletionHandler completionHandler: @escaping () -> Void) {
        let info = response.notification.request.content.userInfo
        let ask = Alerts.ask(info) != nil
        DispatchQueue.main.async {
            if ask {
                // Before any login too: the saved tab is where Home opens.
                if let m = self.model {
                    m.openControl()
                } else {
                    UserDefaults.standard.set(Control.id, forKey: "active")
                }
                return completionHandler()
            }
            guard let m = self.model, let c = m.client else { return completionHandler() }
            if let link = info["link"] as? String, let f = c.follow(url: link) {
                m.follow(f)
            }
            completionHandler()
        }
    }
}
