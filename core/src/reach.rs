//! What a 👍 on an ask reaches besides the ask: the request of the proposed
//! big item it is about (only the owner's 👍 on that message approves it),
//! or the merge card its row is about (only their bare 👍 on the card itself
//! merges). [`reach`] decides, from the relay's events alone; both apps show
//! its answer in the row, and [`approve`] asks it again right before the 👍.
//! Anything unclear stays on the ask.

use std::collections::{BTreeSet, HashMap};

use nostr::{Event, EventId};
use serde_json::json;

use crate::checklist::{BigState, Checklists, Trust, WATCHERS};
use crate::control::{Board, Note, normalize_reaction};
use crate::links::{Target, target};
use crate::model::{KIND_REACTION, THUMBS_UP, tag};
use crate::relay::{Relay, refused};

/// Who posts the merge cards, and acts on a 👍 there.
pub const REPOBOT: &str = "afd48fef3adfa4f1e794f6ce0b1f640d74c02cbadd0d2c8d0426bc3215c370b4";
/// What the merge card's 👍 is called among an ask's actions.
pub const MERGE: &str = "approve merge";
/// How long a merge card is good for.
const CARD_TTL: u64 = 48 * 3600;
/// How the ask manager (aei `CARD_WHAT`, `CARD_AT`, `CARD_CHOICES`) writes a
/// row about one merge card.
const CARD_WHAT: &str = "On the merge card, not on this row:";
const CARD_AT: &str = "The card: ";
/// How `buzz checklist add` starts a big item's request.
const REQUEST: &str = "New big item: ";
/// What a 👍 that says yes is called. Any other name is one answer of a
/// question ("sqlite 👍"), no approval.
const YES: &[&str] = &["ok", "yes", "approve", "go", "accept", "build", "start"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    BigItem,
    MergeCard,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::BigItem => "the big item",
            Kind::MergeCard => "the merge card",
        }
    }
}

/// The message a second 👍 goes on, and what that approves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Also {
    pub kind: Kind,
    pub target: String,
    /// The big item's text, or the PR's title and repo: one plain line, at
    /// most 200 characters.
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Only the ask.
    Ask,
    /// This too.
    Also(Also),
    /// Theirs is there already.
    Had(Also),
    /// On its way there.
    Sending(Also),
    /// The merge card takes no 👍 any more.
    Over,
    /// Couldn't tell, so only the ask: why.
    Unread(Kind, String),
}

impl Reach {
    /// What the row says about it.
    pub fn line(&self) -> Option<String> {
        Some(match self {
            Reach::Ask => return None,
            Reach::Also(a) => match a.kind {
                Kind::BigItem => format!("👍 also approves the big item: {}", a.title),
                Kind::MergeCard => format!("👍 approve merge: {}", a.title),
            },
            Reach::Had(a) => format!("your 👍 is on {} already", a.kind.name()),
            Reach::Sending(a) => format!("sending your 👍 to {}…", a.kind.name()),
            Reach::Over => {
                "the merge card is over (merged, voided or 48 h old): a 👍 does nothing".into()
            }
            Reach::Unread(Kind::BigItem, why) => {
                format!("👍 stays on the ask: couldn't check for a big item: {why}")
            }
            Reach::Unread(Kind::MergeCard, why) => {
                format!("no approving from here: couldn't read the merge card: {why}")
            }
        })
    }
}

/// Whether an ask's line holds more than one question ("2 things: …").
fn several(what: &str) -> bool {
    let w = what.to_lowercase();
    w.contains("things:") || w.contains("questions:") || w.matches('?').count() > 1
}

/// Whether an ask's line asks for the start of what it links, and only
/// that: "#channel: ok to start the Pencil (say or type)?". After the
/// channel and the lead-in its first word is the start itself, so a yes to
/// dropping, splitting or moving the big item never approves it (judgebot
/// 2edf6e0a). Unsure is a no: then the 👍 is the ask's alone.
fn to_start(what: &str) -> bool {
    const LEAD: &[&str] = &[
        "ok", "okay", "thumbs", "up", "👍", "approve", "approval", "go", "ahead", "can", "may",
        "shall", "should", "we", "i", "to", "and", "please",
    ];
    const START: &[&str] = &["start", "begin", "build"];
    const NO: &[&str] = &[
        "abandon", "after", "cancel", "close", "defer", "delay", "delete", "don", "drop", "hold",
        "instead", "kill", "later", "no", "not", "over", "park", "pause", "postpone", "reject",
        "remove", "shelve", "skip", "stop", "until", "wait", "withdraw", "without",
    ];
    let w = what.trim().to_lowercase();
    let w = match w.split_once(": ") {
        Some((channel, rest)) if channel.starts_with('#') && !channel.contains(' ') => rest,
        _ => &w,
    };
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric() && c != '👍')
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect()
    };
    // What is in brackets explains the item; an "or" there is no choice.
    let mut depth = 0u32;
    let outside: String = w
        .chars()
        .filter(|c| {
            let inside = depth > 0;
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            !inside && *c != '('
        })
        .collect();
    let bare = words(&outside);
    let first = bare.iter().find(|w| !LEAD.contains(&w.as_str()));
    depth == 0
        && first.is_some_and(|w| START.contains(&w.as_str()))
        && !bare.iter().any(|w| w == "or")
        && !words(w).iter().any(|w| NO.contains(&w.as_str()))
}

/// The ask's 👍 that says yes.
fn yes(n: &Note) -> Option<usize> {
    n.actions.iter().position(|a| {
        normalize_reaction(&a.emoji) == THUMBS_UP && YES.contains(&a.name.to_lowercase().as_str())
    })
}

