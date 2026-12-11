import ActivityKit
import SwiftUI

/// The Live Activity aei's host/ask-push.py drives over APNs. The type name
/// is the push's `attributes-type` and the JSON keys are its
/// `content-state` (aei wiki/architecture/control-notes.md, ask-push): keep
/// both in step with the sender.
struct AskAttributes: ActivityAttributes {
    var owner: String

    struct ContentState: Codable, Hashable {
        /// The highest open level: "hurting", "waiting", "fyi"; "none" on the end push.
        var level: String
        var count: Int
        /// The top three, most urgent first.
        var asks: [Ask]
    }

    struct Ask: Codable, Hashable, Identifiable {
        var id: String
        var level: String
        var what: String
        var action: String
        var cost: String
        /// {action name: emoji}, as the sender sends it; the card shows no
        /// buttons, so nothing reads it.
        var actions: [String: String]

        enum CodingKeys: String, CodingKey {
            case id, level, what, cost, actions
            case action = "do"
        }
    }
}

/// How a level looks: the card's color and glyph, readable across a room.
enum Level {
    static func color(_ level: String) -> Color {
        switch level {
        case "hurting": Color(red: 0.86, green: 0.12, blue: 0.12)
        case "waiting": Color(red: 0.96, green: 0.62, blue: 0.04)
        default: Color(white: 0.35)
        }
    }

    /// The level the card is drawn in: none (grey) once the feed is stale,
    /// so a stopped sender never leaves a red or amber card up.
    static func shown(_ level: String, stale: Bool) -> String {
        stale ? "none" : level
    }

    static func glyph(_ level: String) -> String {
        switch level {
        case "hurting": "flame.fill"
        case "waiting": "hourglass"
        default: "checkmark.circle.fill"
        }
    }

    /// The card's one line: a state and a count. An fyi level reads as
    /// nothing; `count` is ask-push's (it should count hurting and waiting
    /// asks only, checklist 2ceeeceb).
    static func headline(_ level: String, count: Int) -> String {
        switch level {
        case "hurting": "Prod hurting"
        case "waiting" where count > 0: "\(count) waiting on you"
        default: "Nothing needs you"
        }
    }
}
