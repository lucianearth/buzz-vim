import ActivityKit
import Foundation
import UIKit
import UserNotifications

/// The alert half of Buzz Vim (checklist d2b68f40, folded in from the
/// separate Buzz Alerts app). aei's host/ask-push.py on infra-box pushes
/// to this app with its own APNs key (APNS_TOPIC = this bundle id):
/// - a Live Activity of the open asks (AlertsWidget), started by
///   push-to-start and updated with its own push token;
/// - Time Sensitive alerts for hurting asks, category ASK, carrying `ask`,
///   `actions` and `push_id` (NotificationService posts the receipt; the
///   gateway's content-free wakes carry none of these).
/// The open asks themselves are tab 0's ask rows (core needs.rs).
enum Alerts {
    /// At launch, before `didFinishLaunching` returns, so an action tapped
    /// on a notification that launched the app reaches `Notifier`.
    static func launch() {
        let center = UNUserNotificationCenter.current()
        center.delegate = Notifier.shared
        // The ASK alert's buttons. The push carries the ask's own
        // {action: emoji} (`actions`); go and decline are the actions asks
        // declare. They sign as lucian, so only from an unlocked phone.
        center.setNotificationCategories([UNNotificationCategory(
            identifier: "ASK",
            actions: [
                UNNotificationAction(identifier: "go", title: "👍 Go", options: [.authenticationRequired]),
                UNNotificationAction(identifier: "decline", title: "👎 Decline",
                                     options: [.authenticationRequired, .destructive]),
                UNNotificationAction(identifier: "open", title: "Open", options: [.foreground]),
            ],
            intentIdentifiers: [])])
        Task { @MainActor in Tokens.shared.start() }
        #if targetEnvironment(simulator)
        AlertsDemo.runIfAsked()
        #endif
    }

    /// The ask an alert carries, if it is one of ask-push's (not the
    /// gateway's, not a local one): its id and declared {action: emoji}.
    static func ask(_ info: [AnyHashable: Any]) -> (id: String, actions: [String: String])? {
        guard let id = info["ask"] as? String, AlertLink.isEventId(id) else { return nil }
        return (id, info["actions"] as? [String: String] ?? [:])
    }

    /// The ask's note in #control (core control::DEFAULT_CHANNEL), where
    /// Buzz Vim opens it.
    static func link(_ ask: String) -> String {
        "buzz://message?channel=ee7289a1-e875-43fd-9fdb-42aa5451be05&id=\(ask)"
    }

    /// A go/decline tapped on an ASK alert: the declared emoji as lucian's
    /// reaction. iOS asked for the unlock first (`.authenticationRequired`).
    static func answer(_ ask: (id: String, actions: [String: String]), action: String) async {
        guard let emoji = ask.actions[action], !emoji.isEmpty, emoji.count <= 16 else { return }
        do {
            try await Answer.send(ask: ask.id, emoji: emoji)
        } catch {
            NSLog("buzz-vim alerts: answer %@ on %@ failed: %@", action, ask.id, "\(error)")
        }
    }
}

/// Reports the tokens ask-push needs (device, push-to-start, the live
/// activity's) in the app channel, whenever any of them changes. One post at
/// a time, at least a second apart, so the newest message (the sender keeps
/// only that one, by its created_at in seconds) is always the latest state.
@MainActor
final class Tokens {
    static let shared = Tokens()
    private var device: String?
    private var pushToStart: String?
    private var activity: [String: Any]?
    private var watched = Set<String>()
    private var posting = false
    private var dirty = false
    private let sentKey = "tokens.sent"

    func start() {
        // Start from what was last posted, so a launch never posts a partial set.
        if let data = UserDefaults.standard.string(forKey: sentKey)?.data(using: .utf8),
           let o = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            device = o["device"] as? String
            pushToStart = o["push_to_start"] as? String
            activity = o["activity"] as? [String: Any]
        }
        Task {
            for await data in Activity<AskAttributes>.pushToStartTokenUpdates {
                pushToStart = AlertLink.hex(data)
                report()
            }
        }
        Task {
            let live = Activity<AskAttributes>.activities
            // Ended or dismissed while the app was not running: say so.
            if let id = activity?["id"] as? String, !live.contains(where: { $0.id == id }) {
                activity = nil
                report()
            }
            for a in live { watch(a) }
            for await a in Activity<AskAttributes>.activityUpdates { watch(a) }
        }
    }

    /// The APNs device token (AppDelegate): the same token Push enrolls with
    /// Buzz's gateway; both senders push to it.
    func set(device: Data) {
        self.device = AlertLink.hex(device)
        report()
    }

    private func watch(_ a: Activity<AskAttributes>) {
        guard watched.insert(a.id).inserted else { return }
        // First seen (push-to-start wakes the app for it): the sender restarts an activity at 7.5 h from its own
        // start time or this, whichever is earlier.
        let started = Int(Date().timeIntervalSince1970)
        Task {
            for await data in a.pushTokenUpdates {
                let first = (activity?["id"] as? String == a.id ? activity?["started_at"] as? Int : nil) ?? started
                activity = ["id": a.id, "token": AlertLink.hex(data), "started_at": first]
                report()
            }
        }
        Task {
            for await state in a.activityStateUpdates where state == .ended || state == .dismissed {
                if activity?["id"] as? String == a.id {
                    activity = nil
                    report()
                }
            }
        }
    }

    private func snapshot() -> (object: [String: Any], key: String) {
        var o: [String: Any] = ["type": "tokens", "activity": activity.map { $0 as Any } ?? NSNull()]
        if let device { o["device"] = device }
        if let pushToStart { o["push_to_start"] = pushToStart }
        let key = String(decoding: (try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys])) ?? Data(),
                         as: UTF8.self)
        return (o, key)
    }

    /// Post the tokens when they differ from the last ones posted; a change
    /// during a post is posted after it.
    private func report() {
        guard !posting else { dirty = true; return }
        posting = true
        Task {
            repeat {
                dirty = false
                try? await Task.sleep(for: .seconds(1.1))   // gather the burst at launch; one post per second
                let (o, key) = snapshot()
                if key != UserDefaults.standard.string(forKey: sentKey), (try? await AlertLink.post(o)) != nil {
                    UserDefaults.standard.set(key, forKey: sentKey)
                }
            } while dirty
            posting = false
        }
    }
}
