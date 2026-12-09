import AppIntents

/// A go/decline button on the Live Activity. A LiveActivityIntent runs in the
/// app's process, so the widget extension (built with ALERTS_WIDGET) only
/// carries its parameters and never links the Rust core.
struct AnswerAsk: LiveActivityIntent {
    static var title: LocalizedStringResource = "Answer an ask"
    static var openAppWhenRun = false

    @Parameter(title: "Ask") var ask: String
    @Parameter(title: "Reaction") var emoji: String

    init() {}

    init(ask: String, emoji: String) {
        self.ask = ask
        self.emoji = emoji
    }

    func perform() async throws -> some IntentResult {
        #if !ALERTS_WIDGET
        try await Answer.send(ask: ask, emoji: emoji)
        #endif
        return .result()
    }
}
