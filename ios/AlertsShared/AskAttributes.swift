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
        /// {action name: emoji}: a button posts the emoji as the owner's reaction.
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

    static func glyph(_ level: String) -> String {
        switch level {
        case "hurting": "flame.fill"
        case "waiting": "hourglass"
        default: "info.circle.fill"
        }
    }

    static func label(_ level: String) -> String {
        switch level {
        case "hurting": "Prod hurting"
        case "waiting": "Waiting on you"
        case "fyi": "FYI"
        default: "Nothing open"
        }
    }

    struct Choice: Identifiable {
        let name: String
        let emoji: String
        var id: String { name }
    }

    /// Buttons in a stable order: go first, decline last, anything else between.
    static func ordered(_ actions: [String: String]) -> [Choice] {
        let rank = { (n: String) in n == "go" ? 0 : n == "decline" ? 2 : 1 }
        return actions.map { Choice(name: $0.key, emoji: $0.value) }
            .sorted { (rank($0.name), $0.name) < (rank($1.name), $1.name) }
    }
}
