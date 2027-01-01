//! Control notes: the daily ops reports and requests in #control, as
//! `buzz control publish` writes them (aei `wiki/architecture/control-notes.md`).
//!
//! A note is a top-level kind 9 in the control channel with `control-topic`,
//! `control-day`, `control-source` and `control-schema` tags, a markdown
//! summary, and its details as JSON in the last ```` ```json control-details ````
//! fence. A note that declares `control-action name emoji` tags is a request:
//! a kind-7 reaction with that emoji is a vote (only from `control-approver`
//! pubkeys when it names any), and the newest thread reply carrying
//! `control-status`, signed by the author or an approver, sets its status (an
//! ask follows its own close rule: [`Board::status`]).
//!
//! The relay can't filter on the multi-letter tags, so the client reads
//! `kinds:[9]` + `#h` + `since` and sorts it out here. One note per topic,
//! day and source counts: the newest. Each ask counts on its own. A day
//! without a note is a gap.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use nostr::{Event, EventBuilder, Tag, Timestamp};
use serde_json::{Value, json};

use crate::ice::Ice;
use crate::model::{Media, Message};

/// The #control channel (created 2026-10-21); `control_channel` in config.
pub const DEFAULT_CHANNEL: &str = "ee7289a1-e875-43fd-9fdb-42aa5451be05";
pub const TAG_TOPIC: &str = "control-topic";
pub const TAG_DAY: &str = "control-day";
pub const TAG_SOURCE: &str = "control-source";
pub const TAG_SCHEMA: &str = "control-schema";
pub const TAG_ACTION: &str = "control-action";
pub const TAG_APPROVER: &str = "control-approver";
pub const TAG_STATUS: &str = "control-status";
pub const DETAILS_FENCE: &str = "```json control-details";
/// An ask (ask/1): one thing that needs the operator, from any channel.
/// Its status follows its own close rule ([`Board::status`]) and a newer
/// note never supersedes it. Only a well-formed one is an ask
/// ([`Note::ask_level`]).
pub const ASK_TOPIC: &str = "ask";
/// The tag on the watcher's (aei ask-watch) ping replies in an ask's
/// thread; an approver's reaction on a ping counts as one on the ask.
pub const TAG_ASK_PING: &str = "ask-ping";
/// The tag on the watcher's marks in an ask's thread (aei ask-watch
/// `RELAYED_TAG`). Only its stale sweep's mark, `[TAG_ASK_RELAYED,
/// ASK_STALE]`, closes an ask ([`Board::ask_status`]); the others record
/// that the asker was told an answer and change nothing here.
pub const TAG_ASK_RELAYED: &str = "ask-relayed";
/// The stale sweep's outcome: the one [`TAG_ASK_RELAYED`] value that closes.
pub const ASK_STALE: &str = "stale";
/// The ask manager's card mark (aei ask-manager.py, the watcher's replies in
/// an ask's thread): `[TAG_ASK_GATE, "hidden" | "shown", why]`, the newest
/// (by created_at, then id) winning; only "hidden" hides, any other value
/// reads as shown. Hidden takes an open ask off lucian's card (the next move is not
/// his, lucian 615ec57c); it stays open until a close ([`Board::hidden`]).
pub const TAG_ASK_GATE: &str = "ask-gate";
/// An ask put on ice, the mark aei's ask-watch reads too: a kind 9 reply in
/// its thread with `[TAG_ASK_ICE, "<until, unix seconds>", "<reason>"]`,
/// until "0" taking it off. Only an approver's (lucian's) or the watcher's
/// counts; the newest (by created_at, then id) wins. It is on ice while
/// until is ahead of now: off lucian's card like a hidden one, still open,
/// and back by itself ([`Board::on_ice`]).
pub const TAG_ASK_ICE: &str = "ask-ice";
/// The ask manager raises a sent request's ask with the watcher key for its
/// asker: `[TAG_ASK_ASKER, <pubkey>]`, believed on the watcher's notes only.
pub const TAG_ASK_ASKER: &str = "control-asker";
/// chip, the fleet's poster key (aei ask-watch `CHIP`): converge and
/// unpromoted-watch raise their asks with it ([`Note::machine_ask`]).
pub const CHIP: &str = "f708a2af2c0b6f64abb2dffbdc9b1f1e43a7d166a583bce5ce19f83afdd95e6a";
/// The sources whose asks chip raises for a job that holds on them.
pub const MACHINE_SOURCES: &[&str] = &["converge", "unpromoted-watch"];
/// The outcome of an approver's reaction whose emoji is none of the ask's
/// actions: any reaction of his closes it (lucian, 2026-12-14).
pub const ASK_ANSWERED: &str = "answered";
/// The longest an ask's text fields may be, in chars.
pub const ASK_FIELD_MAX: usize = 2000;
/// The text fields every ask's details carry.
pub const ASK_FIELDS: &[&str] = &["what", "do", "cost", "channel", "link"];
/// How far back the view reads.
pub const DAYS_BACK: u64 = 60;

fn tag_rows<'a>(ev: &'a Event, name: &'a str) -> impl Iterator<Item = &'a [String]> + 'a {
    ev.tags
        .iter()
        .map(|t| t.as_slice())
        .filter(move |s| s.first().is_some_and(|n| n == name))
}

fn first(ev: &Event, name: &str) -> Option<String> {
    tag_rows(ev, name).find_map(|s| s.get(1).cloned())
}

/// A declared action: its name and the reaction that votes for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub name: String,
    pub emoji: String,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub id: String,
    pub author: String,
    pub created_at: u64,
    pub topic: String,
    pub day: Option<String>,
    pub source: Option<String>,
    pub schema: Option<String>,
    /// The note's own `control-status` tag (`open` on a request).
    pub status: Option<String>,
    pub actions: Vec<Action>,
    /// Lowercase hex.
    pub approvers: Vec<String>,
    /// Whom the ask is for, when the watcher raised it for an agent
    /// ([`TAG_ASK_ASKER`]); None on anyone else's note.
    pub asker: Option<String>,
    pub media: Vec<Media>,
    pub summary: String,
    /// The parsed details, or why they couldn't be read.
    pub details: Result<Value, String>,
}

impl Note {
    /// A machine ask (aei ask-watch `machine_ask`): a converge or
    /// unpromoted-watch ask chip raised (its asker: [`Note::asker`] on the
    /// watcher's notes, else its author). Its job holds on it while it is
    /// open and reads a close as done (converge: a closed edge ask =
    /// applied), so only chip or an approver may close it by reply.
    pub fn machine_ask(&self) -> bool {
        self.source
            .as_deref()
            .is_some_and(|s| MACHINE_SOURCES.contains(&s))
            && self.asker.as_deref().unwrap_or(&self.author) == CHIP
    }

    /// Where a well-formed ask came from: its `link`, when that is a
    /// message link into its own `channel`; None otherwise.
    pub fn source_link(&self) -> Option<&str> {
        self.ask_level()?;
        let d = self.details.as_ref().ok()?;
        let link = d["link"].as_str()?;
        match crate::links::target(link) {
            crate::links::Target::Message { channel, .. } if d["channel"] == channel => Some(link),
            _ => None,
        }
    }

    /// The channel a well-formed ask is about (its details' `channel`); None
    /// for anything else. The needs rows and the control tab's request strip
    /// both name the ask by it.
    pub fn ask_channel(&self) -> Option<&str> {
        self.ask_level()?;
        self.details.as_ref().ok()?["channel"].as_str()
    }

    /// A note that declares actions, unless it is a malformed ask: that is
    /// no request and no ask, an ordinary control note.
    pub fn is_request(&self) -> bool {
        !self.actions.is_empty() && (self.topic != ASK_TOPIC || self.is_ask())
    }

    /// A well-formed ask ([`Note::ask_level`]).
    pub fn is_ask(&self) -> bool {
        self.ask_level().is_some()
    }

    /// An ask's level; None when the note is not a well-formed ask. The one
    /// rule (as aei ask-watch and the buzz CLI): topic `ask`, details a JSON
    /// object, `level` one of hurting/waiting/fyi, each of `what`, `do`,
    /// `cost`, `channel`, `link` a string non-blank after trimming and at
    /// most [`ASK_FIELD_MAX`] chars, and at least one declared action.
    pub fn ask_level(&self) -> Option<AskLevel> {
        if self.topic != ASK_TOPIC || self.actions.is_empty() {
            return None;
        }
        let d = self.details.as_ref().ok()?.as_object()?;
        let level = match d.get("level")?.as_str()? {
            "hurting" => AskLevel::Hurting,
            "waiting" => AskLevel::Waiting,
            "fyi" => AskLevel::Fyi,
            _ => return None,
        };
        ASK_FIELDS
            .iter()
            .all(|f| {
                d.get(*f)
                    .and_then(Value::as_str)
                    .is_some_and(|v| !v.trim().is_empty() && v.chars().count() <= ASK_FIELD_MAX)
            })
            .then_some(level)
    }
}

/// How much an ask hurts, lowest first: `max` is the card color
/// (hurting red > waiting amber > fyi).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AskLevel {
    Fyi,
    Waiting,
    Hurting,
}

impl AskLevel {
    pub fn label(self) -> &'static str {
        match self {
            AskLevel::Hurting => "hurting",
            AskLevel::Waiting => "waiting",
            AskLevel::Fyi => "fyi",
        }
    }
}

/// Split content into (summary, details): the details are the last
/// `control-details` fence that opens a line and ends it.
pub fn split_content(content: &str) -> (String, Result<Value, String>) {
    let opening = content
        .match_indices(DETAILS_FENCE)
        .map(|(i, _)| i)
        .filter(|&i| {
            let line_start = i == 0 || content[..i].ends_with('\n');
            let after = &content[i + DETAILS_FENCE.len()..];
            line_start && (after.starts_with('\n') || after.starts_with("\r\n"))
        })
        .last();
    let Some(start) = opening else {
        return (
            content.trim().to_string(),
            Err("no control-details block".into()),
        );
    };
    let summary = content[..start].trim().to_string();
    let rest = content[start + DETAILS_FENCE.len()..]
        .trim_start_matches('\r')
        .trim_start_matches('\n');
    let end = if rest.starts_with("```") {
        Some(0)
    } else {
        rest.find("\n```").map(|i| i + 1)
    };
    let Some(end) = end else {
        return (summary, Err("control-details block is not closed".into()));
    };
    let details =
        serde_json::from_str(&rest[..end]).map_err(|e| format!("details are not JSON: {e}"));
    (summary, details)
}

/// A reaction as a vote, exactly as aei's `cmd_poll` reads it (its jq
/// `norm`): U+FE0F and the skin tones U+1F3FB..U+1F3FF dropped, nothing
/// else. No trimming and no NIP-25 `""` -> `+`, so the tab never counts a
/// reaction the box ignores.
pub fn normalize_reaction(content: &str) -> String {
    content
        .chars()
        .filter(|c| *c != '\u{FE0F}' && !('\u{1F3FB}'..='\u{1F3FF}').contains(c))
        .collect()
}

/// The reactions `cmd_poll` also takes for an action, besides its own
/// emoji: ✅ and +1 approve, ❌ declines.
pub fn aliases(action: &str) -> &'static [&'static str] {
    match action {
        "approve" => &["\u{2705}", "+1"],
        "decline" => &["\u{274C}"],
        _ => &[],
    }
}

/// The ask/1 contract's normalization: [`normalize_reaction`], and NIP-25's
/// `""` is `+`.
fn ask_emoji(content: &str) -> String {
    match normalize_reaction(content) {
        e if e.is_empty() => "+".into(),
        e => e,
    }
}

/// What a reaction is on: its last `e` tag (NIP-25).
pub(crate) fn reacted_to(ev: &Event) -> Option<&String> {
    tag_rows(ev, "e").filter_map(|s| s.get(1)).last()
}

/// The thread root a kind 9 replies into, if it is a reply.
fn reply_root(ev: &Event) -> Option<String> {
    Message::from_event(ev).root.or_else(|| first(ev, "e"))
}

/// A watcher's ping: a kind-9 reply carrying an [`TAG_ASK_PING`] tag (any
/// value), signed by the watcher seat ([`crate::checklist::WATCHERS`], aei
/// ask-watch's key). It counts for the ask at its thread root; anyone
/// else's look-alike reply is a plain reply, and a reaction on it answers
/// nothing.
fn is_ask_ping(ev: &Event) -> bool {
    ev.kind.as_u16() == 9
        && crate::checklist::WATCHERS.contains(&ev.pubkey.to_hex().as_str())
        && reply_root(ev).is_some()
        && tag_rows(ev, TAG_ASK_PING).next().is_some()
}

/// Whether reactions on `ev` matter to the board: a note's, or an ask
/// ping's. A new one live means following its reactions too
/// ([`Board::reaction_targets`], [`tail_filters`]).
pub fn follows_reactions(ev: &Event) -> bool {
    parse_note(ev).is_some() || is_ask_ping(ev)
}

/// A control note, or None when the event isn't one.
pub fn parse_note(ev: &Event) -> Option<Note> {
    if ev.kind.as_u16() != 9 || reply_root(ev).is_some() {
        return None;
    }
    let topic = first(ev, TAG_TOPIC)?;
    let (summary, details) = split_content(&ev.content);
    Some(Note {
        id: ev.id.to_hex(),
        author: ev.pubkey.to_hex(),
        created_at: ev.created_at.as_secs(),
        topic,
        day: first(ev, TAG_DAY),
        source: first(ev, TAG_SOURCE),
        schema: first(ev, TAG_SCHEMA),
        status: first(ev, TAG_STATUS),
        actions: tag_rows(ev, TAG_ACTION)
            .filter_map(|s| match s {
                [_, name, emoji, ..] => Some(Action {
                    name: name.clone(),
                    emoji: emoji.clone(),
                }),
                _ => None,
            })
            .collect(),
        approvers: tag_rows(ev, TAG_APPROVER)
            .filter_map(|s| s.get(1).map(|p| p.to_ascii_lowercase()))
            .collect(),
        asker: first(ev, TAG_ASK_ASKER)
            .map(|p| p.to_ascii_lowercase())
            .filter(|p| {
                crate::checklist::WATCHERS.contains(&ev.pubkey.to_hex().as_str())
                    && p.len() == 64
                    && p.bytes().all(|b| b.is_ascii_hexdigit())
            }),
        media: Message::from_event(ev).media,
        summary,
        details,
    })
}

#[derive(Clone, Debug)]
struct Reaction {
    by: String,
    at: u64,
    emoji: String,
}

#[derive(Clone, Debug)]
struct Reply {
    id: String,
    by: String,
    at: u64,
    /// (status, outcome) from its `control-status` tag.
    status: Option<(String, Option<String>)>,
    /// An ask ping ([`TAG_ASK_PING`]).
    ping: bool,
    /// The watcher's stale-sweep mark (`[TAG_ASK_RELAYED, ASK_STALE]`).
    stale: bool,
    /// The watcher's card mark ([`TAG_ASK_GATE`], its first with a value):
    /// Some(false) hidden, Some(true) any other value (shown).
    card: Option<bool>,
    /// Its [`TAG_ASK_ICE`] mark (the first with a readable time), whoever
    /// signed it: who may is the ask's to say ([`Board::ice_mark`]).
    ice: Option<Ice>,
}

/// A request's status now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub status: Option<String>,
    pub outcome: Option<String>,
    /// The reply that set it, or the newer note that superseded it; None =
    /// the note's own tag.
    pub by_event: Option<String>,
}

/// One declared action and who voted for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tally {
    pub action: Action,
    pub voters: Vec<String>,
}

/// A topic on the first screen: the newest day it has a note for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopicRow {
    pub topic: String,
    pub latest_day: String,
    pub days: usize,
    pub sources: Vec<String>,
    /// Requests still open in this topic.
    pub open: usize,
}

/// Everything read from the control channel.
#[derive(Default, Debug)]
pub struct Board {
    pub channel: String,
    pub loaded: bool,
    pub error: Option<String>,
    notes: HashMap<String, Note>,
    /// note id -> reaction id -> reaction
    reactions: HashMap<String, BTreeMap<String, Reaction>>,
    /// root id -> replies
    replies: HashMap<String, Vec<Reply>>,
    /// What else each open ask's 👍 reaches, by its id, as last read
    /// ([`crate::reach::read`]).
    pub reach: HashMap<String, crate::reach::Reach>,
}

