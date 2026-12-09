#if targetEnvironment(simulator)
import ActivityKit
import Foundation

/// Simulator only: `xcrun simctl push` can't start a Live Activity, so with
/// BUZZ_ALERTS_DEMO=1 (run-sim.sh) Buzz Vim runs one locally from
/// the sender's own content-state type: hurting, then waiting, then ended,
/// about 8 s apart. Its asks have "demo-" ids, which Answer.send skips.
enum AlertsDemo {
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
        let hurting = AskAttributes.ContentState(level: "hurting", count: 3, asks: [
            ask("demo-1", "hurting", "Demo: relay is down on prod"),
            ask("demo-2", "waiting", "Demo: merge the login fix?"),
            ask("demo-3", "fyi", "Demo: nightly backup finished"),
        ])
        let waiting = AskAttributes.ContentState(level: "waiting", count: 2, asks: [
            ask("demo-2", "waiting", "Demo: merge the login fix?"),
            ask("demo-3", "fyi", "Demo: nightly backup finished"),
        ])
        // Let the scene come to the foreground first: a request from the
        // background is refused.
        try? await Task.sleep(for: .seconds(2))
        let a: Activity<AskAttributes>
        do {
            a = try Activity.request(attributes: AskAttributes(owner: "demo"),
                                     content: ActivityContent(state: hurting, staleDate: nil), pushType: nil)
        } catch {
            NSLog("buzz-vim alerts demo: start failed: %@", "\(error)")
            return
        }
        NSLog("buzz-vim alerts demo: started %@ (hurting, 3)", a.id)
        try? await Task.sleep(for: .seconds(8))
        await a.update(ActivityContent(state: waiting, staleDate: nil))
        NSLog("buzz-vim alerts demo: updated %@ (waiting, 2)", a.id)
        try? await Task.sleep(for: .seconds(8))
        await a.end(ActivityContent(state: AskAttributes.ContentState(level: "none", count: 0, asks: []), staleDate: nil),
                    dismissalPolicy: .immediate)
        NSLog("buzz-vim alerts demo: ended %@", a.id)
    }
}
#endif
