import ActivityKit
import SwiftUI
import WidgetKit

@main
struct AlertsWidgets: WidgetBundle {
    var body: some Widget { AskActivity() }
}

/// The Lock Screen card, in the highest open level's color: a state and a
/// count, no buttons ("Nothing needs you", "N waiting on you", "Prod
/// hurting"). Tapping the card opens Buzz Vim, whose tab 0 lists every open
/// ask. The expanded Dynamic Island shows the same line.
struct AskActivity: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: AskAttributes.self) { context in
            Card(state: context.state, island: false)
                .padding(.horizontal, 16)
                .padding(.vertical, 14)
                .activityBackgroundTint(Level.color(context.state.level))
                .activitySystemActionForegroundColor(.white)
        } dynamicIsland: { context in
            let s = context.state
            return DynamicIsland {
                DynamicIslandExpandedRegion(.bottom) {
                    Card(state: s, island: true).padding(.horizontal, 6).padding(.bottom, 4)
                }
            } compactLeading: {
                Dot(level: s.level)
            } compactTrailing: {
                Text("\(s.count)").bold().monospacedDigit().foregroundStyle(Level.color(s.level))
            } minimal: {
                ZStack {
                    Circle().fill(Level.color(s.level))
                    Text("\(s.count)").font(.caption2.bold()).monospacedDigit().foregroundStyle(.white)
                }
            }
            .keylineTint(Level.color(s.level))
        }
    }
}

struct Dot: View {
    let level: String

    var body: some View {
        Circle().fill(Level.color(level)).frame(width: 12, height: 12)
    }
}

/// One line: glyph and state. On the Lock Screen the card is the level's
/// color with white type; in the island (black) the line takes the level's
/// color instead.
struct Card: View {
    let state: AskAttributes.ContentState
    let island: Bool

    var body: some View {
        HStack(spacing: 6) {
            if island {
                Dot(level: state.level)
            } else {
                Image(systemName: Level.glyph(state.level)).font(.subheadline.bold())
            }
            Text(Level.headline(state.level, count: state.count))
                .font(.headline).monospacedDigit().lineLimit(1)
                .foregroundStyle(island ? Level.color(state.level) : .white)
            Spacer(minLength: 0)
        }
        .foregroundStyle(.white)
    }
}

#if DEBUG
private extension AskAttributes.ContentState {
    static func preview(_ level: String) -> Self {
        let ask = AskAttributes.Ask(id: "preview", level: level,
                                    what: "Demo: relay is down on prod and every client is getting connection errors",
                                    action: "Say go to restart it", cost: "Users see errors until it's back",
                                    actions: ["go": "👍", "decline": "👎"])
        return Self(level: level, count: 5, asks: [ask])
    }
}

#Preview("Lock Screen", as: .content, using: AskAttributes(owner: "demo")) {
    AskActivity()
} contentStates: {
    AskAttributes.ContentState.preview("hurting")
    AskAttributes.ContentState.preview("waiting")
    AskAttributes.ContentState(level: "none", count: 0, asks: [])
}

#Preview("Island expanded", as: .dynamicIsland(.expanded), using: AskAttributes(owner: "demo")) {
    AskActivity()
} contentStates: {
    AskAttributes.ContentState.preview("hurting")
    AskAttributes.ContentState.preview("waiting")
    AskAttributes.ContentState(level: "none", count: 0, asks: [])
}
#endif
