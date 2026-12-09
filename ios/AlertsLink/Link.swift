import Foundation

/// Buzz Alerts talks to the relay as lucian, with the key Buzz Vim keeps in
/// the Keychain group both apps share (`KeychainGroup` in Info.plist): log in
/// to Buzz Vim on the phone first. Every call is one-shot (ffi alerts.rs).
enum Link {
    /// #control (buzz-vim core control::DEFAULT_CHANNEL).
    static let control = "ee7289a1-e875-43fd-9fdb-42aa5451be05"
    /// The channel ask-push reads the app's tokens and receipts in
    /// (`ASK_PUSH_CHANNEL` on infra-box), from the build setting ALERT_APP_CHANNEL.
    static let appChannel = (Bundle.main.object(forInfoDictionaryKey: "AlertAppChannel") as? String) ?? ""

    struct NotLoggedIn: LocalizedError {
        var errorDescription: String? { "Log in to Buzz Vim on this phone first: Buzz Alerts uses its key." }
    }

    static func login() throws -> (relay: String, secret: String, authTag: String?) {
        if let secret = Keychain.read(), let relay = Keychain.read(account: "relay") { return (relay, secret, nil) }
        #if targetEnvironment(simulator)
        // Buzz Vim's simulator login comes from the env (Model.init) and is
        // never saved to the Keychain, so take the same env here: run-sim.sh
        // APP=alerts passes SIMCTL_CHILD_BUZZ_VIM_*. Extensions don't get it.
        let env = ProcessInfo.processInfo.environment
        if let secret = env["BUZZ_VIM_NSEC"], !secret.isEmpty {
            return (env["BUZZ_VIM_RELAY"] ?? "wss://buzz.gitcoin.co", secret, env["BUZZ_VIM_AUTH_TAG"])
        }
        #endif
        throw NotLoggedIn()
    }

    static func asks() async throws -> [AlertAsk] {
        let l = try login()
        return try await alertAsks(relayUrl: l.relay, secret: l.secret, authTag: l.authTag, channel: control)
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
}

/// lucian's answer on an ask: the action's emoji as his reaction on it, which
/// closes it everywhere (aei ask-watch's close rule).
enum Answer {
    static func send(ask: String, emoji: String) async throws {
        #if targetEnvironment(simulator)
        // The BUZZ_ALERTS_DEMO activity's asks (Demo.swift) aren't on the relay.
        if ask.hasPrefix("demo-") { return NSLog("buzz-alerts demo: answered %@ with %@", ask, emoji) }
        #endif
        let l = try Link.login()
        _ = try await alertReact(relayUrl: l.relay, secret: l.secret, authTag: l.authTag, target: ask, emoji: emoji)
    }
}

func hex(_ data: Data) -> String { data.map { String(format: "%02x", $0) }.joined() }
