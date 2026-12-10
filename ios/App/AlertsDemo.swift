#if targetEnvironment(simulator)
import ActivityKit
import Foundation

/// Simulator only: `xcrun simctl push` can't start a Live Activity, so with
/// BUZZ_ALERTS_DEMO=1 (run-sim.sh) Buzz Vim runs one locally from
/// the sender's own content-state type: a stray (ended by Tokens), then
/// hurting, then waiting, then ended, 30 s apart. Its asks have "demo-"
/// ids, which Answer.send skips.
enum AlertsDemo {
    /// Long enough to lock the simulator and screenshot each state.
    private static let phase = 30

    static func runIfAsked() {
        guard ProcessInfo.processInfo.environment["BUZZ_ALERTS_DEMO"] == "1" else { return }
        Task { await run() }
    }

    private static func ask(_ id: String, _ level: String, _ what: String) -> AskAttributes.Ask {
        AskAttributes.Ask(id: id, level: level, what: what, action: "Say go to restart it",
                          cost: "Users see errors until it's back",
                          actions: ["go": "👍", "decline": "👎"])
    }

    private static func run() async {
        // Five open asks and a top "what" too long for one line, so a
        // screenshot shows the count once and the line truncated.
        let hurting = AskAttributes.ContentState(level: "hurting", count: 5, asks: [
            ask("demo-1", "hurting", "Demo: relay is down on prod and every client is getting connection errors"),
            ask("demo-2", "waiting", "Demo: merge the login fix?"),
            ask("demo-3", "fyi", "Demo: nightly backup finished"),
        ])
        let waiting = AskAttributes.ContentState(level: "waiting", count: 5, asks: [
            ask("demo-2", "waiting", "Demo: merge the login fix so lucian can sign in from the new phone again?"),
            ask("demo-3", "fyi", "Demo: nightly backup finished"),
        ])
        // Let the scene come to the foreground first: a request from the
        // background is refused.
        try? await Task.sleep(for: .seconds(2))
        // A stray first, as a second push-to-start would leave: Tokens ends
        // it when the real one appears, so one card is left.
        let stray = AskAttributes.ContentState(level: "waiting", count: 3, asks: [
            ask("demo-0", "waiting", "Demo: a stray card that should be ended"),
        ])
        let a: Activity<AskAttributes>
        do {
            let s = try Activity.request(attributes: AskAttributes(owner: "demo"),
                                         content: ActivityContent(state: stray, staleDate: nil), pushType: nil)
            NSLog("buzz-vim alerts demo: started stray %@", s.id)
            try? await Task.sleep(for: .seconds(2))
            a = try Activity.request(attributes: AskAttributes(owner: "demo"),
                                     content: ActivityContent(state: hurting, staleDate: nil), pushType: nil)
        } catch {
            NSLog("buzz-vim alerts demo: start failed: %@", "\(error)")
            return
        }
        NSLog("buzz-vim alerts demo: started %@ (hurting, 5)", a.id)
        try? await Task.sleep(for: .seconds(3))
        let live = Activity<AskAttributes>.activities.filter { $0.activityState == .active }
        NSLog("buzz-vim alerts demo: %d live activity(ies): %@", live.count, live.map(\.id).joined(separator: ","))
        try? await Task.sleep(for: .seconds(phase))
        await a.update(ActivityContent(state: waiting, staleDate: nil))
        NSLog("buzz-vim alerts demo: updated %@ (waiting, 5)", a.id)
        try? await Task.sleep(for: .seconds(phase))
        await a.end(ActivityContent(state: AskAttributes.ContentState(level: "none", count: 0, asks: []), staleDate: nil),
                    dismissalPolicy: .immediate)
        NSLog("buzz-vim alerts demo: ended %@", a.id)
    }
}
#endif
