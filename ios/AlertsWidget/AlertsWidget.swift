import ActivityKit
import AppIntents
import SwiftUI
import WidgetKit

@main
struct AlertsWidgets: WidgetBundle {
    var body: some Widget { AskActivity() }
}

/// The Lock Screen card: the whole card in the highest open level's color,
/// a big glyph and count, the top ask's line and its buttons. Tapping the
/// card opens Buzz Vim, whose tab 0 lists every open ask.
struct AskActivity: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: AskAttributes.self) { context in
            Card(state: context.state)
                .activityBackgroundTint(Level.color(context.state.level))
                .activitySystemActionForegroundColor(.white)
        } dynamicIsland: { context in
            let s = context.state
            return DynamicIsland {
                DynamicIslandExpandedRegion(.leading) {
                    Image(systemName: Level.glyph(s.level)).font(.title).foregroundStyle(Level.color(s.level))
                }
                DynamicIslandExpandedRegion(.trailing) {
                    Text("\(s.count)").font(.title.bold()).foregroundStyle(Level.color(s.level))
                }
                DynamicIslandExpandedRegion(.bottom) {
                    if let top = s.asks.first {
                        VStack(alignment: .leading, spacing: 6) {
                            Text(top.what).font(.headline).lineLimit(2)
                            Buttons(ask: top)
                        }
                    }
                }
            } compactLeading: {
                Circle().fill(Level.color(s.level)).frame(width: 14, height: 14)
            } compactTrailing: {
                Text("\(s.count)").bold().foregroundStyle(Level.color(s.level))
            } minimal: {
                ZStack {
                    Circle().fill(Level.color(s.level))
                    Text("\(s.count)").font(.caption2.bold()).foregroundStyle(.white)
                }
            }
            .keylineTint(Level.color(s.level))
        }
    }
}

struct Card: View {
    let state: AskAttributes.ContentState

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 12) {
                Image(systemName: Level.glyph(state.level)).font(.system(size: 44, weight: .bold))
                VStack(alignment: .leading, spacing: 0) {
                    Text(Level.label(state.level)).font(.title2.bold())
                    Text(state.count == 1 ? "1 ask open" : "\(state.count) asks open").font(.subheadline)
                }
                Spacer()
                Text("\(state.count)").font(.system(size: 44, weight: .heavy)).monospacedDigit()
            }
            if let top = state.asks.first {
                Text(top.what).font(.headline).lineLimit(2)
                Text("Do: \(top.action)").font(.subheadline).lineLimit(2)
                Text("Waiting costs: \(top.cost)").font(.caption).lineLimit(1).opacity(0.85)
                Buttons(ask: top)
            }
        }
        .foregroundStyle(.white)
        .padding(14)
    }
}

/// The ask's declared actions as buttons (go, then others, then decline).
struct Buttons: View {
    let ask: AskAttributes.Ask

    var body: some View {
        HStack(spacing: 8) {
            ForEach(Level.ordered(ask.actions)) { a in
                Button(intent: AnswerAsk(ask: ask.id, emoji: a.emoji)) {
                    Text("\(a.emoji) \(a.name)").font(.subheadline.bold()).frame(maxWidth: .infinity)
                }
                .tint(.white.opacity(0.25))
            }
        }
    }
}
