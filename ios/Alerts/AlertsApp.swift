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
/// activity's) in the app channel, whenever any of them changes.
@MainActor
final class Tokens {
    static let shared = Tokens()
    private var device: String?
    private var pushToStart: String?
    private var activity: [String: Any]?
    private var watched = Set<String>()
    private let sentKey = "tokens.sent"

    func start() {
        Task {
            for await data in Activity<AskAttributes>.pushToStartTokenUpdates {
                pushToStart = hex(data)
                await report()
            }
        }
        Task {
            for activity in Activity<AskAttributes>.activities { watch(activity) }
            for await activity in Activity<AskAttributes>.activityUpdates { watch(activity) }
        }
    }

    func set(device: String) {
        self.device = device
        Task { await report() }
    }

    private func watch(_ a: Activity<AskAttributes>) {
        guard watched.insert(a.id).inserted else { return }
        // First seen: the sender restarts an activity at 7.5 h from this.
        let startedKey = "started.\(a.id)"
        if UserDefaults.standard.object(forKey: startedKey) == nil {
            UserDefaults.standard.set(Int(Date().timeIntervalSince1970), forKey: startedKey)
        }
        let started = UserDefaults.standard.integer(forKey: startedKey)
        Task {
            for await data in a.pushTokenUpdates {
                activity = ["id": a.id, "token": hex(data), "started_at": started]
                await report()
            }
        }
        Task {
            for await state in a.activityStateUpdates where state == .ended || state == .dismissed {
                if activity?["id"] as? String == a.id {
                    activity = nil
                    await report()
                }
            }
        }
    }

    /// Post the tokens when they differ from the last ones posted.
    private func report() async {
        var o: [String: Any] = ["type": "tokens", "activity": activity.map { $0 as Any } ?? NSNull()]
        if let device { o["device"] = device }
        if let pushToStart { o["push_to_start"] = pushToStart }
        let key = String(decoding: (try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys])) ?? Data(),
                         as: UTF8.self)
        guard key != UserDefaults.standard.string(forKey: sentKey) else { return }
        do {
            try await Link.post(o)
            UserDefaults.standard.set(key, forKey: sentKey)
        } catch {
            // The next change, or the next launch, tries again.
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
