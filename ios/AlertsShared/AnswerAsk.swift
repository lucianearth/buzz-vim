import AppIntents
#if !ALERTS_WIDGET
import UIKit
#endif

/// A go/decline button on the Live Activity. A LiveActivityIntent runs in the
/// app's process, so the widget extension (built with ALERTS_WIDGET) only
/// carries its parameters and never links the Rust core.
///
/// It signs as lucian, so like the notification actions
/// (`.authenticationRequired` in App/Alerts.swift) it answers only from an
/// unlocked phone: iOS 26 asks for the unlock first, and `perform` refuses
/// while locked on every version (from about 10 s after the lock, when
/// protected data goes; no public API sees the lock sooner).
struct AnswerAsk: LiveActivityIntent {
    static var title: LocalizedStringResource = "Answer an ask"
    static var openAppWhenRun = false
    // A literal (not an #available branch), so the build's App Intents
    // metadata can carry it. iOS 26 asks for the unlock on Live Activity
    // buttons; where iOS doesn't, the guard in `perform` refuses.
    static var authenticationPolicy: IntentAuthenticationPolicy = .requiresAuthentication
    // It reacts as lucian on any id it's given: not a Shortcuts action.
    static var isDiscoverable = false

    @Parameter(title: "Ask") var ask: String
    @Parameter(title: "Reaction") var emoji: String

    init() {}

    init(ask: String, emoji: String) {
        self.ask = ask
        self.emoji = emoji
    }

    func perform() async throws -> some IntentResult {
        #if !ALERTS_WIDGET
        // The nsec's Keychain item is readable after first unlock, so a
        // Keychain read can't tell locked from unlocked. Protected data (the
        // NSFileProtectionComplete class keys) goes away about 10 s after the
        // phone locks and comes back only on unlock: that is the lock state.
        guard await MainActor.run(body: { UIApplication.shared.isProtectedDataAvailable }) else {
            NSLog("buzz-vim alerts: refused %@ on %@: phone locked", emoji, ask)
            return .result()
        }
        try await Answer.send(ask: ask, emoji: emoji)
        #endif
        return .result()
    }
}
