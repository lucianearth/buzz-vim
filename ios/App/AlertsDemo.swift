#if targetEnvironment(simulator)
import ActivityKit
import Foundation

/// Simulator only: `xcrun simctl push` can't start a Live Activity, so with
/// BUZZ_ALERTS_DEMO=1 (run-sim.sh) Buzz Vim runs one locally from
/// the sender's own content-state type: a stray (ended by Tokens), then
/// hurting, then waiting, then ended, 30 s apart.
enum AlertsDemo {
    /// Long enough to lock the simulator and screenshot each state.
    private static let phase = 30

    static func runIfAsked() {
        guard ProcessInfo.processInfo.environment["BUZZ_ALERTS_DEMO"] == "1" else { return }
        Task { await run() }
    }

    private static func run() async {
        let hurting = AskAttributes.ContentState(level: "hurting", count: 5, latest: "relay 502s on wss://buzz: restart the gateway?")
        let waiting = AskAttributes.ContentState(level: "waiting", count: 5, latest: "Approve the alerts card change before the 4pm TestFlight cut?")
        // Let the scene come to the foreground first: a request from the
        // background is refused.
        try? await Task.sleep(for: .seconds(2))
        // A stray first, as a second push-to-start would leave: Tokens ends
        // it when the real one appears, so one card is left.
        let stray = AskAttributes.ContentState(level: "waiting", count: 3)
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
        await a.end(ActivityContent(state: AskAttributes.ContentState(level: "none", count: 0), staleDate: nil),
                    dismissalPolicy: .immediate)
        NSLog("buzz-vim alerts demo: ended %@", a.id)
    }
}
#endif