impl Board {
    pub fn new(channel: &str) -> Self {
        Board {
            channel: channel.to_string(),
            ..Default::default()
        }
    }

    /// Fold one event in. True when it changed something.
    pub fn apply(&mut self, ev: &Event) -> bool {
        match ev.kind.as_u16() {
            9 => {
                if crate::model::tag(ev, "h") != Some(self.channel.as_str()) {
                    return false;
                }
                if let Some(root) = reply_root(ev) {
                    let list = self.replies.entry(root).or_default();
                    let id = ev.id.to_hex();
                    if list.iter().any(|r| r.id == id) {
                        return false;
                    }
                    list.push(Reply {
                        id,
                        by: ev.pubkey.to_hex(),
                        at: ev.created_at.as_secs(),
                        status: tag_rows(ev, TAG_STATUS)
                            .next()
                            .and_then(|s| Some((s.get(1)?.clone(), s.get(2).cloned()))),
                        ping: is_ask_ping(ev),
                        stale: crate::checklist::WATCHERS.contains(&ev.pubkey.to_hex().as_str())
                            && tag_rows(ev, TAG_ASK_RELAYED)
                                .any(|s| s.get(1).is_some_and(|v| v == ASK_STALE)),
                        card: if crate::checklist::WATCHERS.contains(&ev.pubkey.to_hex().as_str()) {
                            // Only "hidden" hides; any other value reads as shown.
                            tag_rows(ev, TAG_ASK_GATE).find_map(|s| Some(s.get(1)? != "hidden"))
                        } else {
                            None
                        },
                        ice: tag_rows(ev, TAG_ASK_ICE).find_map(|s| {
                            Some(Ice {
                                until: s.get(1)?.parse().ok()?,
                                reason: s.get(2).cloned().unwrap_or_default(),
                            })
                        }),
                    });
                    return true;
                }
                match parse_note(ev) {
                    Some(n) => self.notes.insert(n.id.clone(), n).is_none(),
                    None => false,
                }
            }
            7 => {
                let Some(target) = reacted_to(ev) else {
                    return false;
                };
                self.reactions
                    .entry(target.clone())
                    .or_default()
                    .insert(
                        ev.id.to_hex(),
                        Reaction {
                            by: ev.pubkey.to_hex(),
                            at: ev.created_at.as_secs(),
                            emoji: normalize_reaction(&ev.content),
                        },
                    )
                    .is_none()
            }
            _ => false,
        }
    }

    pub fn note(&self, id: &str) -> Option<&Note> {
        self.notes.get(id)
    }

    pub fn note_ids(&self) -> Vec<String> {
        self.notes.keys().cloned().collect()
    }

    /// The events whose reactions the live tail follows: every note, and
    /// every ask ping reply ([`follows_reactions`]).
    pub fn reaction_targets(&self) -> Vec<String> {
        let pings = self.replies.values().flatten().filter(|r| r.ping);
        self.notes
            .keys()
            .cloned()
            .chain(pings.map(|r| r.id.clone()))
            .collect()
    }

    /// Notes that count: per (topic, day, source) the newest by created_at
    /// (then id). Notes without a day or source don't count. Every
    /// well-formed ask counts on its own ([`Note::is_ask`]): several asks
    /// from one source on one day are separate asks, not a day's note.
    pub fn latest(&self) -> Vec<&Note> {
        let mut best: HashMap<(&str, &str, &str, Option<&str>), &Note> = HashMap::new();
        for n in self.notes.values() {
            let (Some(d), Some(s)) = (n.day.as_deref(), n.source.as_deref()) else {
                continue;
            };
            let one = n.is_ask().then_some(n.id.as_str());
            let k = (n.topic.as_str(), d, s, one);
            match best.get(&k) {
                Some(b) if (b.created_at, &b.id) >= (n.created_at, &n.id) => {}
                _ => {
                    best.insert(k, n);
                }
            }
        }
        best.into_values().collect()
    }

    /// [`Board::latest`] as the pages show it: an ask only while it is
    /// open ([`Board::open_requests`]).
    fn shown(&self) -> Vec<&Note> {
        self.latest()
            .into_iter()
            .filter(|n| !n.is_ask() || self.is_open(n))
            .collect()
    }

    /// The first screen: one row per topic, by name.
    pub fn topics(&self) -> Vec<TopicRow> {
        let mut by: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>, usize)> = BTreeMap::new();
        for n in self.shown() {
            let e = by.entry(n.topic.clone()).or_default();
            e.0.insert(n.day.clone().unwrap_or_default());
            e.1.insert(n.source.clone().unwrap_or_default());
            if n.is_request() && !n.is_ask() && self.status(n).status.as_deref() == Some("open") {
                e.2 += 1;
            }
        }
        // Asks count one by one: several from a source on a day each stay
        // open until their own close rule closes them.
        for n in self.open_requests().into_iter().filter(|n| n.is_ask()) {
            by.entry(n.topic.clone()).or_default().2 += 1;
        }
        by.into_iter()
            .map(|(topic, (days, sources, open))| TopicRow {
                topic,
                latest_day: days.iter().next_back().cloned().unwrap_or_default(),
                days: days.len(),
                sources: sources.into_iter().collect(),
                open,
            })
            .collect()
    }

    /// A topic's notes, newest day first, then by source, then newest
    /// written (asks share a day and source). Asks as [`Board::shown`].
    pub fn days(&self, topic: &str) -> Vec<&Note> {
        let mut v: Vec<&Note> = self
            .shown()
            .into_iter()
            .filter(|n| n.topic == topic)
            .collect();
        v.sort_by(|a, b| {
            b.day
                .cmp(&a.day)
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)))
        });
        v
    }

    /// Who voted for each declared action: kind-7s whose emoji matches (or
    /// one of `cmd_poll`'s aliases for it), from approvers only when the
    /// note names any. One vote per pubkey.
    pub fn votes(&self, note: &Note) -> Vec<Tally> {
        let rs = self.reactions.get(&note.id);
        note.actions
            .iter()
            .map(|a| {
                let want = normalize_reaction(&a.emoji);
                let also = aliases(&a.name);
                let voters: BTreeSet<String> = rs
                    .into_iter()
                    .flat_map(|m| m.values())
                    .filter(|r| r.emoji == want || also.contains(&r.emoji.as_str()))
                    .filter(|r| note.approvers.is_empty() || note.approvers.contains(&r.by))
                    .map(|r| r.by.clone())
                    .collect();
                Tally {
                    action: a.clone(),
                    voters: voters.into_iter().collect(),
                }
            })
            .collect()
    }

    /// Reactions to the note by emoji, every one (not only votes).
    pub fn reaction_counts(&self, note: &Note) -> BTreeMap<String, usize> {
        let mut out = BTreeMap::new();
        for r in self
            .reactions
            .get(&note.id)
            .into_iter()
            .flat_map(|m| m.values())
        {
            *out.entry(r.emoji.clone()).or_default() += 1;
        }
        out
    }

    /// Take back a reaction or reply folded in before the relay answered (a
    /// vote or an ice mark sent at once), when the relay refused it or
    /// turned out not to have it.
    pub fn forget(&mut self, ev: &Event) -> bool {
        let id = ev.id.to_hex();
        if ev.kind.as_u16() == 9 {
            let Some(list) = reply_root(ev).and_then(|r| self.replies.get_mut(&r)) else {
                return false;
            };
            let had = list.len();
            list.retain(|r| r.id != id);
            return list.len() < had;
        }
        reacted_to(ev)
            .and_then(|t| self.reactions.get_mut(t))
            .is_some_and(|m| m.remove(&id).is_some())
    }

    pub fn reply_count(&self, note: &Note) -> usize {
        self.replies.get(&note.id).map_or(0, Vec::len)
    }

    /// The note that replaced a request, if any, from the same author and
    /// for the same topic and source: a newer note for its day (aei
    /// republishes the day's note on each event), or a newer request on
    /// any day (aei `cmd_poll` reads only its newest `alert_event_id`, and
    /// the 04:00 stage replaces yesterday's offer with today's). Another
    /// author's note never supersedes one.
    pub fn superseded_by(&self, note: &Note) -> Option<&Note> {
        let (Some(d), Some(s)) = (note.day.as_deref(), note.source.as_deref()) else {
            return None;
        };
        self.notes
            .values()
            .filter(|n| {
                n.author == note.author
                    && n.topic == note.topic
                    && n.source.as_deref() == Some(s)
                    && (n.day.as_deref() == Some(d) || (n.is_request() && n.day.is_some()))
                    && (n.created_at, &n.id) > (note.created_at, &note.id)
            })
            .max_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)))
    }

    /// A request's status: a `closed` reply by the author or an approver,
    /// else `superseded` (with the newer note as `by_event`) once
    /// `superseded_by` finds one, else the newest `control-status` reply,
    /// else the note's own tag. An ask follows [`Board::ask_status`].
    pub fn status(&self, note: &Note) -> Status {
        if note.is_ask() {
            return self.ask_status(note);
        }
        let newest = self
            .replies
            .get(&note.id)
            .into_iter()
            .flatten()
            .filter(|r| r.by == note.author || note.approvers.contains(&r.by))
            .filter(|r| r.status.is_some())
            .max_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
        let closed = newest.is_some_and(|r| {
            r.status
                .as_ref()
                .is_some_and(|(s, _)| s.as_str() == "closed")
        });
        if note.is_request() && !closed {
            if let Some(n) = self.superseded_by(note) {
                return Status {
                    status: Some("superseded".into()),
                    outcome: None,
                    by_event: Some(n.id.clone()),
                };
            }
        }
        match newest {
            Some(r) => {
                let (s, o) = r.status.clone().unwrap_or_default();
                Status {
                    status: Some(s),
                    outcome: o,
                    by_event: Some(r.id.clone()),
                }
            }
            None => Status {
                status: note.status.clone(),
                outcome: None,
                by_event: None,
            },
        }
    }

    /// An ask's status (ask/1; aei `ask_status`): closed at the first of an
    /// approver's reaction, any emoji, on the ask or on an ask ping in its
    /// thread (outcome: the action whose emoji it is, else
    /// [`ASK_ANSWERED`]), a `control-status
    /// closed <outcome>` reply in its thread by anyone (only #control's
    /// members can post there; lucian 9041371a: the agent working the ask's
    /// channel closes it, not only its author) except on a hurting ask, where
    /// only its author's, the watcher's or an approver's (lucian) counts:
    /// another agent's close mid-incident would stop his pings and card
    /// (aei review 2026-12-15), and on a machine ask ([`Note::machine_ask`])
    /// only chip's or an approver's counts: its job reads a close as done
    /// (aei 62936283 review); or the watcher's stale-sweep
    /// mark (outcome `stale`). Otherwise open: no other reply closes it
    /// (lucian 6bdfd0b6, 2026-12-14). Posts anywhere else, and closes dated
    /// before the note, never close it.
    fn ask_status(&self, note: &Note) -> Status {
        let approver = |by: &str| note.approvers.iter().any(|a| a == by);
        let hurting = note.ask_level() == Some(AskLevel::Hurting);
        let machine = note.machine_ask();
        let may_close = |by: &str| {
            if machine {
                return by == CHIP || approver(by);
            }
            !hurting
                || by == note.author
                || crate::checklist::WATCHERS.contains(&by)
                || approver(by)
        };
        let thread = self.replies.get(&note.id).into_iter().flatten();
        let targets = std::iter::once(&note.id).chain(thread.filter(|r| r.ping).map(|r| &r.id));
        // A close dated before the note can't be about it.
        let mut closes: Vec<(u64, &str, String)> = vec![];
        for (id, r) in targets.flat_map(|t| self.reactions.get(t)).flatten() {
            if !approver(&r.by) || r.at < note.created_at {
                continue;
            }
            let emoji = ask_emoji(&r.emoji);
            let action = note.actions.iter().find(|a| ask_emoji(&a.emoji) == emoji);
            let outcome = action.map_or(ASK_ANSWERED, |a| a.name.as_str());
            closes.push((r.at, id, outcome.into()));
        }
        for r in self.replies.get(&note.id).into_iter().flatten() {
            if r.at < note.created_at {
                continue;
            }
            let outcome = match &r.status {
                Some((s, o)) if s == "closed" && may_close(&r.by) => {
                    o.clone().unwrap_or_else(|| "closed".into())
                }
                _ if r.stale => ASK_STALE.into(),
                _ => continue,
            };
            closes.push((r.at, &r.id, outcome));
        }
        match closes.into_iter().min() {
            Some((_, id, outcome)) => Status {
                status: Some("closed".into()),
                outcome: Some(outcome),
                by_event: Some(id.to_string()),
            },
            None => Status {
                status: Some("open".into()),
                outcome: None,
                by_event: None,
            },
        }
    }

    /// Whether `me` may vote `action` on `note`, and why not.
    pub fn can_vote(&self, note: &Note, action: usize, me: &str) -> Result<(), String> {
        if !note.is_request() && !note.actions.is_empty() {
            return Err("not a request: a malformed ask".into());
        }
        if note.actions.get(action).is_none() && self.also(note, action).is_none() {
            return Err(if note.actions.is_empty() {
                "not a request: this note declares no actions".into()
            } else {
                format!("this request has {} actions", note.actions.len())
            });
        }
        let st = self.status(note);
        match st.status.as_deref() {
            None | Some("open") => {}
            Some("closed") => {
                let o = st.outcome.map(|o| format!(" ({o})")).unwrap_or_default();
                return Err(format!("the request is closed{o}"));
            }
            Some("superseded") => {
                return Err(
                    "superseded: a newer note from its source replaced this request".into(),
                );
            }
            Some(other) => return Err(format!("the request is {other}")),
        }
        let me = me.to_ascii_lowercase();
        if !note.approvers.is_empty() && !note.approvers.contains(&me) {
            return Err("only the note's approvers can vote on it".into());
        }
        // One vote per request: approve then decline would drop the offer
        // (`cmd_poll` checks decline first).
        if let Some(t) = self.votes(note).iter().find(|t| t.voters.contains(&me)) {
            return Err(format!("you already voted {}", t.action.name));
        }
        Ok(())
    }
}

// ---------- reading the channel ----------

/// The control channel's messages for the last `DAYS_BACK` days before
/// `now`, and every reaction to its notes and ask pings; with those ids
/// ([`follows_reactions`]), for the live tail of reactions (`tail_filters`).
pub async fn fetch(
    r: &crate::relay::Relay,
    channel: &str,
    now: u64,
) -> anyhow::Result<(Vec<Event>, Vec<String>)> {
    let since = now.saturating_sub(DAYS_BACK * 86_400);
    let f = json!({"kinds": [9], "#h": [channel], "since": since});
    let mut evs = r.query_all_at_most(f, 5000).await?;
    let ids = reaction_ids(&evs);
    for chunk in ids.chunks(100) {
        evs.extend(
            r.query_all_at_most(json!({"kinds": [7], "#e": chunk}), 5000)
                .await?,
        );
    }
    Ok((evs, ids))
}

/// Whether `evs`, as read from the relay, have what was sent: that reply
/// (an ice mark), or that person's emoji on that target.
pub fn has_sent(evs: &[Event], ev: &Event) -> bool {
    if ev.kind.as_u16() == 9 {
        return evs.iter().any(|e| e.id == ev.id);
    }
    let same = |e: &Event| (e.kind, e.pubkey, normalize_reaction(&e.content));
    evs.iter()
        .any(|e| same(e) == same(ev) && reacted_to(e) == reacted_to(ev))
}

/// The ids among `evs` whose reactions to read: notes and ask pings.
fn reaction_ids(evs: &[Event]) -> Vec<String> {
    evs.iter()
        .filter(|e| follows_reactions(e))
        .map(|e| e.id.to_hex())
        .collect()
}

