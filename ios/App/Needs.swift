import SwiftUI
import UserNotifications

/// The notification center's delegate for ask-push's ASK alerts
/// (Alerts.swift): a tap opens the ask's source thread; any other tap (a
/// push) opens its link. The
/// watcher's state no longer notifies locally: a channel waits on him
/// through an ask, and ask-push pushes those.
final class Notifier: NSObject, UNUserNotificationCenterDelegate {
    /// One for the app: the delegate is set at launch (`Alerts.launch`),
    /// before any login, so an action on the alert that launched the app
    /// lands here.
    static let shared = Notifier()
    weak var model: Model?

    func authorize() {
        let c = UNUserNotificationCenter.current()
        c.delegate = self
        c.requestAuthorization(options: [.alert, .sound]) { _, _ in }
    }

    /// Quiet while the app is open (lucian, 2026-10-21): no banner, no sound;
    /// it lands in Notification Center, and the tab's 🚩 and the bell show it.
    /// A hurting ask's alert still shows: prod is hurting.
    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification,
                                withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void) {
        let ask = Alerts.ask(notification.request.content.userInfo) != nil
        completionHandler(ask ? [.banner, .sound, .list] : [.list])
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                withCompletionHandler completionHandler: @escaping () -> Void) {
        let info = response.notification.request.content.userInfo
        let ask = Alerts.ask(info)
        DispatchQueue.main.async {
            guard let m = self.model, let c = m.client else { return completionHandler() }
            if let link = ask.map({ Alerts.link($0, client: c) }) ?? info["link"] as? String,
               let f = c.follow(url: link) {
                m.follow(f)
            }
            completionHandler()
        }
    }
}