/// The one message an ask may be about, as (kind, channel, id): what to
/// read. None: its 👍 is its own.
fn points_at(n: &Note) -> Option<(Kind, String, String)> {
    let link = n.source_link()?;
    let field = |k: &str| n.details.as_ref().ok()?[k].as_str();
    let what = field("what")?;
    let (kind, link) = if what.starts_with(CARD_WHAT) {
        let ours = WATCHERS.contains(&n.author.as_str())
            && n.source.as_deref() == Some("conversation")
            && matches!(&n.actions[..], [a] if a.name == "dismiss");
        let (_, at) = field("do")?.trim().rsplit_once(CARD_AT)?;
        (ours && !at.contains(char::is_whitespace)).then_some((Kind::MergeCard, at))?
    } else {
        yes(n).filter(|_| !several(what) && to_start(what))?;
        (Kind::BigItem, link)
    };
    match target(link) {
        Target::Message {
            channel,
            id: Some(id),
            ..
        } if EventId::from_hex(&id).is_ok_and(|i| i.to_hex() == id) => Some((kind, channel, id)),
        _ => None,
    }
}

/// The words of a message's last line: where repobot says what it did.
fn last_words(ev: &Event) -> Vec<&str> {
    let line = ev.content.trim().lines().last().unwrap_or_default();
    line.split_whitespace().collect()
}

/// A merge card's PR title and repo, from "**merge** ready: PR “title” into
/// `repo` main."; None when it isn't one of repobot's that says so.
fn card_title(card: &Event) -> Option<String> {
    let words = last_words(card);
    if card.pubkey.to_hex() != REPOBOT || words.get(..2)? != ["repobot-card:", "verb=merge"] {
        return None;
    }
    let of = |k: &str| words.iter().find_map(|w| w.strip_prefix(k));
    let (pr, repo) = (of("pr=")?, of("repo=")?);
    let line = card.content.lines().next()?;
    let title = line
        .strip_prefix("**merge** ready: PR “")?
        .strip_suffix(&format!("” into `{repo}` main."))?;
    let title = crate::pq::display_text(title);
    (pr.len() == 64 && !title.is_empty()).then(|| format!("{title} ({repo})"))
}

/// What a 👍 by `me` on the ask reaches, from what the relay has (`read`).
///
/// A big item: the ask links its request itself, asks one thing, and the
/// item, one and no more, is still proposed on the channel's list as the
/// app shows it. A merge card: the row is the ask manager's about that one
/// card, and the card is repobot's and still waits.
pub fn reach(n: &Note, read: &[Event], trust: &Trust, me: &str, now: u64) -> Reach {
    let Some((kind, channel, id)) = points_at(n).filter(|_| me == trust.owner) else {
        return Reach::Ask;
    };
    let on = |e: &&Event| e.kind.as_u16() == 9 && tag(e, "h") == Some(channel.as_str());
    let message = read.iter().find(|e| e.id.to_hex() == id).filter(on);
    if kind == Kind::MergeCard {
        let Some((card, title)) = message.and_then(|m| Some((m, card_title(m)?))) else {
            return Reach::Unread(kind, "it isn't there, or not as repobot writes one".into());
        };
        let mine = |e: &&Event| {
            e.kind.as_u16() == KIND_REACTION
                && e.pubkey.to_hex() == me
                && matches!(e.content.trim(), THUMBS_UP | "+")
                && crate::control::reacted_to(e) == Some(&id)
        };
        let ends = |e: &&Event| {
            let card = format!("card={id}");
            e.pubkey.to_hex() == REPOBOT
                && matches!(last_words(e)[..], ["repobot-void:" | "repobot-result:", c, ..] if c == card)
        };
        let also = Also {
            kind,
            target: id.clone(),
            title,
        };
        // Theirs first: a merged card has both their 👍 and its end.
        return if read.iter().any(|e| mine(&e)) {
            Reach::Had(also)
        } else if read.iter().any(|e| ends(&e)) || now >= card.created_at.as_secs() + CARD_TTL {
            Reach::Over
        } else {
            Reach::Also(also)
        };
    }
    let Some(request) = message.filter(|m| m.content.starts_with(REQUEST)) else {
        return Reach::Ask;
    };
    let mut lists = Checklists::new(trust.clone());
    for e in read {
        lists.apply(e);
    }
    let items = lists.items(&channel);
    let mut of = items.iter().filter(|i| i.request.as_ref() == Some(&id));
    let (Some(item), None) = (of.next(), of.next()) else {
        return Reach::Ask;
    };
    let title = crate::pq::display_text(&item.text);
    // An item can name any message as its request: only its maker's own.
    if item.creator != request.pubkey.to_hex() || title.is_empty() {
        return Reach::Ask;
    }
    let also = Also {
        kind,
        target: id,
        title,
    };
    match item.state {
        Some(BigState::Proposed) => Reach::Also(also),
        Some(_) => Reach::Had(also),
        None => Reach::Ask,
    }
}

/// Read what [`reach`] needs for these asks, and its answer for each, by
/// the ask's id. Asks about nothing else cost no read.
pub async fn read(relay: &Relay, asks: &[Note], trust: &Trust, now: u64) -> HashMap<String, Reach> {
    let me = relay.keys.public_key().to_hex();
    let at: Vec<_> = asks
        .iter()
        .filter_map(|n| Some((n, points_at(n)?)))
        .collect();
    if at.is_empty() {
        return HashMap::new();
    }
    let ids: BTreeSet<&String> = at.iter().map(|(_, (_, _, id))| id).collect();
    let cards: BTreeSet<&String> = at
        .iter()
        .filter(|(_, p)| p.0 == Kind::MergeCard)
        .map(|(_, (_, _, id))| id)
        .collect();
    let mut filters = vec![json!({ "ids": ids })];
    for id in cards {
        filters.push(json!({"kinds": [KIND_REACTION], "#e": [id], "authors": [me]}));
        filters.push(json!({"kinds": [9], "#e": [id], "authors": [REPOBOT]}));
    }
    let mut evs = match relay.query(&filters).await {
        Ok(evs) => evs,
        Err(e) => {
            let unread =
                |(n, p): &(&Note, (Kind, _, _))| (n.id.clone(), Reach::Unread(p.0, e.to_string()));
            return at.iter().map(unread).collect();
        }
    };
    // Only a request needs its channel's list.
    let is_request = |id: &String| {
        evs.iter()
            .any(|e| e.id.to_hex() == *id && e.content.starts_with(REQUEST))
    };
    let lists: BTreeSet<&String> = at
        .iter()
        .filter(|(_, (kind, _, id))| *kind == Kind::BigItem && is_request(id))
        .map(|(_, (_, channel, _))| channel)
        .collect();
    let mut failed = HashMap::new();
    for channel in lists {
        match Checklists::fetch(relay, channel).await {
            Ok(records) => evs.extend(records),
            Err(e) => {
                failed.insert(channel, e.to_string());
            }
        }
    }
    at.iter()
        .map(|(n, (kind, channel, _))| {
            let r = match failed.get(channel).filter(|_| *kind == Kind::BigItem) {
                Some(why) => Reach::Unread(*kind, why.clone()),
                None => reach(n, &evs, trust, &me, now),
            };
            (n.id.clone(), r)
        })
        .collect()
}