/// The live tail: new messages in the channel, and reactions to `notes`
/// (notes and ask pings: [`Board::reaction_targets`]). The reactions' filter
/// names the channel too: without it the relay sends none, since they
/// belong to their target's channel. No `since`: the relay holds a live
/// event's own date to it, and a vote is dated at the tap, maybe before the
/// tail was last asked for (or by a slower clock). `limit` 0 is no history.
pub fn tail_filters(channel: &str, notes: &[String]) -> Vec<Value> {
    let mut filters = vec![json!({"kinds": [9], "#h": [channel], "limit": 0})];
    if !notes.is_empty() {
        filters.push(json!({"kinds": [7], "#h": [channel], "#e": notes, "limit": 0}));
    }
    filters
}

// ---------- charts ----------

/// Every day from `first` to `last`, both included (YYYY-MM-DD).
pub fn day_range(first: &str, last: &str) -> Vec<String> {
    let parse = |d: &str| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok();
    let (Some(mut d), Some(end)) = (parse(first), parse(last)) else {
        return vec![];
    };
    let mut out = vec![];
    while d <= end && out.len() < 3660 {
        out.push(d.format("%Y-%m-%d").to_string());
        match d.succ_opt() {
            Some(n) => d = n,
            None => break,
        }
    }
    out
}

/// One line on a chart: a value per day (None = no note that day, a gap)
/// and the reference line, if there is one.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub label: String,
    pub points: Vec<Option<f64>>,
    pub baseline: Option<f64>,
}

impl Series {
    /// Runs of days with a value, as (day index, value), so a gap is drawn
    /// as a break in the line rather than a zero.
    pub fn segments(&self) -> Vec<Vec<(f64, f64)>> {
        let mut out: Vec<Vec<(f64, f64)>> = vec![];
        let mut run = vec![];
        for (i, p) in self.points.iter().enumerate() {
            match p {
                Some(v) => run.push((i as f64, *v)),
                None if !run.is_empty() => out.push(std::mem::take(&mut run)),
                None => {}
            }
        }
        if !run.is_empty() {
            out.push(run);
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Tokens,
    Pct,
    /// A plain count (runs, problems, events, notes).
    Count,
    /// A rate with no unit of its own (value per M tokens): 2 significant
    /// digits.
    Ratio,
}

/// A trend chart: x = day, one series per entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub title: String,
    pub unit: Unit,
    pub series: Vec<Series>,
}

/// A trend chart's spec: (title, unit, [(details key, series label)]).
pub type Trend = (&'static str, Unit, &'static [(&'static str, &'static str)]);

/// The flat hooks/1 metrics charted day by day.
pub const HOOKS_TRENDS: &[Trend] = &[
    (
        "Peak context",
        Unit::Tokens,
        &[
            ("peak_context_subagent_tokens", "subagent"),
            ("peak_context_main_tokens", "main"),
        ],
    ),
    (
        "Spend above 300k",
        Unit::Pct,
        &[("share_spend_above_300k_pct", "share")],
    ),
    (
        "Ramp after handoff",
        Unit::Tokens,
        &[("ramp_after_handoff_median_tokens", "median")],
    ),
    (
        "Cost per useful call",
        Unit::Tokens,
        &[("cost_per_useful_call_tokens", "tokens")],
    ),
    (
        "Weighted spend",
        Unit::Tokens,
        &[("weighted_spend_tokens", "input-eq")],
    ),
];

/// The flow/1 rates, stacked top to bottom on one day axis.
pub const FLOW_TRENDS: &[Trend] = &[
    (
        "Value per M tokens",
        Unit::Ratio,
        &[("value_per_mtok", "value/Mtok")],
    ),
    (
        "Value per size point",
        Unit::Ratio,
        &[("value_per_size", "value/size")],
    ),
    (
        "Size per M tokens",
        Unit::Ratio,
        &[("size_per_mtok", "size/Mtok")],
    ),
];

/// The 2026-10-19 report's flag: a recommended reset this far off its
/// threshold is flagged, and a hooks metric this much worse than its
/// baseline is drawn as a flag.
pub const FLAG_PCT: f64 = 20.0;
/// A hooks metric this much worse than its baseline is drawn as a page.
pub const PAGE_PCT: f64 = 50.0;
/// Open requests the terminal overview's strip shows (and j k can pick);
/// the phone's lists them all.
pub const STRIP_MAX: usize = 3;
/// Days in an overview sparkline, today included.
pub const SPARK_DAYS: usize = 14;
/// The topics producers write (aei `wiki/architecture/control-notes.md`).
/// They always get a tile, dim until their first note.
pub const KNOWN_TOPICS: &[&str] = &["hooks", "upgrade", "converge", "fleet-audit"];

/// The days a chart spans: every day from the source's first note in the
/// topic to its last, gaps included.
pub fn chart_days(notes: &[&Note]) -> Vec<String> {
    // A malformed day (a hand-built event) mustn't blank the whole range.
    let days: BTreeSet<&str> = notes
        .iter()
        .filter_map(|n| n.day.as_deref())
        .filter(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok())
        .collect();
    match (days.iter().next(), days.iter().next_back()) {
        (Some(a), Some(b)) => day_range(a, b),
        _ => vec![],
    }
}

/// One source's notes that count in `current`'s topic with `schema`: its
/// chart days, and each day's details.
fn schema_days<'a>(
    board: &'a Board,
    source: &str,
    current: &Note,
    schema: &str,
) -> (Vec<String>, HashMap<&'a str, &'a Value>) {
    let notes: Vec<&Note> = board
        .days(&current.topic)
        .into_iter()
        .filter(|n| n.source.as_deref() == Some(source) && n.schema.as_deref() == Some(schema))
        .collect();
    let by_day = notes
        .iter()
        .filter_map(|n| Some((n.day.as_deref()?, n.details.as_ref().ok()?)))
        .collect();
    (chart_days(&notes), by_day)
}

/// The flat charts of `trends`, a point per day from each day's details
/// (a missing day or a missing or non-number value is a gap); baselines
/// from `base[key]` when given.
fn flat_charts(
    trends: &[Trend],
    days: &[String],
    by_day: &HashMap<&str, &Value>,
    base: Option<&Value>,
) -> Vec<Chart> {
    trends
        .iter()
        .map(|(title, unit, keys)| Chart {
            title: title.to_string(),
            unit: *unit,
            series: keys
                .iter()
                .map(|(key, label)| Series {
                    label: label.to_string(),
                    points: days
                        .iter()
                        .map(|d| by_day.get(d.as_str()).and_then(|v| v[*key].as_f64()))
                        .collect(),
                    baseline: base.and_then(|b| b[*key].as_f64()),
                })
                .collect(),
        })
        .collect()
}

/// hooks/1 trend charts for one source, from the notes that count. The
/// baselines come from `current` (the note on screen).
pub fn hooks_charts(board: &Board, source: &str, current: &Note) -> (Vec<String>, Vec<Chart>) {
    let (days, by_day) = schema_days(board, source, current, "hooks/1");
    let base = current.details.as_ref().ok().map(|d| &d["baseline"]);
    let mut charts = flat_charts(HOOKS_TRENDS, &days, &by_day, base);
    // Reset vs threshold: each whole-type row's recommended reset, with its
    // threshold as the reference line.
    let types: BTreeSet<String> = current
        .details
        .as_ref()
        .ok()
        .and_then(|d| d["agent_types"].as_array())
        .into_iter()
        .flatten()
        .filter(|r| r["repo"].is_null())
        .filter_map(|r| r["agent_type"].as_str().map(str::to_string))
        .collect();
    let row = |v: &Value, t: &str| -> Option<Value> {
        v["agent_types"]
            .as_array()?
            .iter()
            .find(|r| r["repo"].is_null() && r["agent_type"].as_str() == Some(t))
            .cloned()
    };
    if !types.is_empty() {
        charts.push(Chart {
            title: "Reset vs threshold".into(),
            unit: Unit::Tokens,
            series: types
                .iter()
                .map(|t| Series {
                    label: t.clone(),
                    points: days
                        .iter()
                        .map(|d| {
                            by_day
                                .get(d.as_str())
                                .and_then(|v| row(v, t))
                                .and_then(|r| r["recommended"].as_f64())
                        })
                        .collect(),
                    baseline: current
                        .details
                        .as_ref()
                        .ok()
                        .and_then(|v| row(v, t))
                        .and_then(|r| r["threshold"].as_f64()),
                })
                .collect(),
        });
    }
    (days, charts)
}

/// Each day's hooks status (`ok`, `partial`, `dead`), None for a gap.
pub fn hooks_status_strip(
    board: &Board,
    source: &str,
    current: &Note,
) -> Vec<(String, Option<String>)> {
    let notes: Vec<&Note> = board
        .days(&current.topic)
        .into_iter()
        .filter(|n| n.source.as_deref() == Some(source))
        .collect();
    let by_day: HashMap<&str, &Note> = notes
        .iter()
        .filter_map(|n| Some((n.day.as_deref()?, *n)))
        .collect();
    chart_days(&notes)
        .into_iter()
        .map(|d| {
            let s = by_day
                .get(d.as_str())
                .and_then(|n| n.details.as_ref().ok())
                .and_then(|v| v["status"].as_str())
                .map(str::to_string);
            (d, s)
        })
        .collect()
}

/// Tokens as people read them: 767k, 1.2M, 950.
pub fn short_tokens(v: f64) -> String {
    let a = v.abs();
    if a >= 1e6 {
        format!("{:.1}M", v / 1e6)
    } else if a >= 1e4 {
        format!("{:.0}k", v / 1e3)
    } else if a >= 1e3 {
        format!("{:.1}k", v / 1e3)
    } else {
        format!("{v:.0}")
    }
}

/// A value as people read it in its unit: 767k, 42%, 3, 2.5.
pub fn value_label(v: f64, unit: Unit) -> String {
    match unit {
        Unit::Tokens => short_tokens(v),
        Unit::Pct => format!("{v:.0}%"),
        Unit::Count if v.fract() == 0.0 => format!("{v:.0}"),
        Unit::Count => format!("{v:.1}"),
        Unit::Ratio => two_digits(v),
    }
}

/// A number to 2 significant digits: 0.034, 1.2, 12, 120, then 1.2k
/// 12k 1.2M and 1.2e-4 below 0.001, so an axis label stays short.
fn two_digits(v: f64) -> String {
    if !v.is_finite() {
        return "-".into();
    }
    if v == 0.0 {
        return "0".into();
    }
    let mag = |x: f64| x.abs().log10().floor() as i32;
    if v.abs() < 1e-3 {
        return format!("{v:.1e}");
    }
    let p = 10f64.powi(mag(v) - 1);
    let r = (v / p).round() * p;
    if r.abs() >= 1e3 {
        return short_tokens(r);
    }
    let decimals = (1 - mag(r)).clamp(0, 3) as usize;
    format!("{r:.decimals$}")
}

// ---------- flow/1 ----------

/// flow/1 trend charts for one source, from the notes that count: value
/// per M tokens, value per size point, size per M tokens. No baselines.
pub fn flow_charts(board: &Board, source: &str, current: &Note) -> (Vec<String>, Vec<Chart>) {
    let (days, by_day) = schema_days(board, source, current, "flow/1");
    let charts = flat_charts(FLOW_TRENDS, &days, &by_day, None);
    (days, charts)
}

/// The most items a flow/1 note lists, and the longest item text.
pub const FLOW_ITEMS_MAX: usize = 60;
pub const FLOW_TEXT_MAX: usize = 80;

/// One flow/1 item as the table shows it; "-" where the details lack it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowItem {
    pub text: String,
    pub size: String,
    /// The value, with the bet in brackets when it differs: `10 (bet 3)`.
    pub value: String,
    pub tokens: String,
    pub value_per_size: String,
    pub size_per_mtok: String,
}

/// A size or value point as people read it; "-" when it isn't a number.
fn points_label(v: Option<f64>) -> String {
    v.map_or_else(|| "-".into(), |v| value_label(v, Unit::Count))
}

/// The value with its bet in brackets when the bet differs (`10 (bet 3)`,
/// `- (bet 3)` before the value is scored); "-" when neither is known.
pub fn bet_label(value: Option<f64>, bet: Option<f64>) -> String {
    match bet {
        Some(b) if value != Some(b) => {
            format!("{} (bet {})", points_label(value), points_label(Some(b)))
        }
        _ => points_label(value),
    }
}

/// A flow/1 note's totals as (label, value): the window, size and value
/// points, tokens and the three rates; "-" where the details lack one.
pub fn flow_totals(d: &Value) -> Vec<(&'static str, String)> {
    let num = |k: &str, f: &dyn Fn(f64) -> String| d[k].as_f64().map_or_else(|| "-".into(), f);
    let count = |v| value_label(v, Unit::Count);
    let ratio = |v| value_label(v, Unit::Ratio);
    vec![
        ("window days", num("window_days", &count)),
        ("size", num("points", &count)),
        ("value", num("value", &count)),
        ("tokens", num("tokens", &short_tokens)),
        ("value/Mtok", num("value_per_mtok", &ratio)),
        ("value/size", num("value_per_size", &ratio)),
        ("size/Mtok", num("size_per_mtok", &ratio)),
    ]
}

/// A flow/1 note's items, newest first as written, at most FLOW_ITEMS_MAX.
/// A missing or mistyped field reads "-"; a per-item rate needs both
/// sides and a nonzero divisor.
pub fn flow_items(details: &Value) -> Vec<FlowItem> {
    let Some(items) = details["items"].as_array() else {
        return vec![];
    };
    items
        .iter()
        .take(FLOW_ITEMS_MAX)
        .map(|it| {
            let size = it["size"].as_f64();
            let value = it["value"].as_f64();
            let tokens = it["tokens"].as_f64();
            let ratio = |a: Option<f64>, b: Option<f64>| match (a, b) {
                (Some(a), Some(b)) if b != 0.0 => value_label(a / b, Unit::Ratio),
                _ => "-".into(),
            };
            let text = match it["text"].as_str() {
                Some(t) if !t.trim().is_empty() => {
                    // One line: a newline or tab mustn't break the table.
                    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
                    if t.chars().count() > FLOW_TEXT_MAX {
                        let mut c: String = t.chars().take(FLOW_TEXT_MAX - 1).collect();
                        c.push('…');
                        c
                    } else {
                        t
                    }
                }
                _ => "-".into(),
            };
            FlowItem {
                text,
                size: points_label(size),
                value: bet_label(value, it["value_bet"].as_f64()),
                tokens: tokens.map_or_else(|| "-".into(), short_tokens),
                value_per_size: ratio(value, size),
                size_per_mtok: ratio(size, tokens.map(|t| t / 1e6)),
            }
        })
        .collect()
}

// ---------- the overview ----------

/// A topic's state on the overview: no note (dim), ok (green), warn
/// (amber), page (red). Ordered so the worst is the max.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Health {
    NoNote,
    Ok,
    Warn,
    Page,
}

/// What a note says about its topic. The details' `status` decides
/// (hooks/1 ok partial dead, converge/1 applied clean running held failed,
/// fleet-audit/1 ok partial failed, upgrade/1's events); a status this
/// doesn't know is a warn, and an open request is at least a warn.
pub fn note_health(board: &Board, note: &Note) -> Health {
    let open = note.is_request() && board.status(note).status.as_deref() == Some("open");
    let base = match &note.details {
        Err(_) => Health::Warn,
        Ok(d) => match d["status"].as_str() {
            None => Health::Ok,
            Some(
                "ok" | "clean" | "applied" | "running" | "rolled" | "followup_done" | "notice"
                | "declined" | "dropped" | "closed",
            ) => Health::Ok,
            Some(
                "dead" | "failed" | "fail" | "page" | "stage_failed" | "apply_failed"
                | "rolled_back" | "followup_failed",
            ) => Health::Page,
            Some(_) => Health::Warn,
        },
    };
    if open { base.max(Health::Warn) } else { base }
}

/// The number a topic's sparkline draws, one per day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyMetric {
    /// The details key; None counts the day's notes.
    pub key: Option<&'static str>,
    pub label: &'static str,
    pub unit: Unit,
    /// Sources on one day: the mean (a rate) or the sum (a count).
    pub mean: bool,
}

