import ActivityKit
import SwiftUI
import WidgetKit

@main
struct AlertsWidgets: WidgetBundle {
    var body: some Widget { AskActivity() }
}

/// The Lock Screen card, in the highest open level's color: a state and a
/// count, no buttons ("Nothing needs you", "N waiting on you", "Prod
/// hurting"), and under it the newest open ask's line when the sender sends
/// one. Tapping the card or the island opens Buzz Vim on its Control tab
/// (`AskLink.control`), where every open ask is.
/// The expanded Dynamic Island shows the same.
///
/// Past the stale-date the sender puts on every update (ask-push, aei
/// 8921cbaf), the sender has stopped: the card turns grey and reads "Feed
/// stale", without the ask's line, instead of a state nobody is keeping
/// true. The compact and minimal islands show the stale glyph instead of a
/// count nobody is keeping true.
struct AskActivity: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: AskAttributes.self) { context in
            let level = Level.shown(context.state.level, stale: context.isStale)
            Card(state: context.state, stale: context.isStale, island: false)
                .padding(.horizontal, 16)
                .padding(.vertical, 14)
                .activityBackgroundTint(Level.color(level))
                .activitySystemActionForegroundColor(.white)
                .widgetURL(AskLink.control)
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
            .widgetURL(AskLink.control)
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

/// Glyph and state, then the newest ask's line (at most two lines) unless
/// stale. On the Lock Screen the card is the level's color with white type;
/// in the island (black) the state line takes the level's color instead.
struct Card: View {
    let state: AskAttributes.ContentState
    let stale: Bool
    let island: Bool

    var body: some View {
        let level = Level.shown(state.level, stale: stale)
        VStack(alignment: .leading, spacing: 2) {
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
            if !stale, let latest = state.latest, !latest.isEmpty {
                Text(latest)
                    .font(.subheadline).lineLimit(2)
            }
        }
        .foregroundStyle(.white)
    }
}

#if DEBUG
private extension AskAttributes.ContentState {
    static func preview(_ level: String) -> Self {
        Self(level: level, count: 5, latest: "Approve the alerts card change before the 4pm TestFlight cut?")
    }
}

#Preview("Lock Screen", as: .content, using: AskAttributes(owner: "demo")) {
    AskActivity()
} contentStates: {
    AskAttributes.ContentState.preview("hurting")
    AskAttributes.ContentState.preview("waiting")
    AskAttributes.ContentState(level: "none", count: 0)
}

#Preview("Island expanded", as: .dynamicIsland(.expanded), using: AskAttributes(owner: "demo")) {
    AskActivity()
} contentStates: {
    AskAttributes.ContentState.preview("hurting")
    AskAttributes.ContentState.preview("waiting")
    AskAttributes.ContentState(level: "none", count: 0)
}
#endif
