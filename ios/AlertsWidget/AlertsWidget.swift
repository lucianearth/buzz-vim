import ActivityKit
import AppIntents
import SwiftUI
import WidgetKit

@main
struct AlertsWidgets: WidgetBundle {
    var body: some Widget { AskActivity() }
}

/// The Lock Screen card, in the highest open level's color: one header row
/// (glyph, level, count once), then the top ask's "what" on one line with its
/// buttons beside it. Tapping the card opens Buzz Vim, whose tab 0 lists
/// every open ask. The expanded Dynamic Island shows the same content.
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

/// Header row, then the top ask's line and buttons. On the Lock Screen the
/// card is the level's color with white type; in the island (black) the
/// header takes the level's color instead.
struct Card: View {
    let state: AskAttributes.ContentState
    let island: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                if island {
                    Dot(level: state.level)
                } else {
                    Image(systemName: Level.glyph(state.level)).font(.subheadline.bold())
                }
                Text("\(Level.label(state.level)) · \(state.count)")
                    .font(.headline).monospacedDigit().lineLimit(1)
                    .foregroundStyle(island ? Level.color(state.level) : .white)
                Spacer(minLength: 0)
            }
            if let top = state.asks.first {
                // Buttons beside the line when they fit next to at least
                // ~120 pt of it; otherwise on their own row. Never clipped.
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 8) {
                        what(top).frame(idealWidth: 120, maxWidth: .infinity, alignment: .leading)
                        Buttons(ask: top, fill: fill)
                    }
                    VStack(alignment: .leading, spacing: 6) {
                        what(top)
                        Buttons(ask: top, fill: fill)
                    }
                }
            }
        }
        .foregroundStyle(.white)
    }

    private var fill: Color { island ? Level.color(state.level).opacity(0.35) : .white.opacity(0.25) }

    private func what(_ ask: AskAttributes.Ask) -> some View {
        Text(ask.what).font(.subheadline).lineLimit(1).truncationMode(.tail)
    }
}

/// The ask's declared actions as small capsule buttons (go, then others,
/// then decline), each at its natural width.
struct Buttons: View {
    let ask: AskAttributes.Ask
    let fill: Color

    var body: some View {
        HStack(spacing: 6) {
            ForEach(Level.ordered(ask.actions)) { a in
                Button(intent: AnswerAsk(ask: ask.id, emoji: a.emoji)) {
                    Text("\(a.emoji) \(a.name)")
                        .font(.caption.bold()).lineLimit(1)
                        .padding(.horizontal, 10).padding(.vertical, 6)
                        .background(Capsule().fill(fill))
                }
                .buttonStyle(.plain)
            }
        }
        .fixedSize()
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
}

#Preview("Island expanded", as: .dynamicIsland(.expanded), using: AskAttributes(owner: "demo")) {
    AskActivity()
} contentStates: {
    AskAttributes.ContentState.preview("hurting")
    AskAttributes.ContentState.preview("waiting")
}
#endif