/// Each schema's key metric: hooks cost per useful call; converge held
/// runs (the runs that wait on a human); fleet-audit problems; upgrade has
/// no one number, so its events; flow value per M tokens. Anything else:
/// notes that day.
pub fn key_metric(schema: Option<&str>) -> KeyMetric {
    let (key, label, unit, mean) = match schema {
        Some("hooks/1") => (
            Some("cost_per_useful_call_tokens"),
            "cost/call",
            Unit::Tokens,
            true,
        ),
        Some("converge/1") => (Some("held_n"), "held", Unit::Count, false),
        Some("fleet-audit/1") => (Some("problems_n"), "problems", Unit::Count, false),
        Some("upgrade/1") => (Some("events_n"), "events", Unit::Count, false),
        Some("flow/1") => (Some("value_per_mtok"), "value/Mtok", Unit::Ratio, true),
        _ => (None, "notes", Unit::Count, false),
    };
    KeyMetric {
        key,
        label,
        unit,
        mean,
    }
}

/// One topic's tile on the overview.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub topic: String,
    pub health: Health,
    /// The first line of the worst note on the newest day, or "no note".
    pub line: String,
    pub latest_day: Option<String>,
    pub sources: Vec<String>,
    pub metric: KeyMetric,
    /// SPARK_DAYS values, oldest first, ending today; None = no value.
    pub spark: Vec<Option<f64>>,
    /// Requests still open in this topic.
    pub open: usize,
}

/// A summary's first line as a one-liner: no markdown heading or emphasis.
pub fn one_liner(summary: &str) -> String {
    let l = summary
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    l.trim_start_matches('#')
        .trim()
        .replace("**", "")
        .replace('`', "")
}

/// The days ending `today`, `n` of them, oldest first.
pub fn days_ending(today: &str, n: usize) -> Vec<String> {
    let Ok(end) = chrono::NaiveDate::parse_from_str(today, "%Y-%m-%d") else {
        return vec![];
    };
    let start = end - chrono::Days::new(n.saturating_sub(1) as u64);
    day_range(&start.format("%Y-%m-%d").to_string(), today)
}

impl Board {
    /// The overview's tiles: the known topics in their order, then any
    /// other topic by name. `today` ends the sparklines (YYYY-MM-DD).
    pub fn tiles(&self, today: &str) -> Vec<Tile> {
        let latest = self.shown();
        let mut names: Vec<String> = KNOWN_TOPICS.iter().map(|s| s.to_string()).collect();
        let others: BTreeSet<&str> = latest
            .iter()
            .map(|n| n.topic.as_str())
            .filter(|t| !KNOWN_TOPICS.contains(t))
            .collect();
        names.extend(others.into_iter().map(str::to_string));
        let window = days_ending(today, SPARK_DAYS);
        names
            .into_iter()
            .map(|topic| {
                let notes: Vec<&Note> = latest
                    .iter()
                    .copied()
                    .filter(|n| n.topic == topic)
                    .collect();
                let latest_day = notes.iter().filter_map(|n| n.day.clone()).max();
                let mut newest: Vec<&Note> = notes
                    .iter()
                    .copied()
                    .filter(|n| n.day == latest_day)
                    .collect();
                newest.sort_by(|a, b| {
                    a.source
                        .cmp(&b.source)
                        .then_with(|| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)))
                });
                // The worst note speaks for the day; the first source on a
                // tie, then the newest written (asks share a day and source).
                let worst = newest
                    .iter()
                    .copied()
                    .rev()
                    .max_by_key(|n| note_health(self, n));
                let health = worst.map_or(Health::NoNote, |n| note_health(self, n));
                let line = worst.map_or_else(|| "no note".to_string(), |n| one_liner(&n.summary));
                let schema = worst.and_then(|n| n.schema.as_deref());
                let metric = key_metric(schema);
                let spark = window
                    .iter()
                    .map(|d| {
                        let day: Vec<&Note> = notes
                            .iter()
                            .copied()
                            .filter(|n| n.day.as_deref() == Some(d.as_str()))
                            .collect();
                        let Some(key) = metric.key else {
                            return (!day.is_empty()).then_some(day.len() as f64);
                        };
                        let vals: Vec<f64> = day
                            .iter()
                            .filter_map(|n| n.details.as_ref().ok()?[key].as_f64())
                            .collect();
                        if vals.is_empty() {
                            return None;
                        }
                        let sum: f64 = vals.iter().sum();
                        Some(if metric.mean {
                            sum / vals.len() as f64
                        } else {
                            sum
                        })
                    })
                    .collect();
                let sources: BTreeSet<String> =
                    newest.iter().filter_map(|n| n.source.clone()).collect();
                let open = self
                    .open_requests()
                    .iter()
                    .filter(|n| n.topic == topic)
                    .count();
                // An open request from any day keeps the tile at least amber.
                let health = if open > 0 {
                    health.max(Health::Warn)
                } else {
                    health
                };
                Tile {
                    topic,
                    health,
                    line,
                    latest_day,
                    sources: sources.into_iter().collect(),
                    metric,
                    spark,
                    open,
                }
            })
            .collect()
    }

    /// Requests still open, newest first: not closed, and not superseded
    /// (`superseded_by`) by a newer note for their day or a newer request
    /// from the same author, topic and source. An ask is open until its own
    /// close rule closes it ([`Board::ask_status`]); a malformed one is no
    /// request ([`Note::is_request`]).
    pub fn open_requests(&self) -> Vec<&Note> {
        let mut v: Vec<&Note> = self
            .notes
            .values()
            .filter(|n| n.is_request() && self.is_open(n))
            .collect();
        v.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        v
    }

    /// The open requests on lucian's card: open ([`Board::open_requests`])
    /// and neither hidden by the ask manager ([`Board::hidden`]) nor on ice
    /// at `now` ([`Board::on_ice`]). By level
    /// (hurting first, fyi last; a request that is no ask counts as
    /// waiting), then newest first. The Control strips and the Needs rows
    /// read these.
    pub fn card_requests(&self, now: u64) -> Vec<&Note> {
        let mut v = self.open_requests();
        v.retain(|n| !self.hidden(n) && self.on_ice(n, now).is_none());
        // Newest first already; the sort is stable.
        v.sort_by_key(|n| std::cmp::Reverse(n.ask_level().unwrap_or(AskLevel::Waiting)));
        v
    }

    /// Whether the ask manager's newest card mark on the note
    /// ([`TAG_ASK_GATE`], the watcher's) took it off lucian's card. The
    /// note stays open; only the card (the Needs rows) leaves it out, as
    /// aei ask-watch `Board.card_asks` and ask-push do.
    pub fn hidden(&self, n: &Note) -> bool {
        self.replies
            .get(&n.id)
            .into_iter()
            .flatten()
            .filter_map(|r| Some(((r.at, &r.id), r.card?)))
            .max_by(|a, b| a.0.cmp(&b.0))
            .is_some_and(|(_, shown)| !shown)
    }

    /// The ice mark that counts on an ask: its newest by an approver or the
    /// watcher.
    fn ice_mark(&self, n: &Note) -> Option<(u64, &Ice)> {
        self.replies
            .get(&n.id)
            .filter(|_| n.is_ask())?
            .iter()
            .filter(|r| {
                n.approvers.contains(&r.by) || crate::checklist::WATCHERS.contains(&r.by.as_str())
            })
            .filter_map(|r| Some(((r.at, &r.id), r.ice.as_ref()?)))
            .max_by(|a, b| a.0.cmp(&b.0))
            .map(|((at, _), ice)| (at, ice))
    }

    /// An ask's ice at `now` ([`TAG_ASK_ICE`]); None when it isn't on ice.
    pub fn on_ice(&self, n: &Note, now: u64) -> Option<&Ice> {
        self.ice_mark(n).map(|(_, i)| i).filter(|i| i.until > now)
    }

    /// The asks on ice at `now`, the soonest back first: open and not
    /// hidden, so each is on the card again once its ice ends.
    pub fn iced(&self, now: u64) -> Vec<(&Note, &Ice)> {
        let mut v: Vec<(&Note, &Ice)> = self
            .open_requests()
            .into_iter()
            .filter(|n| !self.hidden(n))
            .filter_map(|n| Some((n, self.on_ice(n, now)?)))
            .collect();
        v.sort_by_key(|(_, i)| i.until);
        v
    }

    /// Whether some ice ended in the `secs` before `now`: a screen drawn
    /// before that is due again.
    pub fn ice_ended(&self, secs: u64, now: u64) -> bool {
        self.replies
            .values()
            .flatten()
            .filter_map(|r| r.ice.as_ref())
            .any(|i| i.until <= now && i.until > now.saturating_sub(secs))
    }

    /// Whether `me` may put the note on ice or take it off, and why not.
    pub fn can_ice(&self, n: &Note, me: &str) -> Result<(), String> {
        if !n.is_ask() {
            return Err("only asks go on ice".into());
        }
        if !self.is_open(n) {
            return Err("the ask is closed".into());
        }
        if !n.approvers.contains(&me.to_ascii_lowercase()) {
            return Err("only the ask's approver can put it on ice".into());
        }
        Ok(())
    }

    /// The reply that puts the ask on ice, or takes it off (`ice.until` 0):
    /// dated `now`, or a second after the mark it replaces, so that two in
    /// one second don't tie.
    pub fn ice_reply(
        &self,
        id: &str,
        ice: &Ice,
        me: &str,
        now: u64,
    ) -> Result<EventBuilder, String> {
        let n = self.note(id).ok_or("that ask isn't loaded")?;
        self.can_ice(n, me)?;
        // Later than that the ask is past what [`fetch`] reads: it would
        // never come back.
        let last = n.created_at + (DAYS_BACK - 1) * 86_400;
        if ice.until > last {
            let day = crate::ice::day(last, now);
            return Err(format!("{day} is the latest this ask can come back"));
        }
        let err = |e: &dyn std::fmt::Display| e.to_string();
        let root = nostr::EventId::from_hex(id).map_err(|e| err(&e))?;
        let thread = buzz_sdk::ThreadRef {
            root_event_id: root,
            parent_event_id: root,
        };
        let channel = uuid::Uuid::parse_str(&self.channel).map_err(|e| err(&e))?;
        let label = ice.label(now);
        let text = label[..1].to_uppercase() + &label[1..];
        let tag = Tag::parse([TAG_ASK_ICE, &ice.until.to_string(), &ice.reason]);
        let after = self.ice_mark(n).map_or(0, |(at, _)| at + 1);
        buzz_sdk::build_message(channel, &text, Some(&thread), &[], false, &[], &[])
            .map(|b| b.custom_created_at(Timestamp::from(now.max(after))))
            .map_err(|e| err(&e))
            .and_then(|b| Ok(b.tags([tag.map_err(|e| err(&e))?])))
    }

    /// Open ([`Board::status`]).
    fn is_open(&self, n: &Note) -> bool {
        self.status(n).status.as_deref() == Some("open")
    }

    /// The newest hooks/1 note (newest day, then newest written).
    pub fn newest_hooks(&self) -> Option<&Note> {
        self.latest()
            .into_iter()
            .filter(|n| n.schema.as_deref() == Some("hooks/1") && n.details.is_ok())
            .max_by(|a, b| (&a.day, a.created_at, &a.id).cmp(&(&b.day, b.created_at, &b.id)))
    }
}

/// How a delta reads: plain, better than the baseline (green), a flag
/// (amber) or a page (red). A flag is never green.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Better,
    Flag,
    Page,
}

/// The tone of `value` against `baseline` where lower is better (every
/// hooks/1 metric). `flagged` is the report's own flag when it has one
/// (agent types); otherwise worse by more than FLAG_PCT is a flag and by
/// more than PAGE_PCT a page.
pub fn delta_tone(value: f64, baseline: Option<f64>, flagged: Option<bool>) -> Tone {
    let Some(b) = baseline.filter(|b| *b != 0.0) else {
        return if flagged == Some(true) {
            Tone::Flag
        } else {
            Tone::Plain
        };
    };
    let rel = (value - b) / b.abs() * 100.0;
    match flagged {
        Some(true) => Tone::Flag,
        Some(false) if rel < 0.0 => Tone::Better,
        Some(false) => Tone::Plain,
        None if rel > PAGE_PCT => Tone::Page,
        None if rel > FLAG_PCT => Tone::Flag,
        None if rel < 0.0 => Tone::Better,
        None => Tone::Plain,
    }
}

/// The delta as people read it: percent off the baseline, or points for a
/// percentage.
pub fn delta_label(value: f64, baseline: f64, unit: Unit) -> String {
    match unit {
        Unit::Pct => format!("{:+.0}pt", value - baseline),
        _ if baseline == 0.0 => String::new(),
        _ => format!("{:+.0}%", (value - baseline) / baseline.abs() * 100.0),
    }
}

/// A hooks metric as a gauge: value, baseline, delta tone and the last
/// SPARK_DAYS days of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Gauge {
    pub title: String,
    pub value: f64,
    pub baseline: Option<f64>,
    pub unit: Unit,
    /// A side note, e.g. the sample size.
    pub aside: Option<String>,
    pub tone: Tone,
    pub spark: Vec<Option<f64>>,
}

/// The hooks/1 gauges, in reading order: (title, key, unit, sample-size key).
pub const HOOKS_GAUGES: &[(&str, &str, Unit, Option<&str>)] = &[
    (
        "peak subagent",
        "peak_context_subagent_tokens",
        Unit::Tokens,
        None,
    ),
    ("peak main", "peak_context_main_tokens", Unit::Tokens, None),
    ("spend >300k", "share_spend_above_300k_pct", Unit::Pct, None),
    (
        "ramp after handoff",
        "ramp_after_handoff_median_tokens",
        Unit::Tokens,
        Some("ramp_after_handoff_n"),
    ),
    (
        "cost / useful call",
        "cost_per_useful_call_tokens",
        Unit::Tokens,
        None,
    ),
];

