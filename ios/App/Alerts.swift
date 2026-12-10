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
///
/// Keeps exactly one Live Activity: when a second one appears (a push-to-start
/// while one was live, or strays left from before), the older ones are ended
/// at once and the newest is the one reported. Each post runs as a background
/// task: a push-to-start wakes the app only briefly, and a post suspended
/// half-way blocked every later report until the app was next opened
/// (build 54: ask-push heard of no activity for two hours and started four).
@MainActor
final class Tokens {
    static let shared = Tokens()
    private var device: String?
    private var pushToStart: String?
    private var activity: [String: Any]?
    /// Activity id -> its push token, for the activities seen live.
    private var tokens: [String: String] = [:]
    /// Activity id -> when this app first saw it (unix seconds), kept across
    /// launches: the newest is the one kept, and its time is `started_at`.
    private var seen: [String: Double] = [:]
    private var watched = Set<String>()
    private var posting = false
    private var dirty = false
    private var background = UIBackgroundTaskIdentifier.invalid
    private let sentKey = "tokens.sent"
    private let seenKey = "tokens.seen"

    func start() {
        // Start from what was last posted, so a launch never posts a partial set.
        if let data = UserDefaults.standard.string(forKey: sentKey)?.data(using: .utf8),
           let o = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            device = o["device"] as? String
            pushToStart = o["push_to_start"] as? String
            activity = o["activity"] as? [String: Any]
        }
        seen = UserDefaults.standard.dictionary(forKey: seenKey) as? [String: Double] ?? [:]
        Task {
            for await data in Activity<AskAttributes>.pushToStartTokenUpdates {
                pushToStart = AlertLink.hex(data)
                report()
            }
        }
        Task {
            // Strays from before this launch go first; then the one kept is
            // reported (or none: ended or dismissed while the app was not running).
            await keepOne()
            refresh()
            for a in Activity<AskAttributes>.activities { watch(a) }
            for await a in Activity<AskAttributes>.activityUpdates {
                watch(a)
                await keepOne()
                refresh()
            }
        }
    }

    /// The APNs device token (AppDelegate): the same token Push enrolls with
    /// Buzz's gateway; both senders push to it.
    func set(device: Data) {
        self.device = AlertLink.hex(device)
        report()
    }

    nonisolated private static func live(_ a: Activity<AskAttributes>) -> Bool {
        a.activityState == .active || a.activityState == .stale
    }

    /// First sight of each live activity, saved; ids no longer live are dropped.
    private func note(_ live: [Activity<AskAttributes>]) {
        let now = Date().timeIntervalSince1970
        var next: [String: Double] = [:]
        for a in live { next[a.id] = seen[a.id] ?? now }
        if next != seen {
            seen = next
            UserDefaults.standard.set(seen, forKey: seenKey)
        }
    }

    /// The newest live activity: latest first sight; on a tie (strays
    /// from before `tokens.seen` existed) the one last reported, then the
    /// later one in `activities`.
    private func newest(_ live: [Activity<AskAttributes>]) -> Activity<AskAttributes>? {
        let reported = activity?["id"] as? String
        let rank = { (i: Int, a: Activity<AskAttributes>) in (self.seen[a.id] ?? 0, a.id == reported ? 1 : 0, i) }
        return live.enumerated().max { rank($0.offset, $0.element) < rank($1.offset, $1.element) }?.element
    }

    /// End every live activity but the newest.
    private func keepOne() async {
        let live = Activity<AskAttributes>.activities.filter(Self.live)
        note(live)
        guard live.count > 1, let keep = newest(live) else {
            NSLog("buzz-vim alerts: %d live activity(ies)", live.count)
            return
        }
        for a in live where a.id != keep.id {
            NSLog("buzz-vim alerts: ending stray activity %@ (keeping %@)", a.id, keep.id)
            tokens[a.id] = nil
            await a.end(nil, dismissalPolicy: .immediate)
        }
        note([keep])
        NSLog("buzz-vim alerts: 1 live activity (%@) after ending %d", keep.id, live.count - 1)
    }

    private func watch(_ a: Activity<AskAttributes>) {
        guard watched.insert(a.id).inserted else { return }
        Task {
            for await data in a.pushTokenUpdates {
                tokens[a.id] = AlertLink.hex(data)
                refresh()
            }
        }
        Task {
            for await state in a.activityStateUpdates where state == .ended || state == .dismissed {
                tokens[a.id] = nil
                note(Activity<AskAttributes>.activities.filter(Self.live))
                refresh()
            }
        }
    }

    /// Report the newest live activity (the one keepOne keeps), never an
    /// older one. The sender restarts an activity at 7.5 h from its own
    /// start time or `started_at` (this app's first sight of it), whichever
    /// is earlier.
    private func refresh() {
        let keep = newest(Activity<AskAttributes>.activities.filter(Self.live))
        if let a = keep, let token = tokens[a.id] {
            activity = ["id": a.id, "token": token, "started_at": Int(seen[a.id] ?? Date().timeIntervalSince1970)]
        } else if let a = keep, activity?["id"] as? String == a.id {
            // The one last reported, its token not delivered again yet (a
            // launch): keep the report rather than post none for a moment.
        } else {
            // None live, or the newest has no token yet (a push-to-start just
            // made it). The sender takes a "none" posted within 2 minutes of
            // its start as not yet reported (ask-push START_GRACE), and this
            // is posted again with the token as soon as it arrives.
            activity = nil
        }
        report()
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
    /// during a post is posted after it. Runs as a background task, so a
    /// background wake (a push-to-start) finishes its post.
    private func report() {
        guard !posting else { dirty = true; return }
        posting = true
        background = UIApplication.shared.beginBackgroundTask(withName: "buzz-vim alert tokens") { [weak self] in
            MainActor.assumeIsolated { self?.endBackground() }
        }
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
            endBackground()
        }
    }

    private func endBackground() {
        guard background != .invalid else { return }
        UIApplication.shared.endBackgroundTask(background)
        background = .invalid
    }
}