/// Whether the relay has the ask as still open, `me`'s own vote aside: it
/// goes out along with a big item's 👍.
async fn still_open(relay: &Relay, ask: &Note, me: &str) -> anyhow::Result<bool> {
    let on = |kind: u16| json!({"kinds": [kind], "#e": [ask.id]});
    let evs = relay
        .query(&[json!({"ids": [ask.id]}), on(9), on(KIND_REACTION)])
        .await?;
    let note = evs.iter().find(|e| e.id.to_hex() == ask.id);
    let mut b = Board::new(note.and_then(|e| tag(e, "h")).unwrap_or_default());
    for e in &evs {
        if e.kind.as_u16() == 9 || e.pubkey.to_hex() != me {
            b.apply(e);
        }
    }
    Ok(b.open_requests().iter().any(|n| n.id == ask.id))
}

/// Put the 👍 the row showed on its big item or merge card, once the relay,
/// read again, still says the same. Where it stands then, and how it went
/// in words: approved only when the relay has the 👍.
pub async fn approve(
    relay: &Relay,
    ask: &Note,
    shown: &Also,
    trust: &Trust,
    now: u64,
) -> (Reach, String) {
    let look = async || {
        let mut all = read(relay, std::slice::from_ref(ask), trust, now).await;
        all.remove(&ask.id).unwrap_or(Reach::Ask)
    };
    let (what, title) = (shown.kind.name(), &shown.title);
    let no = |why: &str| format!("{what} is NOT approved: {why} ({title})");
    let yes = || {
        let said = match shown.kind {
            Kind::BigItem => format!("approved {what}: {title}"),
            Kind::MergeCard => format!("your 👍 is on {what}: {title}"),
        };
        (Reach::Had(shown.clone()), said)
    };
    let me = relay.keys.public_key().to_hex();
    let (open, now_is) = tokio::join!(still_open(relay, ask, &me), look());
    match now_is {
        Reach::Had(a) if a.target == shown.target => return yes(),
        Reach::Also(a) if a == *shown => match open {
            Ok(true) => {}
            Ok(false) => return (Reach::Ask, no("the ask was closed meanwhile")),
            Err(e) => {
                let said = no(&format!("couldn't check the ask first: {e}"));
                return (Reach::Also(a), said);
            }
        },
        Reach::Unread(k, why) => {
            let said = no(&format!("couldn't check it first: {why}"));
            return (Reach::Unread(k, why), said);
        }
        other => return (other, no("it changed since the row was drawn")),
    }
    let sent = async {
        let b = buzz_sdk::build_reaction(EventId::from_hex(&shown.target)?, THUMBS_UP)?;
        relay.publish(&relay.sign(b)?).await
    };
    let Err(e) = sent.await else { return yes() };
    if refused(&e) {
        return (Reach::Also(shown.clone()), no(&e.to_string()));
    }
    // No answer: the relay may have it, or store it yet. Only a 👍 that is
    // there says something.
    match look().await {
        Reach::Had(a) if a.target == shown.target => yes(),
        r => (
            r,
            format!("can't tell if {what} is approved: {e} ({title})"),
        ),
    }
}

/// Send the vote `ev`, and with `also` (the ask, and what the row showed)
/// the 👍 on its big item: [`approve`]. The vote's own result, its label
/// with how the other went, and where the ask's [`Reach`] stands.
pub async fn vote(
    relay: &Relay,
    ev: &Event,
    label: String,
    also: Option<(Note, Also)>,
    trust: &Trust,
    now: u64,
) -> (anyhow::Result<()>, String, Option<(String, Reach)>) {
    let Some((ask, also)) = also else {
        return (relay.publish(ev).await, label, None);
    };
    let (sent, (reach, said)) =
        tokio::join!(relay.publish(ev), approve(relay, &ask, &also, trust, now));
    (sent, format!("{label}; {said}"), Some((ask.id, reach)))
}

impl Board {
    /// What a vote for action `i` also approves. A merge card's 👍 is an
    /// action of its own, after the note's, as a 👍 on its row does nothing.
    pub fn also(&self, n: &Note, i: usize) -> Option<&Also> {
        let Some(Reach::Also(a)) = self.reach.get(&n.id) else {
            return None;
        };
        let at = match a.kind {
            Kind::BigItem => yes(n)?,
            Kind::MergeCard => n.actions.len(),
        };
        (i == at).then_some(a)
    }

    /// The row's line on what else its 👍 does ([`Reach::line`]).
    pub fn reach_line(&self, n: &Note) -> Option<String> {
        self.reach.get(&n.id)?.line()
    }

    /// The open asks that may reach further, for [`read`]: every one, or
    /// only those not read yet.
    pub fn reaching(&self, every: bool) -> Vec<Note> {
        self.open_requests()
            .into_iter()
            .filter(|n| every || !self.reach.contains_key(&n.id))
            .filter(|n| points_at(n).is_some())
            .cloned()
            .collect()
    }