/// The gauges for `current` (a hooks/1 note): the flat metrics against
/// their baselines, then each agent type's recommended reset against its
/// threshold. Sparklines end on the note's day, same source.
pub fn hooks_gauges(board: &Board, current: &Note) -> Vec<Gauge> {
    let Ok(d) = current.details.as_ref() else {
        return vec![];
    };
    let by_day: HashMap<String, &Value> = board
        .latest()
        .into_iter()
        .filter(|n| {
            n.topic == current.topic
                && n.source == current.source
                && n.schema.as_deref() == Some("hooks/1")
        })
        .filter_map(|n| Some((n.day.clone()?, n.details.as_ref().ok()?)))
        .collect();
    let window = days_ending(current.day.as_deref().unwrap_or(""), SPARK_DAYS);
    let spark = |f: &dyn Fn(&Value) -> Option<f64>| -> Vec<Option<f64>> {
        window
            .iter()
            .map(|day| by_day.get(day).and_then(|v| f(v)))
            .collect()
    };
    let mut out = vec![];
    for (title, key, unit, n) in HOOKS_GAUGES {
        let Some(value) = d[*key].as_f64() else {
            continue;
        };
        let baseline = d["baseline"][*key].as_f64();
        out.push(Gauge {
            title: title.to_string(),
            value,
            baseline,
            unit: *unit,
            aside: n.and_then(|k| d[k].as_u64()).map(|n| format!("n={n}")),
            tone: delta_tone(value, baseline, None),
            spark: spark(&|v| v[*key].as_f64()),
        });
    }
    let whole = |v: &Value, t: &str| -> Option<Value> {
        v["agent_types"]
            .as_array()?
            .iter()
            .find(|r| r["repo"].is_null() && r["agent_type"].as_str() == Some(t))
            .cloned()
    };
    let types: Vec<String> = d["agent_types"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["repo"].is_null())
        .filter_map(|r| r["agent_type"].as_str().map(str::to_string))
        .collect();
    for t in types {
        let Some(r) = whole(d, &t) else { continue };
        let Some(value) = r["recommended"].as_f64() else {
            continue;
        };
        let baseline = r["threshold"].as_f64();
        out.push(Gauge {
            title: format!("{t} reset"),
            value,
            baseline,
            unit: Unit::Tokens,
            aside: r["n"].as_u64().map(|n| format!("n={n}")),
            tone: delta_tone(value, baseline, Some(r["flagged"].as_bool() == Some(true))),
            spark: spark(&|v| whole(v, &t)?["recommended"].as_f64()),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
    use serde_json::json;

    const CH: &str = "ee7289a1-e875-43fd-9fdb-42aa5451be05";

    fn ev(keys: &Keys, kind: u16, content: &str, tags: &[&[&str]], at: u64) -> Event {
        EventBuilder::new(Kind::Custom(kind), content)
            .tags(tags.iter().map(|t| Tag::parse(t.iter().copied()).unwrap()))
            .custom_created_at(Timestamp::from(at))
            .sign_with_keys(keys)
            .unwrap()
    }

    fn details(peak: u64) -> Value {
        json!({
            "status": "ok",
            "peak_context_subagent_tokens": peak,
            "peak_context_main_tokens": 604000,
            "share_spend_above_300k_pct": 42,
            "ramp_after_handoff_median_tokens": 108000,
            "cost_per_useful_call_tokens": 55100,
            "weighted_spend_tokens": 157100000,
            "baseline": {"peak_context_subagent_tokens": 612000, "peak_context_main_tokens": 432000,
                "share_spend_above_300k_pct": 41, "ramp_after_handoff_median_tokens": 79000,
                "cost_per_useful_call_tokens": 75200},
            "agent_types": [
                {"agent_type": "builder", "repo": null, "recommended": 161000, "threshold": 250000, "flagged": true},
                {"agent_type": "builder", "repo": "aei", "recommended": 183000, "threshold": 250000, "flagged": true}
            ]
        })
    }

    fn note(keys: &Keys, day: &str, source: &str, at: u64, d: &Value, extra: &[&[&str]]) -> Event {
        let content = format!("Summary for {day}.\n\n{DETAILS_FENCE}\n{d:#}\n```");
        let mut tags: Vec<&[&str]> = vec![
            &["h", CH],
            &["t", "control"],
            &[TAG_TOPIC, "hooks"],
            &[TAG_SCHEMA, "hooks/1"],
        ];
        let dt = [TAG_DAY, day];
        let st = [TAG_SOURCE, source];
        tags.push(&dt);
        tags.push(&st);
        tags.extend_from_slice(extra);
        ev(keys, 9, &content, &tags, at)
    }

    #[test]
    fn parses_a_note() {
        let k = Keys::generate();
        let e = note(
            &k,
            "2026-10-21",
            "build-box",
            100,
            &details(767000),
            &[
                &[TAG_ACTION, "approve", "👍"],
                &[TAG_APPROVER, "ABCDEF"],
                &[TAG_STATUS, "open"],
                &[
                    "imeta",
                    "url https://m.example/a.png",
                    "m image/png",
                    "dim 10x20",
                ],
            ],
        );
        let n = parse_note(&e).unwrap();
        assert_eq!(n.topic, "hooks");
        assert_eq!(n.day.as_deref(), Some("2026-10-21"));
        assert_eq!(n.source.as_deref(), Some("build-box"));
        assert_eq!(n.schema.as_deref(), Some("hooks/1"));
        assert_eq!(n.summary, "Summary for 2026-10-21.");
        assert_eq!(
            n.details.as_ref().unwrap()["peak_context_subagent_tokens"],
            767000
        );
        assert_eq!(
            n.actions,
            vec![Action {
                name: "approve".into(),
                emoji: "👍".into()
            }]
        );
        assert_eq!(n.approvers, vec!["abcdef".to_string()]);
        assert_eq!(n.status.as_deref(), Some("open"));
        assert_eq!(n.media[0].url, "https://m.example/a.png");
        assert!(n.is_request());
        // A reply, or a message without a topic, is not a note.
        let r = ev(
            &k,
            9,
            "hi",
            &[
                &["h", CH],
                &["e", &n.id, "", "reply"],
                &[TAG_TOPIC, "hooks"],
            ],
            101,
        );
        assert!(parse_note(&r).is_none());
        assert!(parse_note(&ev(&k, 9, "hi", &[&["h", CH]], 1)).is_none());
    }

    #[test]
    fn details_errors_and_fence_rules() {
        let (s, d) = split_content("just text");
        assert_eq!(s, "just text");
        assert!(d.unwrap_err().contains("no control-details"));
        let (_, d) = split_content(&format!("x\n\n{DETAILS_FENCE}\n{{\"a\":1}}"));
        assert!(d.unwrap_err().contains("not closed"));
        let (_, d) = split_content(&format!("x\n\n{DETAILS_FENCE}\n{{nope\n```"));
        assert!(d.unwrap_err().contains("not JSON"));
        // Mid-line fence text doesn't open a block; the last real one wins.
        let c = format!(
            "see {DETAILS_FENCE} inline\n\n{DETAILS_FENCE}\n{{\"a\":1}}\n```\n{DETAILS_FENCE}\r\n{{\"a\":2}}\n```"
        );
        let (_, d) = split_content(&c);
        assert_eq!(d.unwrap()["a"], 2);
    }

    #[test]
    fn newest_note_per_day_and_source_wins() {
        let k = Keys::generate();
        let mut b = Board::new(CH);
        let old = note(&k, "2026-10-21", "build-box", 100, &details(1), &[]);
        let new = note(&k, "2026-10-21", "build-box", 200, &details(2), &[]);
        let other = note(&k, "2026-10-21", "mac", 50, &details(3), &[]);
        let before = note(&k, "2026-10-19", "build-box", 10, &details(4), &[]);
        // Order of arrival doesn't matter.
        for e in [&new, &old, &other, &before] {
            assert!(b.apply(e));
        }
        assert!(!b.apply(&new), "same event twice");
        // Another channel's message is ignored.
        let stray = ev(&k, 9, "x", &[&["h", "other"], &[TAG_TOPIC, "hooks"]], 300);
        assert!(!b.apply(&stray));
        let days = b.days("hooks");
        let got: Vec<(&str, &str, u64)> = days
            .iter()
            .map(|n| {
                (
                    n.day.as_deref().unwrap(),
                    n.source.as_deref().unwrap(),
                    n.details.as_ref().unwrap()["peak_context_subagent_tokens"]
                        .as_u64()
                        .unwrap(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("2026-10-21", "build-box", 2),
                ("2026-10-21", "mac", 3),
                ("2026-10-19", "build-box", 4)
            ]
        );
        let t = b.topics();
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].latest_day, "2026-10-21");
        assert_eq!(t[0].days, 2);
        assert_eq!(
            t[0].sources,
            vec!["build-box".to_string(), "mac".to_string()]
        );
    }

    #[test]
    fn a_missing_day_is_a_gap_not_a_zero() {
        let k = Keys::generate();
        let mut b = Board::new(CH);
        for (day, v) in [
            ("2026-10-18", 100),
            ("2026-10-19", 200),
            ("2026-10-21", 400),
        ] {
            b.apply(&note(&k, day, "build-box", 1, &details(v), &[]));
        }
        // A different source's day doesn't fill this one's gap.
        b.apply(&note(&k, "2026-10-20", "mac", 1, &details(999), &[]));
        let cur = b.days("hooks")[0].clone();
        assert_eq!(cur.day.as_deref(), Some("2026-10-21"));
        let (days, charts) = hooks_charts(&b, "build-box", &cur);
        assert_eq!(days, day_range("2026-10-18", "2026-10-21"));
        assert_eq!(days.len(), 4);
        let peak = &charts[0].series[0];
        assert_eq!(peak.label, "subagent");
        assert_eq!(
            peak.points,
            vec![Some(100.0), Some(200.0), None, Some(400.0)]
        );
        assert_eq!(peak.baseline, Some(612000.0));
        assert_eq!(
            peak.segments(),
            vec![vec![(0.0, 100.0), (1.0, 200.0)], vec![(3.0, 400.0)]]
        );
        let strip = hooks_status_strip(&b, "build-box", &cur);
        assert_eq!(strip[2], ("2026-10-20".to_string(), None));
        assert_eq!(strip[3].1.as_deref(), Some("ok"));
    }

    #[test]
    fn chart_series_from_the_seed_shape() {
        let k = Keys::generate();
        let mut b = Board::new(CH);
        b.apply(&note(
            &k,
            "2026-10-21",
            "build-box",
            1,
            &details(767000),
            &[],
        ));
        let cur = b.days("hooks")[0].clone();
        let (days, charts) = hooks_charts(&b, "build-box", &cur);
        assert_eq!(days, vec!["2026-10-21".to_string()]);
        let titles: Vec<&str> = charts.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Peak context",
                "Spend above 300k",
                "Ramp after handoff",
                "Cost per useful call",
                "Weighted spend",
                "Reset vs threshold"
            ]
        );
        assert_eq!(charts[0].series[1].points, vec![Some(604000.0)]);
        assert_eq!(charts[0].series[1].baseline, Some(432000.0));
        assert_eq!(charts[1].unit, Unit::Pct);
        assert_eq!(charts[4].series[0].baseline, None, "no baseline for spend");
        // Only the whole-type row (repo null) is charted.
        let reset = &charts[5];
        assert_eq!(reset.series.len(), 1);
        assert_eq!(reset.series[0].points, vec![Some(161000.0)]);
        assert_eq!(reset.series[0].baseline, Some(250000.0));
        assert_eq!(short_tokens(767000.0), "767k");
        assert_eq!(short_tokens(55100.0), "55k");
        assert_eq!(short_tokens(1000.0), "1.0k");
        assert_eq!(short_tokens(157100000.0), "157.1M");
    }

    #[test]
    fn votes_count_approvers_and_normalized_emoji() {
        let author = Keys::generate();
        let lucian = Keys::generate();
        let rando = Keys::generate();
        let mut b = Board::new(CH);
        let approver = lucian.public_key().to_hex().to_uppercase();
        let e = note(
            &author,
            "2026-10-21",
            "build-box",
            1,
            &details(1),
            &[
                &[TAG_ACTION, "approve", "👍"],
                &[TAG_ACTION, "hold", "⏳"],
                &[TAG_ACTION, "plus", "+"],
                &[TAG_APPROVER, &approver],
                &[TAG_STATUS, "open"],
            ],
        );
        b.apply(&e);
        let id = e.id.to_hex();
        let react = |k: &Keys, emoji: &str, at: u64| ev(k, 7, emoji, &[&["e", &id]], at);
        // Skin tone and FE0F variants match; a non-approver doesn't count.
        b.apply(&react(&lucian, "👍🏽", 2));
        b.apply(&react(&lucian, "👍\u{FE0F}", 3));
        b.apply(&react(&rando, "👍", 4));
        b.apply(&react(&lucian, "", 5));
        let n = b.note(&id).unwrap().clone();
        let v = b.votes(&n);
        let lp = lucian.public_key().to_hex();
        assert_eq!(v[0].action.name, "approve");
        assert_eq!(v[0].voters, vec![lp.clone()], "one vote per pubkey");
        assert!(v[1].voters.is_empty());
        // cmd_poll reads "" as "", not NIP-25's +.
        assert!(v[2].voters.is_empty(), "empty reaction is not +");
        assert_eq!(b.reaction_counts(&n)["👍"], 3);
        // Who may vote, and why not: one vote per request, any action.
        assert_eq!(
            b.can_vote(&n, 0, &lp).unwrap_err(),
            "you already voted approve"
        );
        assert_eq!(
            b.can_vote(&n, 1, &lp).unwrap_err(),
            "you already voted approve"
        );
        assert!(
            b.can_vote(&n, 1, &rando.public_key().to_hex())
                .unwrap_err()
                .contains("only the note's approvers")
        );
        // Without approvers anyone in the channel counts.
        let open = note(
            &author,
            "2026-10-20",
            "x",
            1,
            &details(1),
            &[&[TAG_ACTION, "approve", "👍"]],
        );
        b.apply(&open);
        let oid = open.id.to_hex();
        b.apply(&ev(&rando, 7, "👍", &[&["e", &oid]], 9));
        let on = b.note(&oid).unwrap().clone();
        assert_eq!(b.votes(&on)[0].voters, vec![rando.public_key().to_hex()]);
        // A plain report has nothing to vote on.
        let plain = note(&author, "2026-10-19", "x", 1, &details(1), &[]);
        b.apply(&plain);
        let pn = b.note(&plain.id.to_hex()).unwrap().clone();
        assert!(
            b.can_vote(&pn, 0, &lp)
                .unwrap_err()
                .contains("not a request")
        );
    }

    #[test]
    fn status_from_the_newest_valid_reply() {
        let author = Keys::generate();
        let lucian = Keys::generate();
        let rando = Keys::generate();
        let mut b = Board::new(CH);
        let e = note(
            &author,
            "2026-10-21",
            "build-box",
            1,
            &details(1),
            &[
                &[TAG_ACTION, "approve", "👍"],
                &[TAG_APPROVER, &lucian.public_key().to_hex()],
                &[TAG_STATUS, "open"],
            ],
        );
        b.apply(&e);
        let id = e.id.to_hex();
        let n = b.note(&id).unwrap().clone();
        assert_eq!(b.status(&n).status.as_deref(), Some("open"));
        assert_eq!(b.topics()[0].open, 1);
        let reply = |k: &Keys, st: &[&str], at: u64| {
            let e = ["e", id.as_str(), "", "root"];
            let t: Vec<&[&str]> = vec![&["h", CH], &e, st];
            ev(k, 9, "status", &t, at)
        };
        // Someone else can't close it.
        b.apply(&reply(&rando, &[TAG_STATUS, "closed", "approve"], 5));
        assert_eq!(b.status(&n).status.as_deref(), Some("open"));
        b.apply(&reply(&lucian, &[TAG_STATUS, "closed", "approve"], 6));
        b.apply(&reply(&author, &[TAG_STATUS, "open"], 4));
        let s = b.status(&n);
        assert_eq!(s.status.as_deref(), Some("closed"));
        assert_eq!(s.outcome.as_deref(), Some("approve"));
        assert_eq!(b.reply_count(&n), 3);
        assert_eq!(b.topics()[0].open, 0);
        assert_eq!(
            b.can_vote(&n, 0, &lucian.public_key().to_hex())
                .unwrap_err(),
            "the request is closed (approve)"
        );
    }

    /// A well-formed ask's details.
    fn ask_details() -> Value {
        json!({"level": "waiting", "what": "x", "do": "say go", "cost": "the lane waits",
            "channel": "c", "link": "buzz://message?channel=c"})
    }

    /// An ask note by `keys` naming `op`, with details `d`, declaring go 👍
    /// and decline 👎 when `actions`.
    fn ask_ev(keys: &Keys, op: &str, d: &Value, actions: bool, at: u64) -> Event {
        let what = d["what"].as_str().unwrap_or("x");
        let content = format!("Waiting on you: {what}\n\n{DETAILS_FENCE}\n{d:#}\n```");
        let mut tags: Vec<&[&str]> = vec![
            &["h", CH],
            &[TAG_TOPIC, ASK_TOPIC],
            &[TAG_DAY, "2026-12-07"],
            &[TAG_SOURCE, "taskbot"],
            &[TAG_STATUS, "open"],
        ];
        let ap = [TAG_APPROVER, op];
        tags.push(&ap);
        if actions {
            tags.push(&[TAG_ACTION, "go", "👍"]);
            tags.push(&[TAG_ACTION, "decline", "👎"]);
        }
        ev(keys, 9, &content, &tags, at)
    }

    /// `ev` as the watcher seat's: same id and fields, its key (the board
    /// matches the pubkey; nothing here checks the signature).
    fn as_watcher(ev: Event) -> Event {
        as_key(ev, crate::checklist::DEFAULT_WATCHER)
    }

    /// `ev` as `hex`'s (see [`as_watcher`]).
    fn as_key(ev: Event, hex: &str) -> Event {
        let pk = nostr::PublicKey::from_hex(hex).unwrap();
        Event::new(
            ev.id,
            pk,
            ev.created_at,
            ev.kind,
            ev.tags,
            ev.content,
            ev.sig,
        )
    }

    /// An ask from `source` by `keys` naming `op`, with `extra` tags.
    fn ask_from(keys: &Keys, op: &str, source: &str, extra: &[&[&str]], at: u64) -> Event {
        let d = ask_details();
        let content = format!("Waiting on you: x\n\n{DETAILS_FENCE}\n{d:#}\n```");
        let ap = [TAG_APPROVER, op];
        let src = [TAG_SOURCE, source];
        let mut tags: Vec<&[&str]> = vec![
            &["h", CH],
            &[TAG_TOPIC, ASK_TOPIC],
            &[TAG_DAY, "2026-12-07"],
            &src,
            &[TAG_STATUS, "open"],
            &ap,
            &[TAG_ACTION, "go", "👍"],
        ];
        tags.extend_from_slice(extra);
        ev(keys, 9, &content, &tags, at)
    }

    /// A reply by `keys` in `root`'s thread with `extra` tags.
    fn thread_reply(keys: &Keys, root: &Event, extra: &[&[&str]], at: u64) -> Event {
        let root = root.id.to_hex();
        let e = ["e", root.as_str(), "", "root"];
        let mut tags: Vec<&[&str]> = vec![&["h", CH], &e];
        tags.extend_from_slice(extra);
        ev(keys, 9, "reply", &tags, at)
    }

    #[test]
    fn a_chip_converge_or_unpromoted_watch_ask_closes_only_by_chip_or_an_approver() {
        // aei 62936283 review: converge reads a closed edge ask as applied,
        // so a third party's close on chip's machine ask must not count.
        let (keys, lucian, agent) = (Keys::generate(), Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let close: &[&[&str]] = &[&[TAG_STATUS, "closed", "applied"]];
        let asker = [TAG_ASK_ASKER, CHIP];
        // (the ask, then whether a close by agent / chip / lucian / the
        // watcher closes it)
        let status = |ask: &Event, by: &Event| {
            let mut b = Board::new(CH);
            b.apply(ask);
            b.apply(by);
            b.status(b.note(&ask.id.to_hex()).unwrap()).status.unwrap()
        };
        let cases = [
            // chip's own converge ask.
            (
                as_key(ask_from(&keys, &op, "converge", &[], 10), CHIP),
                true,
            ),
            // The watcher raised it for chip (unpromoted-watch).
            (
                as_watcher(ask_from(&keys, &op, "unpromoted-watch", &[&asker], 10)),
                true,
            ),
            // Not chip's: anyone's close counts.
            (ask_from(&keys, &op, "converge", &[], 10), false),
            // chip's, another source: anyone's close counts.
            (
                as_key(ask_from(&keys, &op, "taskbot", &[], 10), CHIP),
                false,
            ),
        ];
        for (ask, machine) in cases {
            let src = ask_label(&ask);
            let third = thread_reply(&agent, &ask, close, 20);
            let by_chip = as_key(thread_reply(&agent, &ask, close, 20), CHIP);
            let by_lucian = thread_reply(&lucian, &ask, close, 20);
            let by_watcher = as_watcher(thread_reply(&agent, &ask, close, 20));
            let want_third = if machine { "open" } else { "closed" };
            assert_eq!(status(&ask, &third), want_third, "{src} third party");
            assert_eq!(status(&ask, &by_watcher), want_third, "{src} watcher");
            assert_eq!(status(&ask, &by_chip), "closed", "{src} chip");
            assert_eq!(status(&ask, &by_lucian), "closed", "{src} lucian");
            // The watcher's stale mark is unchanged: it closes.
            let stale = as_watcher(thread_reply(
                &agent,
                &ask,
                &[&[TAG_ASK_RELAYED, ASK_STALE]],
                20,
            ));
            assert_eq!(status(&ask, &stale), "closed", "{src} stale");
        }
    }

    fn ask_label(ev: &Event) -> String {
        let n = parse_note(ev).unwrap();
        format!("{:?} by {}", n.source, n.asker.unwrap_or(n.author))
    }

    #[test]
    fn an_unknown_newest_ask_gate_mark_reads_as_shown() {
        let (keys, lucian) = (Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let ask = ask_from(&keys, &op, "taskbot", &[], 10);
        let mark = |v: &str, at: u64| {
            as_watcher(thread_reply(&keys, &ask, &[&[TAG_ASK_GATE, v, "why"]], at))
        };
        let hidden = |marks: &[&Event]| {
            let mut b = Board::new(CH);
            b.apply(&ask);
            for m in marks {
                b.apply(m);
            }
            let n = b.note(&ask.id.to_hex()).unwrap().clone();
            (b.hidden(&n), b.card_requests(100).len())
        };
        assert_eq!(hidden(&[&mark("hidden", 20)]), (true, 0));
        // A newer mark with a value the reader doesn't know: not hidden.
        assert_eq!(
            hidden(&[&mark("hidden", 20), &mark("later", 21)]),
            (false, 1)
        );
        // An older unknown one doesn't undo a newer hidden.
        assert_eq!(
            hidden(&[&mark("later", 20), &mark("hidden", 21)]),
            (true, 0)
        );
        // Not the watcher's: ignored.
        let forged = thread_reply(&keys, &ask, &[&[TAG_ASK_GATE, "shown"]], 22);
        assert_eq!(hidden(&[&mark("hidden", 20), &forged]), (true, 0));
    }

    /// Hidden and on ice: in neither list, as nothing would bring it back at
    /// the time the On ice group names.
    #[test]
    fn a_hidden_ask_on_ice_is_not_in_the_iced_group() {
        let (bot, lucian) = (Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let ask = ask_from(&bot, &op, "taskbot", &[], 10);
        let gate =
            |v: &str, at| as_watcher(thread_reply(&bot, &ask, &[&[TAG_ASK_GATE, v, "why"]], at));
        let ice = thread_reply(&lucian, &ask, &[&[TAG_ASK_ICE, "500", "legal"]], 20);
        let mut b = Board::new(CH);
        let mut lists = |e: &Event| {
            b.apply(e);
            (b.iced(100).len(), b.card_requests(100).len())
        };
        assert_eq!(lists(&ask), (0, 1));
        assert_eq!(lists(&ice), (1, 0));
        assert_eq!(lists(&gate("hidden", 21)), (0, 0));
        // Shown again: still on ice.
        assert_eq!(lists(&gate("shown", 22)), (1, 0));
    }

    /// Whether the ask is on ice at each time, and the card's count then.
    fn iced_at(ask: &Event, marks: &[&Event], now: u64) -> (Option<String>, usize) {
        let mut b = Board::new(CH);
        b.apply(ask);
        for m in marks {
            b.apply(m);
        }
        let n = b.note(&ask.id.to_hex()).unwrap();
        assert!(b.is_open(n), "ice closes nothing");
        assert_eq!(b.iced(now).len() + b.card_requests(now).len(), 1);
        let reason = b.on_ice(n, now).map(|i| i.reason.clone());
        (reason, b.card_requests(now).len())
    }

    #[test]
    fn an_iced_ask_is_off_the_card_until_its_time_and_the_newest_mark_wins() {
        let (bot, lucian) = (Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let ask = ask_from(&bot, &op, "taskbot", &[], 10);
        let mark = |k: &Keys, until: &str, why: &str, at: u64| {
            thread_reply(k, &ask, &[&[TAG_ASK_ICE, until, why]], at)
        };
        let on = mark(&lucian, "500", "legal", 20);
        assert_eq!(iced_at(&ask, &[&on], 100), (Some("legal".into()), 0));
        // It ends by itself: until is the first second back.
        assert_eq!(iced_at(&ask, &[&on], 499).1, 0);
        assert_eq!(iced_at(&ask, &[&on], 500), (None, 1));
        // The newest wins, in whatever order they come; "0" takes it off.
        let off = mark(&lucian, "0", "", 21);
        assert_eq!(iced_at(&ask, &[&off, &on], 100), (None, 1));
        let again = mark(&lucian, "300", "ops", 22);
        let all = [&again, &on, &off];
        assert_eq!(iced_at(&ask, &all, 100), (Some("ops".into()), 0));
        assert_eq!(iced_at(&ask, &all, 400), (None, 1), "not the older 500");
        // In one second, the higher id.
        let (a, b) = (mark(&lucian, "500", "a", 30), mark(&lucian, "500", "b", 30));
        let want = if a.id.to_hex() > b.id.to_hex() {
            "a"
        } else {
            "b"
        };
        assert_eq!(iced_at(&ask, &[&a, &b], 100).0.as_deref(), Some(want));
        // The watcher's counts; anyone else's, the asker's own too, doesn't.
        let watcher = as_watcher(mark(&bot, "500", "said so in the thread", 20));
        assert_eq!(iced_at(&ask, &[&watcher], 100).1, 0);
        for k in [&bot, &Keys::generate()] {
            assert_eq!(iced_at(&ask, &[&mark(k, "500", "x", 20)], 100), (None, 1));
            let undo = mark(k, "0", "", 40);
            assert_eq!(iced_at(&ask, &[&on, &undo], 100).1, 0);
        }
        // A time that can't be read is no mark.
        let bad = mark(&lucian, "friday", "x", 23);
        assert_eq!(iced_at(&ask, &[&on, &bad], 100).1, 0);
    }

    #[test]
    fn the_ice_reply_is_the_contracts_and_can_be_taken_back() {
        let (bot, lucian) = (Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let ask = ask_from(&bot, &op, "taskbot", &[], 10);
        let id = ask.id.to_hex();
        let mut b = Board::new(DEFAULT_CHANNEL);
        b.notes.insert(id.clone(), parse_note(&ask).unwrap());
        let ice = Ice {
            until: 700_000,
            reason: "legal".into(),
        };
        let off = Ice {
            until: 0,
            reason: String::new(),
        };
        let signed = |b: &Board, ice: &Ice| {
            let r = b.ice_reply(&id, ice, &op, 100).unwrap();
            r.sign_with_keys(&lucian).unwrap()
        };
        let on = signed(&b, &ice);
        let tags: Vec<&[String]> = on.tags.iter().map(|t| t.as_slice()).collect();
        assert_eq!(on.kind.as_u16(), 9);
        assert_eq!(
            tags,
            [
                &["h", DEFAULT_CHANNEL][..],
                &["e", &id, "", "reply"],
                &["ask-ice", "700000", "legal"],
            ]
        );
        assert!(on.content.starts_with("On ice until ") && on.content.ends_with(": legal"));
        assert!(b.apply(&on));
        assert!(b.iced(100).len() == 1 && b.card_requests(100).is_empty());
        // Taken off in the same second: dated after it, so it wins.
        let undo = signed(&b, &off);
        assert_eq!(undo.created_at.as_secs(), 101);
        assert_eq!(undo.content, "Off ice");
        assert_eq!(
            undo.tags.iter().last().unwrap().as_slice(),
            ["ask-ice", "0", ""]
        );
        assert!(b.apply(&undo));
        assert!(b.iced(100).is_empty() && b.card_requests(100).len() == 1);
        // The relay refused that one: back on ice.
        assert!(b.forget(&undo) && !b.forget(&undo));
        assert_eq!(b.iced(100).len(), 1);
        let read = [on];
        assert!(has_sent(&read, &read[0]) && !has_sent(&read, &undo));
        // A screen drawn before the ice ended is due again just after.
        assert!(!b.ice_ended(90, 699_999) && b.ice_ended(90, 700_000));
        assert!(b.ice_ended(90, 700_089) && !b.ice_ended(90, 700_090));
        // No later than #control is read back to, or it never returns.
        let far = Ice {
            until: 10 + DAYS_BACK * 86_400,
            reason: "x".into(),
        };
        let no = b.ice_reply(&id, &far, &op, 100).unwrap_err();
        assert!(no.contains("is the latest"), "{no}");
        // Only an open ask, by its approver.
        let other = Keys::generate().public_key().to_hex();
        let no = b.ice_reply(&id, &ice, &other, 100).unwrap_err();
        assert_eq!(no, "only the ask's approver can put it on ice");
        b.apply(&ev(&lucian, 7, "👍", &[&["e", &id]], 200));
        let no = b.ice_reply(&id, &ice, &op, 300).unwrap_err();
        assert_eq!(no, "the ask is closed");
        assert!(b.iced(100).is_empty(), "a reaction answers an iced ask");
    }

    #[test]
    fn any_approver_reaction_closes_an_ask_answered_unless_it_is_an_action() {
        // lucian 2026-12-14: "my actual reaction on the thing" closes an
        // ask, any emoji: one that is none of its actions closes it
        // `answered` (his way to dismiss it), a declared one names the action.
        let (bot, lucian, human) = (Keys::generate(), Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let status = |reacts: &[(&Keys, &str, u64)]| {
            let mut b = Board::new(CH);
            let ask = ask_ev(&bot, &op, &ask_details(), true, 10);
            b.apply(&ask);
            for (k, emoji, at) in reacts {
                b.apply(&ev(
                    k,
                    7,
                    emoji,
                    &[&["h", CH], &["e", &ask.id.to_hex()]],
                    *at,
                ));
            }
            let s = b.status(b.note(&ask.id.to_hex()).unwrap());
            (s.status, s.outcome)
        };
        let closed = |o: &str| (Some("closed".to_string()), Some(o.to_string()));
        assert_eq!(status(&[(&lucian, "🎉", 20)]), closed(ASK_ANSWERED));
        assert_eq!(status(&[(&lucian, "", 20)]), closed(ASK_ANSWERED));
        assert_eq!(status(&[(&lucian, "👍", 20)]), closed("go"));
        // The earliest of his reactions wins, declared or not.
        assert_eq!(
            status(&[(&lucian, "👍", 21), (&lucian, "🎉", 20)]),
            closed(ASK_ANSWERED)
        );
        // Anyone else's emoji closes nothing.
        assert_eq!(status(&[(&human, "🎉", 20)]).0.as_deref(), Some("open"));
    }

    #[test]
    fn an_approvers_reaction_on_an_ask_ping_closes_the_ask() {
        let (bot, watcher, lucian, human) = (
            Keys::generate(),
            Keys::generate(),
            Keys::generate(),
            Keys::generate(),
        );
        let op = lucian.public_key().to_hex();
        let mut b = Board::new(CH);
        let ask = ask_ev(&bot, &op, &ask_details(), true, 10);
        let other = ask_ev(&bot, &op, &ask_details(), true, 11);
        let reply = |k: &Keys, root: &Event, ping: bool, at: u64| {
            let root = root.id.to_hex();
            let e = ["e", root.as_str(), "", "root"];
            let mut tags: Vec<&[&str]> = vec![&["h", CH], &e];
            if ping {
                tags.push(&[TAG_ASK_PING, "2"]);
            }
            ev(k, 9, "Ask: x", &tags, at)
        };
        let ping = as_watcher(reply(&watcher, &ask, true, 20));
        let plain = reply(&bot, &ask, false, 21);
        let other_ping = as_watcher(reply(&watcher, &other, true, 22));
        // Tagged ask-ping in the thread, but not the watcher's: a plain reply.
        let forged = reply(&bot, &ask, true, 23);
        for e in [&ask, &other, &ping, &plain, &other_ping, &forged] {
            assert!(b.apply(e));
        }
        let open =
            |b: &Board| -> Vec<String> { b.open_requests().iter().map(|n| n.id.clone()).collect() };
        let react = |k: &Keys, on: &Event, emoji: &str, at: u64| {
            ev(k, 7, emoji, &[&["h", CH], &["e", &on.id.to_hex()]], at)
        };
        // A non-approver's 👍 on the ping, his on a plain reply or a forged
        // ping: still open.
        b.apply(&react(&human, &ping, "👍", 30));
        b.apply(&react(&lucian, &plain, "👍", 31));
        b.apply(&react(&lucian, &forged, "👍", 31));
        assert_eq!(open(&b).len(), 2);
        // His 👍 on the other ask's ping closes that one only.
        b.apply(&react(&lucian, &other_ping, "👍", 33));
        assert_eq!(open(&b), vec![ask.id.to_hex()]);
        // His 👎 on this ask's ping closes it as decline.
        let no = react(&lucian, &ping, "👎", 40);
        b.apply(&no);
        assert!(open(&b).is_empty());
        let s = b.status(b.note(&ask.id.to_hex()).unwrap());
        assert_eq!(
            (s.status.as_deref(), s.outcome.as_deref(), s.by_event),
            (Some("closed"), Some("decline"), Some(no.id.to_hex()))
        );
        // The tail follows the notes and both pings, not the plain reply.
        let mut want = [&ask, &other, &ping, &other_ping]
            .map(|e| e.id.to_hex())
            .to_vec();
        want.sort();
        let mut got = b.reaction_targets();
        got.sort();
        assert_eq!(got, want);
        let mut got = reaction_ids(&[
            ask.clone(),
            other.clone(),
            ping.clone(),
            plain.clone(),
            other_ping.clone(),
            forged.clone(),
        ]);
        got.sort();
        assert_eq!(got, want);
        assert!(
            follows_reactions(&ping) && !follows_reactions(&plain) && !follows_reactions(&forged)
        );
    }

    #[test]
    fn only_a_well_formed_ask_names_its_channel() {
        let (bot, lucian) = (Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let mut b = Board::new(CH);
        let ask = ask_ev(&bot, &op, &ask_details(), true, 10);
        let mut bad = ask_details();
        bad["level"] = "urgent".into();
        let malformed = ask_ev(&bot, &op, &bad, true, 11);
        // A request in another topic whose details happen to carry a channel.
        let other = ev(
            &bot,
            9,
            &format!("Go?\n\n{DETAILS_FENCE}\n{{\"channel\": \"c\"}}\n```"),
            &[
                &["h", CH],
                &[TAG_TOPIC, "deploy"],
                &[TAG_ACTION, "go", "👍"],
                &[TAG_APPROVER, &op],
            ],
            12,
        );
        for e in [&ask, &malformed, &other] {
            assert!(b.apply(e));
        }
        let channel = |e: &Event| b.note(&e.id.to_hex()).unwrap().ask_channel();
        assert_eq!(channel(&ask), Some("c"));
        assert_eq!(channel(&malformed), None);
        assert_eq!(channel(&other), None);
        assert!(b.note(&other.id.to_hex()).unwrap().is_request());
    }

    #[test]
    fn a_malformed_ask_is_not_an_ask() {
        let (bot, lucian) = (Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let with = |k: &str, v: Value| {
            let mut d = ask_details();
            d[k] = v;
            d
        };
        let mut missing = ask_details();
        missing.as_object_mut().unwrap().remove("channel");
        let bad: Vec<(Value, bool)> = vec![
            (with("level", "urgent".into()), true),
            (with("level", Value::Null), true),
            (missing, true),
            (with("cost", " \t ".into()), true),
            (with("what", "é".repeat(ASK_FIELD_MAX + 1).into()), true),
            (with("link", json!(["l"])), true),
            (json!("just a string"), true),
            (ask_details(), false),
        ];
        let mut b = Board::new(CH);
        for (i, (d, actions)) in bad.iter().enumerate() {
            let e = ask_ev(&bot, &op, d, *actions, 10 + i as u64);
            assert!(b.apply(&e));
            let n = b.note(&e.id.to_hex()).unwrap();
            assert_eq!(
                (n.ask_level(), n.is_ask(), n.is_request()),
                (None, false, false),
                "{d}"
            );
            if *actions {
                assert!(b.can_vote(n, 0, &op).unwrap_err().contains("malformed ask"));
            }
        }
        // Unreadable details: no ask either.
        let broken = ev(
            &bot,
            9,
            &format!("x\n\n{DETAILS_FENCE}\n{{nope\n```"),
            &[
                &["h", CH],
                &[TAG_TOPIC, ASK_TOPIC],
                &[TAG_ACTION, "go", "👍"],
                &[TAG_APPROVER, &op],
            ],
            30,
        );
        b.apply(&broken);
        assert!(b.open_requests().is_empty());
        assert!(b.topics().iter().all(|t| t.open == 0));
        // At the limit, in chars: an ask.
        let good = ask_ev(
            &bot,
            &op,
            &with("what", "é".repeat(ASK_FIELD_MAX).into()),
            true,
            40,
        );
        b.apply(&good);
        let ids: Vec<String> = b.open_requests().iter().map(|n| n.id.clone()).collect();
        assert_eq!(ids, vec![good.id.to_hex()]);
        assert_eq!(
            b.note(&good.id.to_hex()).unwrap().ask_level(),
            Some(AskLevel::Waiting)
        );
        assert_eq!(b.topics()[0].open, 1);
    }

    #[test]
    fn topics_count_every_open_ask() {
        let (bot, lucian) = (Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let mut b = Board::new(CH);
        let ask = |at: u64| ask_ev(&bot, &op, &ask_details(), true, at);
        let (a1, a2, a3) = (ask(10), ask(20), ask(30));
        for e in [&a1, &a2, &a3] {
            b.apply(e);
        }
        b.apply(&note(&bot, "2026-12-07", "build-box", 5, &details(1), &[]));
        let t = b.topics();
        let row = |name: &str| t.iter().find(|r| r.topic == name).unwrap().open;
        assert_eq!((row(ASK_TOPIC), row("hooks")), (3, 0));
        b.apply(&ev(
            &lucian,
            7,
            "👍",
            &[&["h", CH], &["e", &a2.id.to_hex()]],
            40,
        ));
        assert_eq!(b.topics()[0].open, 2);
    }

    #[test]
    fn every_ask_gets_its_own_row_on_the_topic_page() {
        // lucian 12-08: 13 open asks from source taskbot over two days, and
        // the topic page listed 2 (one per day and source).
        let (bot, lucian) = (Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let mut b = Board::new(CH);
        let asks: Vec<Event> = (1..=3)
            .map(|i| {
                let mut d = ask_details();
                d["what"] = json!(format!("ask {i}"));
                ask_ev(&bot, &op, &d, true, i * 10)
            })
            .collect();
        for e in &asks {
            b.apply(e);
        }
        // Daily notes keep one per day and source: the newer replaces.
        b.apply(&note(&bot, "2026-12-07", "build-box", 5, &details(1), &[]));
        b.apply(&note(&bot, "2026-12-07", "build-box", 6, &details(2), &[]));
        let ids = |t: &str| -> Vec<String> { b.days(t).iter().map(|n| n.id.clone()).collect() };
        let newest_first: Vec<String> = asks.iter().rev().map(|e| e.id.to_hex()).collect();
        assert_eq!(ids(ASK_TOPIC), newest_first);
        assert_eq!(ids("hooks").len(), 1);
        let open = b
            .topics()
            .iter()
            .find(|r| r.topic == ASK_TOPIC)
            .unwrap()
            .open;
        // All three are open, so the count matches the rows (a closed ask
        // keeps its row and leaves the count).
        assert_eq!(open, ids(ASK_TOPIC).len());
        // The newest of equally bad asks speaks for the tile, every time.
        for _ in 0..8 {
            let tiles = b.tiles("2026-12-07");
            let tile = tiles.iter().find(|t| t.topic == ASK_TOPIC).unwrap();
            assert_eq!(
                (tile.open, tile.line.as_str()),
                (3, "Waiting on you: ask 3")
            );
        }
        // A malformed ask is an ordinary note: it still keeps one per day.
        let bad = json!({"level": "loud"});
        b.apply(&ask_ev(&bot, &op, &bad, true, 40));
        b.apply(&ask_ev(&bot, &op, &bad, true, 50));
        assert_eq!(b.days(ASK_TOPIC).len(), 4);
    }

    #[test]
    fn a_malformed_day_does_not_blank_the_charts() {
        let k = Keys::generate();
        let mut b = Board::new(CH);
        b.apply(&note(&k, "2026-10-20", "build-box", 1, &details(1), &[]));
        b.apply(&note(&k, "zzz", "build-box", 1, &details(2), &[]));
        let cur = b
            .days("hooks")
            .into_iter()
            .find(|n| n.day.as_deref() == Some("2026-10-20"))
            .unwrap()
            .clone();
        let (days, _) = hooks_charts(&b, "build-box", &cur);
        assert_eq!(days, vec!["2026-10-20".to_string()]);
    }

    #[test]
    fn tiles_health_one_liner_and_sparkline() {
        let k = Keys::generate();
        let mut b = Board::new(CH);
        // hooks: two sources on the newest day, one dead: the dead one speaks.
        b.apply(&note(&k, "2026-10-19", "build-box", 1, &details(1), &[]));
        let mut dead = details(2);
        dead["status"] = json!("dead");
        dead["cost_per_useful_call_tokens"] = json!(60000);
        b.apply(&note(&k, "2026-10-21", "mac", 1, &dead, &[]));
        b.apply(&note(&k, "2026-10-21", "build-box", 1, &details(3), &[]));
        // converge held: a warn, held_n as its metric.
        let conv = format!(
            "**Converge** held: buzz_relay drift\n\n{DETAILS_FENCE}\n{}\n```",
            json!({"status": "held", "held_n": 2})
        );
        b.apply(&ev(
            &k,
            9,
            &conv,
            &[
                &["h", CH],
                &[TAG_TOPIC, "converge"],
                &[TAG_SCHEMA, "converge/1"],
                &[TAG_DAY, "2026-10-20"],
                &[TAG_SOURCE, "infra-box"],
            ],
            5,
        ));
        // A topic nobody planned for.
        b.apply(&ev(
            &k,
            9,
            "routing fine",
            &[
                &["h", CH],
                &[TAG_TOPIC, "routing"],
                &[TAG_DAY, "2026-10-21"],
                &[TAG_SOURCE, "x"],
            ],
            5,
        ));
        let t = b.tiles("2026-10-21");
        let names: Vec<&str> = t.iter().map(|t| t.topic.as_str()).collect();
        assert_eq!(
            names,
            ["hooks", "upgrade", "converge", "fleet-audit", "routing"]
        );
        let hooks = &t[0];
        assert_eq!(hooks.health, Health::Page);
        assert_eq!(hooks.line, "Summary for 2026-10-21.");
        assert_eq!(
            hooks.sources,
            vec!["build-box".to_string(), "mac".to_string()]
        );
        assert_eq!(hooks.metric.key, Some("cost_per_useful_call_tokens"));
        assert_eq!(hooks.spark.len(), SPARK_DAYS);
        // Oldest first, ending today; a day without a note is None, two
        // sources' rates are averaged.
        assert_eq!(hooks.spark[13], Some((60000.0 + 55100.0) / 2.0));
        assert_eq!(hooks.spark[12], None);
        assert_eq!(hooks.spark[11], Some(55100.0));
        assert_eq!(t[1].health, Health::NoNote);
        assert_eq!(t[1].line, "no note");
        assert!(t[1].spark.iter().all(Option::is_none));
        assert_eq!(t[2].health, Health::Warn);
        assert_eq!(t[2].line, "Converge held: buzz_relay drift");
        assert_eq!(t[2].spark[12], Some(2.0));
        // No details at all: a warn, counted by notes.
        assert_eq!(t[4].health, Health::Warn);
        assert_eq!(t[4].metric.key, None);
        assert_eq!(t[4].spark[13], Some(1.0));
        // Older than the window: off the sparkline.
        assert!(b.tiles("2026-11-30")[0].spark.iter().all(Option::is_none));
    }

    #[test]
    fn open_requests_newest_first_and_closed_ones_drop() {
        let k = Keys::generate();
        let mut b = Board::new(CH);
        // Two sources: one source's newer request would supersede the other.
        let req = |day: &str, source: &str, at: u64| {
            note(
                &k,
                day,
                source,
                at,
                &details(1),
                &[&[TAG_ACTION, "approve", "👍"], &[TAG_STATUS, "open"]],
            )
        };
        let a = req("2026-10-20", "mac", 10);
        let c = req("2026-10-21", "build-box", 20);
        b.apply(&a);
        b.apply(&c);
        let ids: Vec<String> = b.open_requests().iter().map(|n| n.id.clone()).collect();
        assert_eq!(ids, vec![c.id.to_hex(), a.id.to_hex()]);
        assert_eq!(b.tiles("2026-10-21")[0].open, 2);
        assert_eq!(
            b.tiles("2026-10-21")[0].health,
            Health::Warn,
            "open request"
        );
        let cid = c.id.to_hex();
        b.apply(&ev(
            &k,
            9,
            "done",
            &[
                &["h", CH],
                &["e", &cid, "", "root"],
                &[TAG_STATUS, "closed", "approve"],
            ],
            30,
        ));
        assert_eq!(b.open_requests().len(), 1);
        // A healthy newer day doesn't turn the tile green while a request
        // from an earlier day is still open.
        b.apply(&note(&k, "2026-10-22", "build-box", 40, &details(1), &[]));
        let t = &b.tiles("2026-10-22")[0];
        assert_eq!((t.open, t.health), (1, Health::Warn));
    }

    /// aei `cmd_poll`'s rows (upgrade/buzz-upgrade.sh on main ac37313): for
    /// a request declaring approve=👍 decline=👎 with one approver, whether
    /// each reaction's content counts as (approve, decline). cmd_poll's jq
    /// `norm` drops U+FE0F and U+1F3FB..U+1F3FF and nothing else; approve
    /// also takes ✅ and +1, decline ❌. The expected column was checked by
    /// running cmd_poll's own jq on these rows.
    #[test]
    fn votes_count_exactly_what_cmd_poll_counts() {
        let rows: &[(&str, bool, bool)] = &[
            ("👍", true, false),
            ("👍🏻", true, false),
            ("👍🏽", true, false),
            ("👍🏿", true, false),
            ("👍\u{FE0F}", true, false),
            ("👍🏽\u{FE0F}", true, false),
            ("✅", true, false),
            ("✅\u{FE0F}", true, false),
            ("+1", true, false),
            ("👎", false, true),
            ("👎🏾", false, true),
            ("👎\u{FE0F}", false, true),
            ("❌", false, true),
            ("❌\u{FE0F}", false, true),
            // Not trimmed, not NIP-25's +, no other lookalikes.
            (" 👍", false, false),
            ("👍\n", false, false),
            (" 👍\n", false, false),
            ("+1 ", false, false),
            ("+", false, false),
            ("", false, false),
            ("-", false, false),
            ("✔️", false, false),
            ("☑️", false, false),
            ("✖️", false, false),
            ("❎", false, false),
            ("👍👍", false, false),
            ("thumbsup", false, false),
            ("🚀", false, false),
        ];
        let author = Keys::generate();
        let lucian = Keys::generate();
        for (i, (content, approve, decline)) in rows.iter().enumerate() {
            let mut b = Board::new(CH);
            let e = note(
                &author,
                "2026-10-21",
                "build-box",
                1,
                &details(1),
                &[
                    &[TAG_ACTION, "approve", "👍"],
                    &[TAG_ACTION, "decline", "👎"],
                    &[TAG_APPROVER, &lucian.public_key().to_hex()],
                    &[TAG_STATUS, "open"],
                ],
            );
            b.apply(&e);
            let id = e.id.to_hex();
            b.apply(&ev(&lucian, 7, content, &[&["e", &id]], 2 + i as u64));
            let n = b.note(&id).unwrap().clone();
            let v = b.votes(&n);
            let got = (!v[0].voters.is_empty(), !v[1].voters.is_empty());
            assert_eq!(got, (*approve, *decline), "row {i}: {content:?}");
        }
    }

    #[test]
    fn a_vote_for_one_action_blocks_the_others() {
        let author = Keys::generate();
        let lucian = Keys::generate();
        let lp = lucian.public_key().to_hex();
        let mut b = Board::new(CH);
        let e = note(
            &author,
            "2026-10-21",
            "build-box",
            1,
            &details(1),
            &[
                &[TAG_ACTION, "approve", "👍"],
                &[TAG_ACTION, "decline", "👎"],
                &[TAG_APPROVER, &lp],
                &[TAG_STATUS, "open"],
            ],
        );
        b.apply(&e);
        let id = e.id.to_hex();
        let n = b.note(&id).unwrap().clone();
        assert!(b.can_vote(&n, 0, &lp).is_ok());
        assert!(b.can_vote(&n, 1, &lp).is_ok());
        // ✅ from another client is an approve: no decline after it.
        let v = ev(&lucian, 7, "✅", &[&["e", &id]], 2);
        b.apply(&v);
        assert_eq!(
            b.can_vote(&n, 1, &lp).unwrap_err(),
            "you already voted approve"
        );
        assert_eq!(
            b.can_vote(&n, 0, &lp).unwrap_err(),
            "you already voted approve"
        );
    }

    /// The relay sends no reaction to a filter without the channel, nor a
    /// vote from before a `since`.
    #[test]
    fn the_tail_lets_every_vote_in() {
        let f = tail_filters(CH, &["ab".repeat(32)]);
        assert_eq!(f.len(), 2);
        assert!(f.iter().all(|f| f["#h"] == json!([CH])), "{f:?}");
        assert!(f.iter().all(|f| f["since"].is_null()), "{f:?}");
    }

    #[test]
    fn a_refused_vote_is_forgotten() {
        let author = Keys::generate();
        let lucian = Keys::generate();
        let lp = lucian.public_key().to_hex();
        let mut b = Board::new(CH);
        let e = note(
            &author,
            "2026-10-21",
            "build-box",
            1,
            &details(1),
            &[&[TAG_ACTION, "approve", "👍"], &[TAG_APPROVER, &lp]],
        );
        b.apply(&e);
        let id = e.id.to_hex();
        let v = ev(&lucian, 7, "👍", &[&["e", &id]], 2);
        b.apply(&v);
        let n = b.note(&id).unwrap().clone();
        assert!(b.can_vote(&n, 0, &lp).is_err());
        // Taken back (the relay refused it): the request is free again.
        assert!(b.forget(&v));
        assert!(!b.forget(&v));
        assert!(b.can_vote(&n, 0, &lp).is_ok());
        assert!(b.votes(&n)[0].voters.is_empty());
    }

    #[test]
    fn a_newer_note_for_the_day_and_source_supersedes_a_request() {
        let k = Keys::generate();
        let lucian = Keys::generate();
        let lp = lucian.public_key().to_hex();
        let mut b = Board::new(CH);
        let req = |k: &Keys, day: &str, source: &str, at: u64| {
            note(
                k,
                day,
                source,
                at,
                &details(1),
                &[
                    &[TAG_ACTION, "approve", "👍"],
                    &[TAG_APPROVER, &lp],
                    &[TAG_STATUS, "open"],
                ],
            )
        };
        let open_ids =
            |b: &Board| -> Vec<String> { b.open_requests().iter().map(|n| n.id.clone()).collect() };
        let old = req(&k, "2026-10-21", "build-box", 10);
        let new = req(&k, "2026-10-21", "build-box", 20);
        let other_source = req(&k, "2026-10-21", "mac", 6);
        for e in [&old, &new, &other_source] {
            b.apply(e);
        }
        assert_eq!(
            open_ids(&b),
            vec![new.id.to_hex(), other_source.id.to_hex()]
        );
        let o = b.note(&old.id.to_hex()).unwrap().clone();
        let st = b.status(&o);
        assert_eq!(st.status.as_deref(), Some("superseded"));
        assert_eq!(st.by_event, Some(new.id.to_hex()));
        assert!(
            b.can_vote(&o, 0, &lp)
                .unwrap_err()
                .starts_with("superseded")
        );
        assert!(
            b.can_vote(b.note(&new.id.to_hex()).unwrap(), 0, &lp)
                .is_ok()
        );

        // Another author's note for the same day and source changes nothing.
        let stranger = Keys::generate();
        b.apply(&note(
            &stranger,
            "2026-10-21",
            "build-box",
            25,
            &details(1),
            &[],
        ));
        let strangers = req(&stranger, "2026-10-22", "build-box", 26);
        b.apply(&strangers);
        assert!(open_ids(&b).contains(&new.id.to_hex()));

        // A plain report from the source on a later day doesn't supersede it.
        b.apply(&note(&k, "2026-10-22", "build-box", 27, &details(1), &[]));
        assert!(open_ids(&b).contains(&new.id.to_hex()));

        // A newer request from the source on a later day does: the box's
        // 04:00 stage replaces yesterday's offer.
        let next = req(&k, "2026-10-23", "build-box", 30);
        b.apply(&next);
        let n = b.note(&new.id.to_hex()).unwrap().clone();
        assert_eq!(b.status(&n).by_event, Some(next.id.to_hex()));
        assert!(!open_ids(&b).contains(&new.id.to_hex()));

        // A plain report later that day (aei republishes the day's note on
        // each event, a decline or a roll) supersedes the request too.
        let nx = b.note(&next.id.to_hex()).unwrap().clone();
        assert_eq!(b.status(&nx).status.as_deref(), Some("open"));
        b.apply(&note(&k, "2026-10-23", "build-box", 40, &details(1), &[]));
        assert_eq!(b.status(&nx).status.as_deref(), Some("superseded"));
        assert_eq!(
            open_ids(&b),
            vec![strangers.id.to_hex(), other_source.id.to_hex()]
        );

        // An explicit close still reads as closed, not superseded.
        b.apply(&ev(
            &k,
            9,
            "done",
            &[
                &["h", CH],
                &["e", &o.id, "", "root"],
                &[TAG_STATUS, "closed", "decline"],
            ],
            50,
        ));
        assert_eq!(b.status(&o).status.as_deref(), Some("closed"));
    }

    #[test]
    fn delta_tones_never_green_for_a_flag() {
        assert_eq!(delta_tone(55100.0, Some(75200.0), None), Tone::Better);
        assert_eq!(delta_tone(42.0, Some(41.0), None), Tone::Plain);
        assert_eq!(delta_tone(767000.0, Some(612000.0), None), Tone::Flag);
        assert_eq!(delta_tone(1000.0, Some(600.0), None), Tone::Page);
        // The report flagged it: amber though it is lower.
        assert_eq!(delta_tone(161000.0, Some(250000.0), Some(true)), Tone::Flag);
        assert_eq!(
            delta_tone(240000.0, Some(250000.0), Some(false)),
            Tone::Better
        );
        assert_eq!(delta_tone(5.0, None, None), Tone::Plain);
        assert_eq!(delta_label(767000.0, 612000.0, Unit::Tokens), "+25%");
        assert_eq!(delta_label(42.0, 41.0, Unit::Pct), "+1pt");
        assert_eq!(delta_label(161000.0, 250000.0, Unit::Tokens), "-36%");
    }

    #[test]
    fn hooks_gauges_from_the_seed_shape() {
        let k = Keys::generate();
        let mut b = Board::new(CH);
        b.apply(&note(
            &k,
            "2026-10-20",
            "build-box",
            1,
            &details(700000),
            &[],
        ));
        b.apply(&note(
            &k,
            "2026-10-21",
            "build-box",
            1,
            &details(767000),
            &[],
        ));
        let cur = b.newest_hooks().unwrap().clone();
        assert_eq!(cur.day.as_deref(), Some("2026-10-21"));
        let g = hooks_gauges(&b, &cur);
        let titles: Vec<&str> = g.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "peak subagent",
                "peak main",
                "spend >300k",
                "ramp after handoff",
                "cost / useful call",
                "builder reset"
            ]
        );
        assert_eq!(g[0].value, 767000.0);
        assert_eq!(g[0].baseline, Some(612000.0));
        assert_eq!(g[0].tone, Tone::Flag);
        assert_eq!(g[0].spark[12..], [Some(700000.0), Some(767000.0)]);
        assert_eq!(g[4].tone, Tone::Better);
        assert_eq!(g[5].baseline, Some(250000.0));
        assert_eq!(g[5].tone, Tone::Flag);
        assert_eq!(g[5].spark[13], Some(161000.0));
    }

    fn flow_note(keys: &Keys, day: &str, source: &str, at: u64, d: &Value) -> Event {
        let content = format!("Flow for {day}.\n\n{DETAILS_FENCE}\n{d:#}\n```");
        let tags: &[&[&str]] = &[
            &["h", CH],
            &[TAG_TOPIC, "flow"],
            &[TAG_SCHEMA, "flow/1"],
            &[TAG_DAY, day],
            &[TAG_SOURCE, source],
        ];
        ev(keys, 9, &content, tags, at)
    }

    fn flow(vpm: Value, vps: Value, spm: Value) -> Value {
        json!({
            "window_days": 14,
            "items": [],
            "points": 13, "value": 13, "tokens": 4200000,
            "value_per_size": vps, "size_per_mtok": spm, "value_per_mtok": vpm
        })
    }

    #[test]
    fn flow_charts_stack_three_rates_with_gaps_and_nulls() {
        let k = Keys::generate();
        let mut b = Board::new(CH);
        // 11-28, 11-29 (value_per_size null), no 11-30, 12-01 (a string
        // where a number belongs), 12-02.
        b.apply(&flow_note(
            &k,
            "2026-11-28",
            "taskbot",
            1,
            &flow(json!(3.1), json!(1.0), json!(3.1)),
        ));
        b.apply(&flow_note(
            &k,
            "2026-11-29",
            "taskbot",
            1,
            &flow(json!(2.0), Value::Null, json!(0.5)),
        ));
        b.apply(&flow_note(
            &k,
            "2026-12-01",
            "taskbot",
            1,
            &flow(json!("7"), json!(1.5), json!(2)),
        ));
        b.apply(&flow_note(
            &k,
            "2026-12-02",
            "taskbot",
            1,
            &flow(json!(4), json!(2), json!(2)),
        ));
        // Superseded the same day: the newer note counts.
        b.apply(&flow_note(
            &k,
            "2026-12-02",
            "taskbot",
            9,
            &flow(json!(5), json!(2.5), json!(2)),
        ));
        // Another source doesn't fill this one's gap or move its range.
        b.apply(&flow_note(
            &k,
            "2026-11-30",
            "mac",
            1,
            &flow(json!(99), json!(99), json!(99)),
        ));
        b.apply(&flow_note(
            &k,
            "2026-12-03",
            "mac",
            1,
            &flow(json!(99), json!(99), json!(99)),
        ));
        // A hooks/1 note in the same topic and source is not flow.
        b.apply(&ev(
            &k,
            9,
            &format!(
                "x\n\n{DETAILS_FENCE}\n{}\n```",
                json!({"value_per_mtok": 50})
            ),
            &[
                &["h", CH],
                &[TAG_TOPIC, "flow"],
                &[TAG_SCHEMA, "hooks/1"],
                &[TAG_DAY, "2026-11-27"],
                &[TAG_SOURCE, "taskbot"],
            ],
            1,
        ));
        let cur = b
            .days("flow")
            .into_iter()
            .find(|n| {
                n.source.as_deref() == Some("taskbot") && n.schema.as_deref() == Some("flow/1")
            })
            .unwrap()
            .clone();
        assert_eq!(cur.day.as_deref(), Some("2026-12-02"));
        let (days, charts) = flow_charts(&b, "taskbot", &cur);
        assert_eq!(days, day_range("2026-11-28", "2026-12-02"));
        let titles: Vec<&str> = charts.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Value per M tokens",
                "Value per size point",
                "Size per M tokens"
            ]
        );
        assert!(
            charts
                .iter()
                .all(|c| c.unit == Unit::Ratio && c.series.len() == 1)
        );
        assert!(charts.iter().all(|c| c.series[0].baseline.is_none()));
        assert_eq!(
            charts[0].series[0].points,
            vec![Some(3.1), Some(2.0), None, None, Some(5.0)]
        );
        assert_eq!(
            charts[1].series[0].points,
            vec![Some(1.0), None, None, Some(1.5), Some(2.5)]
        );
        assert_eq!(
            charts[2].series[0].points,
            vec![Some(3.1), Some(0.5), None, Some(2.0), Some(2.0)]
        );
        assert_eq!(
            charts[1].series[0].segments(),
            vec![vec![(0.0, 1.0)], vec![(3.0, 1.5), (4.0, 2.5)]]
        );
        // Unreadable details on a day: a gap in every chart, no panic.
        let mut b2 = Board::new(CH);
        b2.apply(&ev(
            &k,
            9,
            &format!("broken\n\n{DETAILS_FENCE}\n{{not json\n```"),
            &[
                &["h", CH],
                &[TAG_TOPIC, "flow"],
                &[TAG_SCHEMA, "flow/1"],
                &[TAG_DAY, "2026-12-01"],
                &[TAG_SOURCE, "taskbot"],
            ],
            1,
        ));
        b2.apply(&flow_note(
            &k,
            "2026-12-02",
            "taskbot",
            1,
            &json!({"items": "nope"}),
        ));
        let cur = b2.days("flow")[0].clone();
        let (days, charts) = flow_charts(&b2, "taskbot", &cur);
        assert_eq!(days.len(), 2);
        assert!(
            charts
                .iter()
                .all(|c| c.series[0].points == vec![None, None])
        );
        assert!(flow_items(cur.details.as_ref().unwrap()).is_empty());
        // The flow tile's sparkline is value per M tokens.
        let m = key_metric(Some("flow/1"));
        assert_eq!((m.key, m.unit), (Some("value_per_mtok"), Unit::Ratio));
    }

    #[test]
    fn flow_items_bet_label_and_rates() {
        assert_eq!(bet_label(Some(10.0), Some(3.0)), "10 (bet 3)");
        assert_eq!(bet_label(Some(10.0), Some(10.0)), "10");
        assert_eq!(bet_label(Some(10.0), None), "10");
        assert_eq!(bet_label(None, Some(3.0)), "- (bet 3)");
        assert_eq!(bet_label(None, None), "-");
        let long = "x".repeat(200);
        let d = json!({"items": [
            {"channel": "c", "item": "ab12cd34", "text": "Flow charts in the Control tab",
             "size": 3, "value": 10, "value_bet": 3, "tokens": 2000000, "done_day": "2026-12-02"},
            {"text": "line one\nline two", "size": 1, "value": 1, "value_bet": 1, "tokens": 0},
            {"text": long, "size": null, "value": null, "value_bet": null, "tokens": null},
            {"text": 5, "size": "3", "value": true, "value_bet": "big", "tokens": "many"},
            {"size": 0, "value": 3, "tokens": 500000},
            "not an object"
        ]});
        let it = flow_items(&d);
        assert_eq!(it.len(), 6);
        assert_eq!(
            it[0],
            FlowItem {
                text: "Flow charts in the Control tab".into(),
                size: "3".into(),
                value: "10 (bet 3)".into(),
                tokens: "2.0M".into(),
                value_per_size: "3.3".into(),
                size_per_mtok: "1.5".into(),
            }
        );
        assert_eq!(it[1].text, "line one line two");
        assert_eq!(
            (it[1].value.as_str(), it[1].size_per_mtok.as_str()),
            ("1", "-")
        );
        assert_eq!(it[2].text.chars().count(), FLOW_TEXT_MAX);
        assert!(it[2].text.ends_with('…'));
        for i in [&it[2], &it[3], &it[5]] {
            assert_eq!(
                [
                    &i.size,
                    &i.value,
                    &i.tokens,
                    &i.value_per_size,
                    &i.size_per_mtok
                ],
                ["-"; 5].map(String::from).each_ref(),
                "{i:?}"
            );
        }
        assert_eq!(it[3].text, "-");
        // Size 0: no value per size; 0.5M tokens: size 0 per M is 0.
        assert_eq!(
            (it[4].value_per_size.as_str(), it[4].size_per_mtok.as_str()),
            ("-", "0")
        );
        let t = flow_totals(&json!({"window_days": 14, "points": 4, "tokens": 2450000,
            "value": "11", "value_per_mtok": 4.49, "value_per_size": null}));
        let got: Vec<&str> = t.iter().map(|(_, v)| v.as_str()).collect();
        assert_eq!(got, ["14", "4", "-", "2.5M", "4.5", "-", "-"]);
        let many: Vec<Value> = (0..70).map(|i| json!({"text": format!("{i}")})).collect();
        assert_eq!(flow_items(&json!({ "items": many })).len(), FLOW_ITEMS_MAX);
        // Two significant digits.
        for (v, want) in [
            (0.0, "0"),
            (0.03449, "0.034"),
            (1.0, "1.0"),
            (2.46, "2.5"),
            (9.96, "10"),
            (12.4, "12"),
            (1234.0, "1.2k"),
            (-3.24, "-3.2"),
            (-0.0, "0"),
            (0.000123, "1.2e-4"),
            (12345.0, "12k"),
            (2.5e6, "2.5M"),
            (f64::INFINITY, "-"),
        ] {
            assert_eq!(value_label(v, Unit::Ratio), want, "{v}");
        }
    }

    #[test]
    fn day_ranges() {
        assert_eq!(day_range("2026-10-30", "2026-11-02").len(), 4);
        assert_eq!(
            day_range("2026-10-21", "2026-10-21"),
            vec!["2026-10-21".to_string()]
        );
        assert!(day_range("2026-10-22", "2026-10-21").is_empty());
        assert!(day_range("bad", "2026-10-21").is_empty());
    }
}
