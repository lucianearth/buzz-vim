import ActivityKit
import SwiftUI

/// The Live Activity aei's host/ask-push.py drives over APNs. The type name
/// is the push's `attributes-type` and the JSON keys are its
/// `content-state` (aei wiki/architecture/control-notes.md, ask-push): keep
/// both in step with the sender.
struct AskAttributes: ActivityAttributes {
    var owner: String

    /// The level, how many asks hurt and the newest one's line. The decoder is
    /// the synthesized one: other keys are ignored (so the `asks` older
    /// senders send does no harm, and build 61 and earlier ignore `latest`),
    /// and a missing `latest` decodes as nil (so a `{level, count}` sender
    /// still works).
    struct ContentState: Codable, Hashable {
        /// "hurting"; "none" on the end push.
        var level: String
        var count: Int
        /// The newest hurting ask's what, one line of at most 120 characters
        /// (ask-push cleans it); nil when the sender doesn't send it.
        var latest: String?
    }
}

/// The link a tap on the card or the island opens: Buzz Vim on its Control
/// tab, where the open asks are (lucian 5a32d06c). The app registers the
/// `buzzvim` scheme (project.yml) and handles it in `BuzzVimApp`.
enum AskLink {
    static let control = URL(string: "buzzvim://control")!
}

/// How a level looks: the card's color and glyph, readable across a room.
enum Level {
    static func color(_ level: String) -> Color {
        switch level {
        case "hurting": Color(red: 0.86, green: 0.12, blue: 0.12)
        default: Color(white: 0.35)
        }
    }

    /// The level the card is drawn in: none (grey) once the feed is stale,
    /// so a stopped sender never leaves a red card up.
    static func shown(_ level: String, stale: Bool) -> String {
        stale ? "none" : level
    }

    static func glyph(_ level: String) -> String {
        switch level {
        case "hurting": "flame.fill"
        default: "checkmark.circle.fill"
        }
    }

    /// The card's one line.
    static func headline(_ level: String) -> String {
        level == "hurting" ? "Prod hurting" : "Nothing needs you"
    }
}
