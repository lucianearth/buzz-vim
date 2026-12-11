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
///
/// Past the stale-date the sender puts on every update (ask-push, aei
/// 8921cbaf), the sender has stopped: the card turns grey and reads "Feed
/// stale" instead of a state nobody is keeping true. The compact and minimal
/// islands show the stale glyph instead of a count nobody is keeping true.
struct AskActivity: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: AskAttributes.self) { context in
            let level = Level.shown(context.state.level, stale: context.isStale)
            Card(state: context.state, stale: context.isStale, island: false)
                .padding(.horizontal, 16)
                .padding(.vertical, 14)
                .activityBackgroundTint(Level.color(level))
                .activitySystemActionForegroundColor(.white)
        } dynamicIsland: { context in
            let s = context.state
            let level = Level.shown(s.level, stale: context.isStale)
            return DynamicIsland {
                DynamicIslandExpandedRegion(.bottom) {
                    Card(state: s, stale: context.isStale, island: true).padding(.horizontal, 6).padding(.bottom, 4)
                }
            } compactLeading: {
                Dot(level: level)
            } compactTrailing: {
                if context.isStale {
                    Image(systemName: staleGlyph).bold().foregroundStyle(Level.color(level))
                } else {
                    Text("\(s.count)").bold().monospacedDigit().foregroundStyle(Level.color(level))
                }
            } minimal: {
                ZStack {
                    Circle().fill(Level.color(level))
                    if context.isStale {
                        Image(systemName: staleGlyph).font(.caption2.bold()).foregroundStyle(.white)
                    } else {
                        Text("\(s.count)").font(.caption2.bold()).monospacedDigit().foregroundStyle(.white)
                    }
                }
            }
            .keylineTint(Level.color(level))
        }
    }
}

/// The glyph a stale card shows where the level's glyph or the count would be.
let staleGlyph = "exclamationmark.arrow.circlepath"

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
    let stale: Bool
    let island: Bool

    var body: some View {
        let level = Level.shown(state.level, stale: stale)
        HStack(spacing: 6) {
            if island {
                Dot(level: level)
            } else {
                Image(systemName: stale ? staleGlyph : Level.glyph(level))
                    .font(.subheadline.bold())
            }
            Text(stale ? "Feed stale" : Level.headline(state.level, count: state.count))
                .font(.headline).monospacedDigit().lineLimit(1)
                .foregroundStyle(island ? Level.color(level) : .white)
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