    /// [`read`]'s answers. An approval on its way settles its own.
    pub fn reached(&mut self, read: HashMap<String, Reach>) {
        for (id, r) in read {
            if !matches!(self.reach.get(&id), Some(Reach::Sending(_))) {
                self.reach.insert(id, r);
            }
        }
    }

    /// A vote's name for its notice: on a 👍 that may be for a big item
    /// nobody could look up, that it is only on the ask.
    pub fn vote_label(&self, n: &Note, i: usize) -> String {
        let name = &n.actions[i].name;
        let unknown = matches!(self.reach.get(&n.id), None | Some(Reach::Unread(..)));
        match points_at(n) {
            Some((Kind::BigItem, ..)) if unknown && yes(n) == Some(i) => {
                format!("{name} (only on the ask: not checked for a big item)")
            }
            _ => name.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checklist::{DEFAULT_OWNER, DEFAULT_WATCHER};
    use crate::control::{DEFAULT_CHANNEL, DETAILS_FENCE, parse_note};
    use nostr::Keys;
    use serde_json::Value;
    use std::sync::{Arc, Mutex};

    const CH: &str = "552aa6e7-fa3f-4288-9103-42f456ff9e8c";
    const CARDS: &str = "152931f1-eac6-47c7-9bc0-d5d6db0e601e";
    const AGENT: &str = "f020f0378f36ade38acadcce6c024b4c1bb77f05d607213f2b7674a1a4817da3";
    const REQ: &str = "57414850d3407bad9b5d5ed62a8392e25996aaecbc45c1530929be1a55b316e0";
    const CARD: &str = "7e9de5441193998c661badf3e00b875d926c680d402cdfc25c298e9ae54aef50";
    const PR: &str = "0cb0f1e4efa9b2a23b3a3eba523418056db83f01916a377112422e1a8a967526";
    const NOW: u64 = 1_798_835_000;
    const AT: u64 = NOW - 300;

    /// An event as the relay hands it out (nobody here checks its `sig`).
    fn ev(id: &str, by: &str, kind: u16, at: u64, content: &str, tags: Value) -> Event {
        serde_json::from_value(
            json!({"id": id, "pubkey": by, "kind": kind, "created_at": at,
            "content": content, "tags": tags, "sig": "0".repeat(128)}),
        )
        .unwrap()
    }

    fn id(c: char) -> String {
        c.to_string().repeat(64)
    }

    fn link(ch: &str, id: &str) -> String {
        format!("buzz://message?channel={ch}&id={id}&thread={id}")
    }

    fn ask(what: &str, to_do: &str, link: &str, actions: &[[&str; 2]]) -> Note {
        let d = json!({"level": "waiting", "what": what, "do": to_do,
            "cost": "#everything-app waits on you", "channel": CH, "link": link});
        let mut tags = vec![
            json!(["h", DEFAULT_CHANNEL]),
            json!(["control-topic", "ask"]),
            json!(["control-source", "conversation"]),
            json!(["control-approver", DEFAULT_OWNER]),
        ];
        tags.extend(actions.iter().map(|[n, e]| json!(["control-action", n, e])));
        let text = format!("Waiting on you: {what}\n\n{DETAILS_FENCE}\n{d}\n```");
        parse_note(&ev(&id('a'), DEFAULT_WATCHER, 9, AT, &text, json!(tags))).unwrap()
    }

    const PENCIL: &str = "Thumbs-up to start the Pencil big item?";

    #[test]
    fn only_a_question_to_start_it_counts() {
        for yes in [
            PENCIL,
            // ec808ed7, the real one.
            "Thumbs-up to start the Pencil big item (say or type anything, replaces the broken search bar and mics)?",
            "Ok to start the Pencil?",
            "#everything-app: OK to start the Pencil?",
            "Can we build the Pencil?",
            "👍 to begin the Pencil?",
            "Start the Pencil?",
        ] {
            assert!(to_start(yes), "{yes}");
        }
        // judgebot 2edf6e0a: a yes to each of these approved the Pencil.
        for no in [
            "Ok to scrap the Pencil big item?",
            "Approve dropping the Pencil big item?",
            "Approve postponing the Pencil to February?",
            "Ok to split the Pencil into two big items?",
            "Start the Pencil now or in January?",
            "Start the Pencil (now or in January?",
            "Ok to rename it before we start the Pencil?",
            "Should we start over on the Pencil?",
            "Start the Pencil after the release?",
            "Was it right to start the Pencil?",
            "Scrap this: ok to start the Pencil?",
            "Ok?",
            "",
        ] {
            assert!(!to_start(no), "{no}");
        }
    }

    /// Ask ec808ed7: about the request of the Pencil big item.
    fn big_ask(what: &str) -> Note {
        ask(what, "Answer taskbot", &link(CH, REQ), &[["ok", "👍"]])
    }

    fn header(by: &str, at: u64) -> Event {
        let d = format!("buzz-checklist/header/{CH}/{by}");
        let tags = json!([
            ["d", d],
            ["h", CH],
            ["t", "buzz-checklist"],
            ["channel", CH],
            ["checklist-type", "header"]
        ]);
        let id = format!("{:064x}", at ^ u64::from_str_radix(&by[..8], 16).unwrap());
        let c = json!({"title": "t", "mode": "running"}).to_string();
        ev(&id, by, 30471, at, &c, tags)
    }

    fn item(iid: &str, by: &str, content: Value) -> Event {
        let d = format!("buzz-checklist/item/{CH}/{by}/{iid}");
        let tags = json!([
            ["d", d],
            ["h", CH],
            ["t", "buzz-checklist"],
            ["channel", CH],
            ["checklist-type", "item"]
        ]);
        let id = format!("{iid:0>64}");
        ev(&id, by, 30470, AT, &content.to_string(), tags)
    }

    fn request(by: &str, ch: &str, text: &str) -> Event {
        ev(REQ, by, 9, AT, text, json!([["h", ch]]))
    }

    fn thumb(by: &str, on: &str, emoji: &str) -> Event {
        ev(&id('f'), by, 7, AT + 5, emoji, json!([["e", on]]))
    }

    const ASKED: &str = "New big item: The Pencil in this app. Why: the search bar is broken";

    fn pencil() -> Value {
        json!({"text": "The Pencil\nin this\u{202E} app", "status": "open", "request": REQ})
    }

    /// What the relay has for the Pencil ask, its item still proposed.
    fn big_read() -> Vec<Event> {
        vec![
            request(AGENT, CH, ASKED),
            header(AGENT, AT),
            item("0000beef", AGENT, pencil()),
        ]
    }

    fn says(n: &Note, read: &[Event]) -> Reach {
        reach(n, read, &Trust::default(), DEFAULT_OWNER, NOW)
    }

    fn big() -> Also {
        Also {
            kind: Kind::BigItem,
            target: REQ.into(),
            title: "The Pencil in this app".into(),
        }
    }

    #[test]
    fn an_ask_about_a_proposed_big_item_reaches_its_request() {
        let n = big_ask(PENCIL);
        let r = says(&n, &big_read());
        assert_eq!(r, Reach::Also(big()));
        // One plain line: no break, no direction override.
        assert_eq!(
            r.line().unwrap(),
            "👍 also approves the big item: The Pencil in this app"
        );
        // Their 👍 is there, in any skin tone: no second one. Another
        // person's, or theirs on another message, is not it.
        let with = |e: Event| {
            let mut v = big_read();
            v.push(e);
            says(&n, &v)
        };
        assert_eq!(with(thumb(DEFAULT_OWNER, REQ, "👍🏽")), Reach::Had(big()));
        for e in [
            thumb(AGENT, REQ, "👍"),
            thumb(DEFAULT_OWNER, &id('b'), "👍"),
            thumb(DEFAULT_OWNER, REQ, "👀"),
        ] {
            assert_eq!(with(e), Reach::Also(big()));
        }
        // Only the owner's 👍 approves, so nobody else's app says it does.
        let trust = Trust::default();
        assert_eq!(reach(&n, &big_read(), &trust, AGENT, NOW), Reach::Ask);
    }

    /// Everything that keeps the 👍 on the ask.
    #[test]
    fn a_big_item_s_ask_that_is_unclear_reaches_only_itself() {
        let read = big_read();
        let multi = [
            "2 things: start the Pencil? drop step 4?",
            "Three things: start the Pencil, drop step 4, and merge",
            "Start the Pencil? And may judgebot suspend people?",
        ];
        for what in multi {
            assert_eq!(says(&big_ask(what), &read), Reach::Ask, "{what}");
        }
        for what in [
            "Drop the Pencil big item?",
            "Don't start the Pencil yet?",
            "Park the go for the Pencil until March?",
            "Is the Pencil the right name?",
        ] {
            assert_eq!(says(&big_ask(what), &read), Reach::Ask, "{what}");
        }
        // It links another message of that thread, or of another channel.
        let other = format!("buzz://message?channel={CH}&id={}&thread={REQ}", id('b'));
        for l in [other, link(CARDS, REQ), format!("buzz://channel/{CH}")] {
            let n = ask(PENCIL, "Answer", &l, &[["ok", "👍"]]);
            let mut v = big_read();
            v.push(ev(&id('b'), AGENT, 9, AT, ASKED, json!([["h", CH]])));
            assert_eq!(says(&n, &v), Reach::Ask, "{l}");
        }
        // Its 👍 is one answer of a question, or there is none.
        for a in [
            [["sqlite", "👍"], ["postgres", "❤️"]],
            [["ok", "✅"], ["no", "👎"]],
        ] {
            let n = ask(PENCIL, "Answer", &link(CH, REQ), &a);
            assert_eq!(says(&n, &read), Reach::Ask, "{a:?}");
        }
        let n = big_ask(PENCIL);
        let item_is = |c: Value| vec![read[0].clone(), read[1].clone(), item("0000beef", AGENT, c)];
        let mut no = pencil();
        no["parent"] = json!("0000cafe");
        let mut blank = pencil();
        blank["text"] = json!(" \n");
        // Another item's request; a sub-item; nothing to show for it.
        for c in [json!({"text": "x", "request": id('b')}), no, blank] {
            assert_eq!(says(&n, &item_is(c.clone())), Reach::Ask, "{c}");
        }
        // No list; two items of one request; a contested list; an item on
        // a list that doesn't drive; the request not read.
        assert_eq!(says(&n, &read[..1]), Reach::Ask);
        assert_eq!(says(&n, &read[1..]), Reach::Ask);
        let more = |e: Vec<Event>| [read.clone(), e].concat();
        let twice = more(vec![item("0000cafe", AGENT, pencil())]);
        assert_eq!(says(&n, &twice), Reach::Ask);
        let mallory = id('c');
        assert_eq!(says(&n, &more(vec![header(&mallory, AT)])), Reach::Ask);
        // An item that names a message which is no request, or not its
        // maker's: a merge card, a person's words, a request elsewhere.
        for r in [
            request(REPOBOT, CH, &card_text("x")),
            request(AGENT, CH, "Delete the old backups?"),
            request(&mallory, CH, ASKED),
            request(AGENT, CARDS, ASKED),
        ] {
            let v = vec![r, read[1].clone(), read[2].clone()];
            assert_eq!(says(&n, &v), Reach::Ask, "{:?}", v[0].content);
        }
    }

    fn card_text(title: &str) -> String {
        format!(
            "**merge** ready: PR “{title}” into `skills` main.\nreviewed head `52656ac7`, \
             approved in {}\n\n@lucian react 👍 to approve. Valid 48h; voided if the PR head \
             moves.\n\nrepobot-card: verb=merge trigger={} repo=skills pr={PR} head=52656ac7 \
             thumb=approver",
            link(CARDS, &id('e')),
            id('e')
        )
    }

    const TITLE: &str = "alerts-triage: read a report's private note before judging it";

    fn card(by: &str, text: &str) -> Event {
        ev(CARD, by, 9, AT, text, json!([["h", CARDS]]))
    }

    /// Ask 3c9c6601: the ask manager's row about one merge card.
    fn card_ask(at: &str, actions: &[[&str; 2]]) -> Note {
        let what = "On the merge card, not on this row: 👍 the skills merge card so the agent \
                    may read its private note?";
        let to_do = format!(
            "React 👍 on the merge card itself. judgebot links it in the thread in #fixes: open \
             this row, then the card. A reaction on this row merges nothing, it only dismisses \
             the row. The card: {at}"
        );
        ask(what, &to_do, &link(CH, &id('b')), actions)
    }

    fn row() -> Note {
        card_ask(&link(CARDS, CARD), &[["dismiss", "✖️"]])
    }

    fn merge() -> Also {
        Also {
            kind: Kind::MergeCard,
            target: CARD.into(),
            title: format!("{TITLE} (skills)"),
        }
    }

    fn end(by: &str, line: &str) -> Event {
        let tags = json!([["h", CARDS], ["e", CARD, "", "reply"]]);
        ev(&id('d'), by, 9, AT + 9, line, tags)
    }

    #[test]
    fn a_merge_card_s_row_reaches_the_card_while_it_waits() {
        let c = card(REPOBOT, &card_text(TITLE));
        let r = says(&row(), std::slice::from_ref(&c));
        assert_eq!(r, Reach::Also(merge()));
        assert_eq!(
            r.line().unwrap(),
            format!("👍 approve merge: {TITLE} (skills)")
        );
        let with = |e: Event| says(&row(), &[c.clone(), e]);
        // A bare 👍 or + of theirs is there; anything else merges nothing.
        for e in ["👍", "+"] {
            assert_eq!(with(thumb(DEFAULT_OWNER, CARD, e)), Reach::Had(merge()));
        }
        for e in [
            thumb(DEFAULT_OWNER, CARD, "👍🏽"),
            thumb(DEFAULT_OWNER, CARD, "👀"),
            thumb(AGENT, CARD, "👍"),
            // Only repobot ends a card, and only the one it names.
            end(AGENT, &format!("repobot-void: card={CARD}")),
            end(REPOBOT, &format!("repobot-void: card={}", id('b'))),
            end(REPOBOT, "approved by judgebot"),
        ] {
            assert_eq!(with(e), Reach::Also(merge()));
        }
        for line in [
            format!("Voided: the head moved.\n\nrepobot-void: card={CARD} reason=head"),
            format!("Merged.\n\nrepobot-result: card={CARD} ok=yes"),
            format!("repobot-result: card={CARD} ok=no reason=x"),
        ] {
            assert_eq!(with(end(REPOBOT, &line)), Reach::Over, "{line}");
        }
        // Merged on their 👍: theirs, not over.
        let merged = end(REPOBOT, &format!("repobot-result: card={CARD} ok=yes"));
        let read = [c.clone(), thumb(DEFAULT_OWNER, CARD, "👍"), merged];
        assert_eq!(says(&row(), &read), Reach::Had(merge()));
        let at = |now| {
            reach(
                &row(),
                std::slice::from_ref(&c),
                &Trust::default(),
                DEFAULT_OWNER,
                now,
            )
        };
        assert_eq!(at(AT + CARD_TTL - 1), Reach::Also(merge()));
        assert_eq!(at(AT + CARD_TTL), Reach::Over);
        // A long title is cut, and can't pass for another line.
        let long = card(
            REPOBOT,
            &card_text(&format!("a\u{202E}b\u{7}{}", "x".repeat(900))),
        );
        let Reach::Also(a) = says(&row(), &[long]) else {
            panic!()
        };
        assert!(a.title.starts_with("a b xxx") && a.title.ends_with("... (skills)"));
        assert_eq!(a.title.chars().count(), 200 + " (skills)".len());
    }

    #[test]
    fn what_is_no_merge_card_s_row_or_no_card_gets_no_approving() {
        let c = card(REPOBOT, &card_text(TITLE));
        let dismiss = [["dismiss", "✖️"]];
        let good = link(CARDS, CARD);
        // Not the ask manager's, or not its row for a card only they can merge.
        let (mut by_agent, mut source) = (row(), row());
        by_agent.author = AGENT.into();
        source.source = Some("taskbot".into());
        for n in [
            by_agent,
            source,
            card_ask(&good, &[["merge", "👍"]]),
            card_ask(&good, &[["dismiss", "✖️"], ["ok", "👍"]]),
            card_ask(&format!("{good} or the next one"), &dismiss),
            card_ask("the skills one", &dismiss),
        ] {
            assert_eq!(says(&n, std::slice::from_ref(&c)), Reach::Ask);
        }
        // No card, someone else's, another verb, another shape, in another
        // channel than the row says.
        let text = card_text(TITLE);
        let mut moved = c.clone();
        moved.tags = nostr::Tags::parse([["h", CH]]).unwrap();
        for read in [
            vec![],
            vec![card(AGENT, &text)],
            vec![card(REPOBOT, &text.replace("verb=merge", "verb=promote"))],
            vec![card(REPOBOT, &text.replace("repo=skills", "repo=platform"))],
            vec![card(REPOBOT, &text.replace("pr=", "was="))],
            vec![card(REPOBOT, &card_text("two\nlines"))],
            vec![card(REPOBOT, &card_text(" "))],
            vec![moved],
        ] {
            let r = says(&row(), &read);
            assert!(matches!(r, Reach::Unread(Kind::MergeCard, _)), "{r:?}");
            assert!(r.line().unwrap().starts_with("no approving from here: "));
        }
    }

    /// This ask as the relay has it.
    fn ask_event(n: &Note) -> Event {
        let mut tags = vec![
            json!(["h", DEFAULT_CHANNEL]),
            json!(["control-topic", "ask"]),
            json!(["control-source", "conversation"]),
            json!(["control-approver", DEFAULT_OWNER]),
        ];
        let acts = n.actions.iter();
        tags.extend(acts.map(|a| json!(["control-action", a.name, a.emoji])));
        let d = n.details.as_ref().unwrap();
        let text = format!("x\n\n{DETAILS_FENCE}\n{d}\n```");
        ev(&n.id, DEFAULT_WATCHER, 9, AT, &text, json!(tags))
    }

    /// A board with this ask, its 👍 reaching `r`.
    fn board(n: &Note, r: Option<Reach>) -> Board {
        let mut b = Board::new(DEFAULT_CHANNEL);
        b.apply(&ask_event(n));
        b.reach.extend(r.map(|r| (n.id.clone(), r)));
        b
    }

    #[test]
    fn the_second_thumb_goes_with_one_action_only() {
        let yes_no = [["no", "👎"], ["yes", "👍"]];
        let n = ask(PENCIL, "Answer", &link(CH, REQ), &yes_no);
        let b = board(&n, Some(Reach::Also(big())));
        assert_eq!(
            [0, 1, 2].map(|i| b.also(&n, i).is_some()),
            [false, true, false]
        );
        assert!(b.can_vote(&n, 2, DEFAULT_OWNER).is_err());
        assert_eq!(b.vote_label(&n, 1), "yes");
        // Not looked up: the vote's notice says it is only on the ask.
        let only = "yes (only on the ask: not checked for a big item)";
        for r in [None, Some(Reach::Unread(Kind::BigItem, "no".into()))] {
            let b = board(&n, r);
            assert!(b.also(&n, 1).is_none());
            assert_eq!([0, 1].map(|i| b.vote_label(&n, i)), ["no", only]);
        }
        // A card's 👍 is its own action, after dismiss, and only while the
        // ask is open and nothing is on its way.
        let n = row();
        let mut b = board(&n, Some(Reach::Also(merge())));
        assert_eq!(
            [0, 1, 2].map(|i| b.also(&n, i).is_some()),
            [false, true, false]
        );
        assert!(b.can_vote(&n, 1, DEFAULT_OWNER).is_ok());
        assert!(b.can_vote(&n, 1, AGENT).is_err());
        b.reach.insert(n.id.clone(), Reach::Sending(merge()));
        assert!(b.can_vote(&n, 1, DEFAULT_OWNER).is_err());
        // A read from before doesn't bring the button back.
        b.reached([(n.id.clone(), Reach::Also(merge()))].into());
        assert!(b.also(&n, 1).is_none());
        b.reach.insert(n.id.clone(), Reach::Also(merge()));
        assert_eq!((b.reaching(true).len(), b.reaching(false).len()), (1, 0));
        b.apply(&thumb(DEFAULT_OWNER, &n.id, "✖️"));
        assert!(b.can_vote(&n, 1, DEFAULT_OWNER).is_err());
        assert!(b.reaching(true).is_empty());
    }

    /// What the relay of [`relay`] does with a 👍.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Does {
        Takes,
        Refuses,
        /// It has one by that person with that emoji.
        Duplicate,
        /// Stored, then no answer.
        Lost,
        /// Not stored, no answer.
        Drops,
        /// Not stored, no answer, and no reads after.
        Dies,
    }

    type Sent = Arc<Mutex<Vec<Value>>>;

    /// A relay with `evs`, answering by ids, kinds, authors and #e, and what
    /// it was sent.
    fn relay(evs: Vec<Event>, does: Does, me: Keys) -> (Relay, Sent) {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let sent = Sent::default();
        let log = sent.clone();
        std::thread::spawn(move || {
            let mut evs: Vec<Value> = evs.iter().map(|e| json!(e)).collect();
            let mut dead = false;
            for mut c in server.incoming().flatten() {
                let (mut req, mut buf) = (vec![], [0u8; 1 << 14]);
                let body = loop {
                    let n = c.read(&mut buf).unwrap_or(0);
                    req.extend_from_slice(&buf[..n]);
                    let s = String::from_utf8_lossy(&req);
                    let b = s.split_once("\r\n\r\n").map_or("", |b| b.1);
                    match serde_json::from_str::<Value>(b) {
                        Ok(v) => break v,
                        Err(_) if n == 0 => break Value::Null,
                        Err(_) => {}
                    }
                };
                let mut code = 200;
                let answer = if req.starts_with(b"POST /events") {
                    log.lock().unwrap().push(body.clone());
                    if matches!(does, Does::Takes | Does::Lost) {
                        evs.push(body);
                    }
                    let dup = "duplicate: reaction already exists";
                    match does {
                        Does::Takes => json!({"accepted": true, "message": ""}),
                        Does::Refuses => json!({"accepted": false, "message": "blocked"}),
                        Does::Duplicate => json!({"accepted": false, "message": dup}),
                        Does::Lost | Does::Drops => continue,
                        Does::Dies => {
                            dead = true;
                            continue;
                        }
                    }
                } else if dead {
                    code = 400;
                    json!("no")
                } else {
                    let has = |f: &Value, k: &str, v: &Value| {
                        f[k].as_array().is_none_or(|a| a.contains(v))
                    };
                    let hit = |e: &&Value| {
                        body.as_array().unwrap().iter().any(|f| {
                            let tag = |k: &str| {
                                let tags = e["tags"].as_array().unwrap().iter();
                                f[format!("#{k}")].is_null()
                                    || tags
                                        .filter(|t| t[0] == k)
                                        .any(|t| has(f, &format!("#{k}"), &t[1]))
                            };
                            has(f, "ids", &e["id"])
                                && has(f, "kinds", &e["kind"])
                                && has(f, "authors", &e["pubkey"])
                                && tag("e")
                                && tag("h")
                        })
                    };
                    json!(evs.iter().filter(hit).collect::<Vec<_>>())
                };
                let a = answer.to_string();
                let n = a.len();
                let _ = write!(
                    c,
                    "HTTP/1.1 {code} x\r\ncontent-length: {n}\r\nconnection: close\r\n\r\n{a}"
                );
            }
        });
        (Relay::new(&url, me, None).unwrap(), sent)
    }

    /// The approval of `shown` with a relay that has `evs` and `does`: where
    /// it stands, what it says, and the 👍s sent.
    async fn approving(
        n: &Note,
        shown: &Also,
        evs: Vec<Event>,
        does: Does,
    ) -> (Reach, String, usize) {
        let me = Keys::generate();
        let trust = Trust {
            owner: me.public_key().to_hex(),
            ..Trust::default()
        };
        let (r, sent) = relay([evs, vec![ask_event(n)]].concat(), does, me);
        let (reach, said) = approve(&r, n, shown, &trust, NOW).await;
        let sent = sent.lock().unwrap();
        for v in sent.iter() {
            assert_eq!(
                (&v["kind"], &v["content"], &v["tags"]),
                (&json!(7), &json!("👍"), &json!([["e", shown.target]]))
            );
        }
        (reach, said, sent.len())
    }

    #[tokio::test]
    async fn an_approval_is_claimed_only_when_the_relay_has_it() {
        let cards = || vec![card(REPOBOT, &card_text(TITLE))];
        for (n, a, evs, what) in [
            (big_ask(PENCIL), big(), big_read(), "the big item"),
            (row(), merge(), cards(), "the merge card"),
        ] {
            for does in [Does::Takes, Does::Duplicate, Does::Lost] {
                let (reach, said, sent) = approving(&n, &a, evs.clone(), does).await;
                assert_eq!((reach, sent), (Reach::Had(a.clone()), 1), "{does:?}");
                let so = [
                    format!("approved {what}: "),
                    format!("your 👍 is on {what}: "),
                ];
                assert!(so.contains(&said.replace(&a.title, "")), "{said}");
            }
            for (does, want) in [
                (Does::Refuses, format!("{what} is NOT approved: ")),
                (Does::Drops, format!("can't tell if {what} is approved: ")),
            ] {
                let (reach, said, sent) = approving(&n, &a, evs.clone(), does).await;
                assert_eq!((reach, sent), (Reach::Also(a.clone()), 1), "{does:?}");
                assert!(said.starts_with(&want), "{said}");
            }
            // Its agent closed the ask, which this app hasn't heard.
            let tags = json!([
                ["h", DEFAULT_CHANNEL],
                ["e", n.id, "", "reply"],
                ["control-status", "closed", "withdrawn"]
            ]);
            let close = ev(&id('9'), AGENT, 9, AT + 9, "found a bug", tags);
            let closed = [evs.clone(), vec![close]].concat();
            let (_, said, sent) = approving(&n, &a, closed, Does::Takes).await;
            assert!(sent == 0 && said.contains("the ask was closed"), "{said}");
            let (reach, said, sent) = approving(&n, &a, evs, Does::Dies).await;
            assert!(matches!(reach, Reach::Unread(..)) && sent == 1);
            assert!(said.starts_with(&format!("can't tell if {what} is approved: ")));
        }
    }

    /// Between the row and the tap the card was voided, or the item became
    /// another one: no 👍 is sent.
    #[tokio::test]
    async fn nothing_is_sent_once_the_row_no_longer_holds() {
        let over = end(REPOBOT, &format!("repobot-void: card={CARD}"));
        let c = card(REPOBOT, &card_text(TITLE));
        let (reach, said, sent) = approving(&row(), &merge(), vec![c, over], Does::Takes).await;
        assert_eq!((reach, sent), (Reach::Over, 0));
        assert!(said.starts_with("the merge card is NOT approved: it changed"));
        let mut evs = big_read();
        evs[2] = item(
            "0000beef",
            AGENT,
            json!({"text": "Drop prod", "request": REQ}),
        );
        let (_, said, sent) = approving(&big_ask(PENCIL), &big(), evs, Does::Takes).await;
        assert!(sent == 0 && said.starts_with("the big item is NOT approved: it changed"));
        // No relay at all.
        let (reach, said, sent) = approving(&big_ask(PENCIL), &big(), vec![], Does::Takes).await;
        assert!(reach == Reach::Ask && sent == 0 && said.contains("NOT approved"));
    }

    /// The ask's own vote and the big item's 👍 each say how they went.
    #[tokio::test]
    async fn a_vote_s_label_says_how_the_big_item_went() {
        let me = Keys::generate();
        let trust = Trust {
            owner: me.public_key().to_hex(),
            ..Trust::default()
        };
        let n = big_ask(PENCIL);
        for (does, want) in [
            (
                Does::Takes,
                "ok; approved the big item: The Pencil in this app",
            ),
            (
                Does::Refuses,
                "ok; the big item is NOT approved: relay rejected event: blocked",
            ),
        ] {
            let (r, sent) = relay([big_read(), vec![ask_event(&n)]].concat(), does, me.clone());
            let on = EventId::from_hex(&n.id).unwrap();
            let v = r.sign(buzz_sdk::build_reaction(on, "👍").unwrap()).unwrap();
            let also = Some((n.clone(), big()));
            let (res, label, reach) = vote(&r, &v, "ok".into(), also, &trust, NOW).await;
            assert!(res.is_ok() == (does == Does::Takes) && reach.unwrap().0 == n.id);
            assert!(label.starts_with(want), "{label}");
            assert_eq!(sent.lock().unwrap().len(), 2);
            // Without one, a vote is a vote.
            let (_, label, reach) = vote(&r, &v, "ok".into(), None, &trust, NOW).await;
            assert!(label == "ok" && reach.is_none() && sent.lock().unwrap().len() == 3);
        }
    }
}
