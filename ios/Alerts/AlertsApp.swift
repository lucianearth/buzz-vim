import ActivityKit
import SwiftUI
import UIKit
import UserNotifications

@main
struct AlertsApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) var delegate

    var body: some Scene {
        WindowGroup { AsksView() }
    }
}

final class AppDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        // The alert's buttons. The push carries the ask's own {action: emoji}
        // (`actions`); go and decline are the actions asks declare.
        center.setNotificationCategories([UNNotificationCategory(
            identifier: "ASK",
            actions: [
                UNNotificationAction(identifier: "go", title: "👍 Go", options: [.authenticationRequired]),
                UNNotificationAction(identifier: "decline", title: "👎 Decline",
                                     options: [.authenticationRequired, .destructive]),
                UNNotificationAction(identifier: "open", title: "Open", options: [.foreground]),
            ],
            intentIdentifiers: [])])
        center.requestAuthorization(options: [.alert, .sound, .badge]) { _, _ in }
        application.registerForRemoteNotifications()
        Tokens.shared.start()
        #if targetEnvironment(simulator)
        Demo.runIfAsked()
        #endif
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        Tokens.shared.set(device: hex(deviceToken))
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        let info = response.notification.request.content.userInfo
        guard let ask = info["ask"] as? String,
              let emoji = (info["actions"] as? [String: String])?[response.actionIdentifier] else { return }
        try? await Answer.send(ask: ask, emoji: emoji)
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification)
        async -> UNNotificationPresentationOptions {
        [.banner, .sound, .list]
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
                pushToStart = hex(data)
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

    func set(device: String) {
        self.device = device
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
                activity = ["id": a.id, "token": hex(data), "started_at": first]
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
                if key != UserDefaults.standard.string(forKey: sentKey), (try? await Link.post(o)) != nil {
                    UserDefaults.standard.set(key, forKey: sentKey)
                }
            } while dirty
            posting = false
        }
    }
}

/// Every open ask, most urgent first, with its buttons.
struct AsksView: View {
    @State private var asks: [AlertAsk] = []
    @State private var error: String?
    @State private var busy: String?
    @Environment(\.scenePhase) private var phase

    var body: some View {
        NavigationStack {
            List {
                if Link.appChannel.isEmpty {
                    Text("No app channel set (ALERT_APP_CHANNEL): the sender gets no tokens.").foregroundStyle(.red)
                }
                if let error { Text(error).foregroundStyle(.red) }
                if asks.isEmpty && error == nil { Text("Nothing open.").foregroundStyle(.secondary) }
                ForEach(asks, id: \.id) { a in row(a) }
            }
            .navigationTitle(asks.first.map { Level.label($0.level) } ?? "Buzz Alerts")
            .toolbarBackground(Level.color(asks.first?.level ?? "none"), for: .navigationBar)
            .toolbarBackground(.visible, for: .navigationBar)
            .refreshable { await load() }
        }
        .task(id: phase) {
            // While on screen: reload every 30 s.
            while phase == .active && !Task.isCancelled {
                await load()
                try? await Task.sleep(for: .seconds(30))
            }
        }
    }

    private func row(_ a: AlertAsk) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Image(systemName: Level.glyph(a.level)).foregroundStyle(Level.color(a.level))
                Text(a.what).font(.headline)
            }
            Text("Do: \(a.action)").font(.subheadline)
            Text("Waiting costs: \(a.cost)").font(.caption).foregroundStyle(.secondary)
            Text(a.link).font(.caption2).foregroundStyle(.secondary).textSelection(.enabled)
            HStack {
                ForEach(Level.ordered(Dictionary(a.actions.map { ($0.name, $0.emoji) }, uniquingKeysWith: { x, _ in x }))) { act in
                    Button("\(act.emoji) \(act.name)") { answer(a, act.emoji) }
                        .buttonStyle(.borderedProminent)
                        .tint(act.name == "decline" ? .gray : Level.color(a.level))
                        .disabled(busy != nil)
                }
            }
        }
        .padding(.vertical, 4)
    }

    private func answer(_ a: AlertAsk, _ emoji: String) {
        busy = a.id
        Task {
            do { try await Answer.send(ask: a.id, emoji: emoji) } catch { self.error = error.localizedDescription }
            busy = nil
            await load()
        }
    }

    private func load() async {
        do {
            asks = try await Link.asks()
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }
}
