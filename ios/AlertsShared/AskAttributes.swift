import ActivityKit
import SwiftUI

/// The Live Activity aei's host/ask-push.py drives over APNs. The type name
/// is the push's `attributes-type` and the JSON keys are its
/// `content-state` (aei wiki/architecture/control-notes.md, ask-push): keep
/// both in step with the sender.
struct AskAttributes: ActivityAttributes {
    var owner: String

    /// The level, the count and the newest open ask's line. The decoder is
    /// the synthesized one: other keys are ignored (so the `asks` older
    /// senders send does no harm, and build 61 and earlier ignore `latest`),
    /// and a missing `latest` decodes as nil (so a `{level, count}` sender
    /// still works).
    struct ContentState: Codable, Hashable {
        /// The highest open level: "hurting", "waiting", "fyi"; "none" on the end push.
        var level: String
        var count: Int
        /// The newest open ask's what, one line of at most 120 characters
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
