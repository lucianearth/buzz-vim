import Foundation

/// The alert half of Buzz Vim (checklist d2b68f40; it was the separate Buzz
/// Alerts app until lucian folded it in, 42e49781) talks to the relay as the
/// logged-in account, with the key in the shared Keychain group, so the app
/// and its notification extension both reach it. Every call is one-shot
/// (ffi alerts.rs): no `Client`, no sync.
enum AlertLink {
    /// The channel aei's ask-push reads the app's tokens and receipts in
    /// (`ASK_PUSH_CHANNEL` on infra-box), from the build setting
    /// ALERT_APP_CHANNEL (`AlertAppChannel` in Info.plist).
    static let appChannel = (Bundle.main.object(forInfoDictionaryKey: "AlertAppChannel") as? String) ?? ""

    struct NotLoggedIn: LocalizedError {
        var errorDescription: String? { "Not logged in to Buzz Vim." }
    }

    static func login() throws -> (relay: String, secret: String, authTag: String?) {
        if let secret = Keychain.read(), let relay = Keychain.read(account: "relay") { return (relay, secret, nil) }
        #if targetEnvironment(simulator)
        // The simulator login comes from the env (Model.init) and is never
        // saved to the Keychain: take the same env (run-sim.sh passes
        // SIMCTL_CHILD_BUZZ_VIM_*). Extensions don't get it.
        let env = ProcessInfo.processInfo.environment
        if let secret = env["BUZZ_VIM_NSEC"], !secret.isEmpty {
            return (env["BUZZ_VIM_RELAY"] ?? "wss://buzz.gitcoin.co", secret, env["BUZZ_VIM_AUTH_TAG"])
        }
        #endif
        throw NotLoggedIn()
    }

    /// One alert-app fence message in the app channel (the sender's contract).
    static func post(_ object: [String: Any]) async throws {
        guard !appChannel.isEmpty else { return }
        let l = try login()
        var o = object
        o["v"] = 1
        let json = String(decoding: try JSONSerialization.data(withJSONObject: o, options: [.sortedKeys]), as: UTF8.self)
        _ = try await alertPost(relayUrl: l.relay, secret: l.secret, authTag: l.authTag, channel: appChannel,
                                text: "```json alert-app\n\(json)\n```")
    }

    static func hex(_ data: Data) -> String { data.map { String(format: "%02x", $0) }.joined() }

    /// A nostr event id: 64 lowercase hex digits.
    static func isEventId(_ s: String) -> Bool {
        s.utf8.count == 64 && s.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }
}

/// lucian's answer on an ask: the action's emoji as his reaction on it, which
/// closes it everywhere (aei ask-watch's close rule).
enum Answer {
    static func send(ask: String, emoji: String) async throws {
        #if targetEnvironment(simulator)
        // The BUZZ_ALERTS_DEMO activity's asks (AlertsDemo.swift) aren't on the relay.
        if ask.hasPrefix("demo-") { return NSLog("buzz-vim alerts demo: answered %@ with %@", ask, emoji) }
        #endif
        let l = try AlertLink.login()
        _ = try await alertReact(relayUrl: l.relay, secret: l.secret, authTag: l.authTag, target: ask, emoji: emoji)
    }
}
