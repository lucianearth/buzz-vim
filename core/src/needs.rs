//! "Needs you": what waits on the operator, derived from relay data
//! only (messages, profiles, checklist records), so both apps show the same
//! rows and nothing is a local flag.
//!
//! Needs an answer: channels the watcher says wait on him (stalled, waiting
//! on lucian, waiting on release), a contested
//! channel whose lists run, and people's @mentions and DMs he hasn't
//! answered. Bots' @mentions don't count. A message row clears once he posts in its
//! thread (in a DM: anywhere in it) after the message; a watch row once he
//! posts anywhere in the channel after its ask (the watcher's rule; a
//! release row only in its thread) or the record moves on; an item row once
//! the record moves on.
//!
//! Asks: each open ask (ask/1, a request note in #control) naming him as
//! approver is a row by its level, ahead of the rest, until its own close
//! rule closes it (`control::Board::status`) or the watcher marks it
//! ask-relayed (he answered an agent's ask in its linked thread: aei
//! ask-push `needs_lucian`, the Live Activity's list); his posts elsewhere
//! never clear one.

use std::collections::HashMap;

use crate::checklist::{Checklists, WatchState};
use crate::control::{AskLevel, Board};
use crate::model::{Message, Store};
use crate::telemetry::Agents;

/// How far back an unanswered mention still counts.
pub const HORIZON: u64 = crate::unread::HORIZON;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// The watcher's state for the channel.
    Watch(WatchState),
    /// Two or more lists claim the channel and one runs: the owner picks a
    /// driver. Their creators.
    Contested(Vec<String>),
    /// A person @mentioned him.
    Mention,
    /// A person wrote to him in a DM.
    Dm,
    /// An open ask in #control, at its level.
    Ask(AskLevel),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub reason: Reason,
    pub channel: String,
    /// Pubkey of whoever asks; "" when nobody is known (the watcher alone).
    pub who: String,
    /// One line.
    pub text: String,
    /// When it started waiting: the message's time, the watch's `since`,
    /// the item's last update.
    pub at: u64,
    /// The message to open at, if there is one.
    pub message: Option<String>,
    /// The thread a reply goes into (None: the channel itself).
    pub thread: Option<String>,
    /// Stable while the row stands for the same thing: notifications and
    /// the jump key go by it.
    pub key: String,
}

impl Row {
    /// Where opening the row goes: the message (in its thread), else the
    /// thread, else the channel.
    pub fn link(&self) -> String {
        let ch = &self.channel;
        match (&self.message, &self.thread) {
            (Some(id), t) => crate::checklist::message_link(ch, id, t.as_deref()),
            (None, Some(t)) => format!("buzz://message?channel={ch}&id={t}&thread={t}"),
            (None, None) => format!("buzz://message?channel={ch}"),
        }
    }

    /// Short tag for the row's kind.
    pub fn label(&self) -> String {
        match &self.reason {
            Reason::Watch(s) => s.label(),
            Reason::Contested(_) => "contested".into(),
            Reason::Mention => "mention".into(),
            Reason::Dm => "dm".into(),
            Reason::Ask(l) => l.label().into(),
        }
    }
}

impl Reason {
    /// An open ask's level; None for every other row.
    pub fn ask_level(&self) -> Option<AskLevel> {
        match self {
            Reason::Ask(l) => Some(*l),
            Reason::Watch(_) | Reason::Contested(_) | Reason::Mention | Reason::Dm => None,
        }
    }
}

/// A bot, as the apps already tell: a NIP-OA or channel `bot` role on its
/// profile, an agent we've seen telemetry or presence from, or the watcher.
pub fn is_bot(store: &Store, agents: &Agents, lists: &Checklists, pk: &str) -> bool {
    store.profiles.get(pk).is_some_and(|p| p.is_agent)
        || agents.by_pubkey.contains_key(pk)
        || lists.trust.watchers.iter().any(|w| w == pk)
}

/// The first non-empty line, trimmed.
pub fn one_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

/// What the rows read, across `channels` (the ones we're in): mentions of
/// the operator, his own posts (they answer), every DM message (not every
/// client p-tags DMs) and the checklist records. `since` = None asks for
/// history over the horizon; Some(now) is the live tail. The relay only
/// tails channel events for a REQ with `#h`, so the ids go in every filter.
/// History asks for his posts and the records one channel at a time: the
/// relay caps each filter at 1000 events, which all channels together
/// could pass.
pub fn filters(
    channels: &[String],
    dms: &[String],
    operator: &str,
    now: u64,
    live: bool,
) -> Vec<serde_json::Value> {
    use serde_json::json;
    let kinds = crate::model::UNREAD_KINDS;
    let (since, limit) = if live {
        (now, 0)
    } else {
        (now.saturating_sub(HORIZON), 1000)
    };
    let chans: Vec<&String> = channels.iter().take(2000).collect();
    if chans.is_empty() {
        return vec![];
    }
    let checklist = crate::checklist::KINDS;
    let tag = crate::checklist::TAG;
    let mut f = vec![
        json!({"kinds": kinds, "#h": chans, "#p": [operator], "since": since, "limit": limit}),
    ];
    if live {
        f.push(
            json!({"kinds": kinds, "#h": chans, "authors": [operator], "since": since, "limit": 0}),
        );
        f.push(json!({"kinds": checklist, "#h": chans, "#t": [tag], "since": now, "limit": 0}));
    } else {
        for c in &chans {
            f.push(json!({"kinds": kinds, "#h": [c], "authors": [operator], "since": since, "limit": 1000}));
            f.push(json!({"kinds": checklist, "#h": [c], "#t": [tag], "since": 0, "limit": 500}));
        }
    }
    // His mode picks (chanmode): one replaceable record per channel. The
    // relay keeps 30078 global, so `#h` never matches it: ask by `#d`.
    let (mode_since, mode_limit) = if live { (now, 0) } else { (0, 500) };
    let ds: Vec<String> = chans
        .iter()
        .map(|c| format!("{}{c}", crate::chanmode::D_PREFIX))
        .collect();
    f.push(
        json!({"kinds": [crate::chanmode::KIND], "#d": ds, "authors": [operator],
        "since": mode_since, "limit": mode_limit}),
    );
    if !dms.is_empty() {
        f.push(json!({"kinds": kinds, "#h": dms, "since": since, "limit": limit}));
    }
    f
}

/// Channels whose checklist records filled the history's one page
/// (`filters`, 500 per channel): their older items may be missing, so
/// [`fill_busy_lists`] pages them in full.
pub fn busy_lists(events: &[nostr::Event]) -> Vec<String> {
    let mut n: HashMap<&str, usize> = HashMap::new();
    for e in events {
        if crate::checklist::KINDS.contains(&e.kind.as_u16())
            && let Some(h) = crate::model::tag(e, "h")
        {
            *n.entry(h).or_default() += 1;
        }
    }
    let mut out: Vec<String> = n
        .into_iter()
        .filter(|(_, k)| *k >= crate::relay::PAGE)
        .map(|(h, _)| h.to_string())
        .collect();
    out.sort();
    out
}

/// The history plus every checklist record of each busy list
/// ([`busy_lists`]). A failed page leaves that channel as it was.
pub async fn fill_busy_lists(
    relay: &crate::relay::Relay,
    mut events: Vec<nostr::Event>,
) -> Vec<nostr::Event> {
    for c in busy_lists(&events) {
        if let Ok(more) = relay
            .query_all(crate::checklist::Checklists::filter(&c))
            .await
        {
            events.extend(more);
        }
    }
    events
}

/// The highest level among the open asks in `rows`: the card's color.
pub fn top_ask(rows: &[Row]) -> Option<AskLevel> {
    rows.iter().filter_map(|r| r.reason.ask_level()).max()
}

/// One row per open ask on `control` that names `op` as an approver (only
/// those can he close) and the watcher hasn't marked ask-relayed: by level
/// (hurting first), then newest first.
fn ask_rows(control: &Board, op: &str) -> Vec<Row> {
    let mut asks: Vec<(AskLevel, &crate::control::Note)> = control
        .open_requests()
        .into_iter()
        .filter(|n| n.approvers.iter().any(|a| a == op))
        .filter(|n| !control.relayed(n))
        .filter_map(|n| Some((n.ask_level()?, n)))
        .collect();
    // Newest first already; the sort is stable.
    asks.sort_by_key(|(l, _)| std::cmp::Reverse(*l));
    asks.into_iter()
        .map(|(level, n)| {
            let what = n.details.as_ref().ok().and_then(|d| d["what"].as_str());
            Row {
                reason: Reason::Ask(level),
                channel: control.channel.clone(),
                who: n.author.clone(),
                text: one_line(what.unwrap_or(&n.summary)),
                at: n.created_at,
                message: Some(n.id.clone()),
                thread: None,
                key: format!("ask:{}", n.id),
            }
        })
        .collect()
}

/// Every row: the open asks on `control` (`ask_rows`), then the rest
/// oldest first.
/// The operator is the checklist owner (config `owner`, default lucian).
pub fn rows(
    store: &Store,
    lists: &Checklists,
    control: &Board,
    is_bot: impl Fn(&str) -> bool,
    now: u64,
) -> Vec<Row> {
    let op = lists.trust.owner.as_str();
    let watchers = &lists.trust.watchers;
    // channel -> the operator's posts there.
    let mut said: HashMap<&str, Vec<&Message>> = HashMap::new();
    for (id, ch) in &store.channels {
        for m in ch.messages.values() {
            if m.author == op && !m.deleted {
                said.entry(id.as_str()).or_default().push(m);
            }
        }
    }
    // Answered: he posted in that thread (a DM, or a row with no thread:
    // anywhere in the channel) after `at`.
    let answered = |channel: &str, thread: Option<&str>, at: u64| {
        let dm = store.channels.get(channel).is_some_and(|c| c.is_dm);
        said.get(channel).is_some_and(|posts| {
            posts.iter().any(|m| {
                m.created_at > at
                    && (dm
                        || thread.is_none()
                        || m.root.as_deref() == thread
                        || Some(m.id.as_str()) == thread)
            })
        })
    };
    let mut out = vec![];
    let mut pings: Vec<String> = vec![];
    for channel in lists.channels() {
        let header = lists.header(channel);
        let watch = lists.watch(channel);
        // The go message is often a reply in a thread, not a root: open the
        // thread it sits in, or the row lands on a one-message "thread".
        let root_of = |id: String| {
            store
                .channels
                .get(channel)
                .and_then(|c| c.messages.get(&id))
                .and_then(|m| m.root.clone())
                .unwrap_or(id)
        };
        let thread = watch
            .as_ref()
            .and_then(|w| w.thread.clone())
            .or_else(|| header.as_ref().and_then(|h| h.go.clone()))
            .map(root_of);
        if let Some(w) = watch.as_ref().filter(|w| w.state.needs_you()) {
            let ping = w
                .ping
                .as_ref()
                .and_then(|p| store.channels.get(channel).and_then(|c| c.messages.get(p)));
            let at = w.since.unwrap_or(w.updated_at);
            let anchor = ping.map_or(at, |m| m.created_at);
            let thread = thread
                .clone()
                .or_else(|| ping.map(|m| m.root.clone().unwrap_or_else(|| m.id.clone())));
            if let Some(p) = &w.ping {
                pings.push(p.clone());
            }
            // An ask (stalled, waiting on him) clears on any post of his in
            // the channel after it, in whatever thread: the watcher's own rule
            // (aei stall-judge.py, `owner_spoke`), which re-judges only once
            // the agent's turn goes quiet. A thread-only check kept a row up
            // that the watcher would clear (lucian 2026-11-18,
            // #data-round-nov). A release row waits on a card's thumb, not on
            // talk, so only a post in its thread clears it (judgebot).
            let scope = match w.state {
                WatchState::WaitingOnRelease => thread.as_deref(),
                _ => None,
            };
            if !answered(channel, scope, anchor) {
                let detail = if !w.reason.trim().is_empty() {
                    one_line(&w.reason)
                } else {
                    ping.map(|m| one_line(&m.content)).unwrap_or_default()
                };
                let label = w.state.label();
                out.push(Row {
                    reason: Reason::Watch(w.state.clone()),
                    channel: channel.to_string(),
                    who: header
                        .as_ref()
                        .map(|h| h.creator.clone())
                        .or_else(|| ping.map(|m| m.author.clone()))
                        .unwrap_or_default(),
                    text: if detail.is_empty() {
                        label.clone()
                    } else {
                        format!("{label}: {detail}")
                    },
                    at,
                    message: w.ping.clone(),
                    thread,
                    // Stable across republishes that only bump nudges; a
                    // new stall with neither ping nor since is a new key.
                    key: format!(
                        "watch:{channel}:{label}:{}",
                        w.ping
                            .clone()
                            .unwrap_or_else(|| w.since.unwrap_or(w.began).to_string())
                    ),
                });
            }
        }
        let driver = lists.driver(channel);
        if driver.contested_running {
            let n = driver.contested.len();
            out.push(Row {
                reason: Reason::Contested(driver.contested.clone()),
                channel: channel.to_string(),
                who: String::new(),
                text: format!(
                    "{} lists claim this channel; pick a driver",
                    if n == 2 {
                        "two".to_string()
                    } else {
                        n.to_string()
                    }
                ),
                at: driver.since,
                message: None,
                thread: None,
                // A new list joining is a new ask.
                key: format!("contested:{channel}:{}", driver.contested.join(",")),
            });
        }
    }
    let since = now.saturating_sub(HORIZON);
    for (id, ch) in &store.channels {
        let dm = ch.is_dm && ch.members.iter().any(|m| m == op);
        for m in ch.messages.values() {
            if m.deleted
                || m.system
                || m.author == op
                || m.created_at < since
                || !(dm || m.mentions.iter().any(|p| p == op))
                || watchers.contains(&m.author)
                || pings.contains(&m.id)
                || is_bot(&m.author)
            {
                continue;
            }
            let thread = m.root.clone().unwrap_or_else(|| m.id.clone());
            if answered(id, Some(&thread), m.created_at) {
                continue;
            }
            out.push(Row {
                reason: if dm { Reason::Dm } else { Reason::Mention },
                channel: id.clone(),
                who: m.author.clone(),
                text: one_line(&m.content),
                at: m.created_at,
                message: Some(m.id.clone()),
                thread: Some(thread),
                key: format!("msg:{}", m.id),
            });
        }
    }
    out.sort_by(|a, b| (a.at, &a.key).cmp(&(b.at, &b.key)));
    let mut asks = ask_rows(control, op);
    asks.append(&mut out);
    asks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checklist::Trust;
    use crate::model::Profile;
    use nostr::{Event, EventBuilder, Keys, Kind, Tag, Timestamp};

    const CH: &str = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
    const DM: &str = "bcd11c3d-f78b-4934-8e48-c08b6baed1c5";
    const NOW: u64 = 1_800_000_000;
    const CTL: &str = crate::control::DEFAULT_CHANNEL;

    struct World {
        store: Store,
        lists: Checklists,
        control: Board,
        op: Keys,
        human: Keys,
        bot: Keys,
        watcher: Keys,
    }

    impl World {
        fn new() -> Self {
            let (op, human, bot, watcher) = (
                Keys::generate(),
                Keys::generate(),
                Keys::generate(),
                Keys::generate(),
            );
            let mut store = Store::new(op.public_key().to_hex());
            store.profiles.insert(
                bot.public_key().to_hex(),
                Profile {
                    name: "taskbot".into(),
                    is_agent: true,
                    ..Default::default()
                },
            );
            let dm = store.channel_mut(DM);
            dm.is_dm = true;
            dm.members = vec![op.public_key().to_hex(), human.public_key().to_hex()];
            let lists = Checklists::new(Trust {
                owner: op.public_key().to_hex(),
                watchers: vec![watcher.public_key().to_hex()],
            });
            World {
                store,
                lists,
                control: Board::new(CTL),
                op,
                human,
                bot,
                watcher,
            }
        }

        fn pk(k: &Keys) -> String {
            k.public_key().to_hex()
        }

        /// A message in `ch`, @mentioning `to`, replying under `root`.
        fn post(
            &mut self,
            who: &Keys,
            ch: &str,
            text: &str,
            to: Option<&Keys>,
            root: Option<&str>,
            at: u64,
        ) -> String {
            let mut tags = vec![Tag::parse(["h", ch]).unwrap()];
            if let Some(k) = to {
                tags.push(Tag::parse(["p", &Self::pk(k)]).unwrap());
            }
            if let Some(r) = root {
                tags.push(Tag::parse(["e", r, "", "reply"]).unwrap());
            }
            let ev = EventBuilder::new(Kind::Custom(9), text)
                .tags(tags)
                .custom_created_at(Timestamp::from(at))
                .sign_with_keys(who)
                .unwrap();
            self.store.apply(&ev);
            ev.id.to_hex()
        }

        fn record(&mut self, who: &Keys, kind: u16, d: String, at: u64, v: serde_json::Value) {
            let ty = match kind {
                30470 => "item",
                30471 => "header",
                _ => "watch",
            };
            let ev: Event = EventBuilder::new(Kind::Custom(kind), v.to_string())
                .tags(
                    [
                        vec!["d".to_string(), d],
                        vec!["h".into(), CH.into()],
                        vec!["t".into(), "buzz-checklist".into()],
                        vec!["channel".into(), CH.into()],
                        vec!["checklist-type".into(), ty.into()],
                    ]
                    .into_iter()
                    .map(|t| Tag::parse(t).unwrap()),
                )
                .custom_created_at(Timestamp::from(at))
                .sign_with_keys(who)
                .unwrap();
            assert!(self.lists.apply(&ev));
        }

        fn watch(&mut self, state: &str, at: u64, ping: Option<&str>, thread: Option<&str>) {
            let w = self.watcher.clone();
            self.record(
                &w,
                30472,
                format!("buzz-checklist/watch/{CH}"),
                at,
                serde_json::json!({"state": state, "since": at, "ping": ping,
                    "thread": thread, "reason": "which relay image?"}),
            );
        }

        fn rows(&self) -> Vec<Row> {
            let bots: Vec<String> = self
                .store
                .profiles
                .iter()
                .filter(|(_, p)| p.is_agent)
                .map(|(k, _)| k.clone())
                .chain(self.lists.trust.watchers.iter().cloned())
                .collect();
            rows(
                &self.store,
                &self.lists,
                &self.control,
                |pk| bots.iter().any(|b| b == pk),
                NOW,
            )
        }
    }

    fn keys(rows: &[Row]) -> Vec<String> {
        rows.iter().map(Row::label).collect()
    }

    #[test]
    fn a_full_page_of_list_records_marks_the_list_busy() {
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let k = Keys::generate();
        let ev = |kind: u16, ch: &str| {
            EventBuilder::new(Kind::Custom(kind), "")
                .tags([Tag::parse(["h", ch]).unwrap()])
                .sign_with_keys(&k)
                .unwrap()
        };
        let mut evs = vec![];
        evs.extend((0..500).map(|_| ev(30470, CH)));
        evs.extend((0..499).map(|_| ev(30470, DM)));
        // Messages don't count toward a list's page.
        evs.extend((0..600).map(|_| ev(9, DM)));
        assert_eq!(busy_lists(&evs), [CH.to_string()]);
        assert!(busy_lists(&evs[500..]).is_empty());
    }

    #[test]
    fn filters_scope_every_request_to_our_channels() {
        let chans = vec![CH.to_string(), DM.to_string()];
        let f = filters(&chans, &[DM.to_string()], "op", NOW, false);
        assert_eq!(f.len(), 7);
        assert_eq!(f[5]["kinds"], serde_json::json!([30078]));
        assert_eq!(f[5]["authors"][0], "op");
        assert!(
            f.iter()
                .filter(|f| f["kinds"] != serde_json::json!([30078]))
                .all(|f| f["#h"].as_array().is_some_and(|h| !h.is_empty()))
        );
        assert_eq!(f[5]["#d"][0], format!("buzz-mode:{CH}"));
        assert_eq!(f[0]["#p"][0], "op");
        assert_eq!(f[0]["since"], NOW - HORIZON);
        // History: his posts and the records one channel at a time.
        for (i, ch) in chans.iter().enumerate() {
            let (posts, records) = (&f[1 + 2 * i], &f[2 + 2 * i]);
            assert_eq!(posts["authors"][0], "op");
            assert_eq!(posts["#h"], serde_json::json!([ch]));
            assert_eq!(records["#h"], serde_json::json!([ch]));
            assert_eq!(records["kinds"], serde_json::json!(crate::checklist::KINDS));
        }
        let live = filters(&chans, &[], "op", NOW, true);
        assert_eq!(
            (live.len(), &live[2]["since"], &live[2]["limit"]),
            (4, &serde_json::json!(NOW), &serde_json::json!(0))
        );
        assert!(filters(&[], &[], "op", NOW, false).is_empty());
    }

    #[test]
    fn people_need_an_answer_bots_do_not() {
        let mut w = World::new();
        let (op, human, bot) = (w.op.clone(), w.human.clone(), w.bot.clone());
        w.post(
            &bot,
            CH,
            "@lucian built it, have a look",
            Some(&op),
            None,
            NOW - 50,
        );
        w.post(
            &human,
            CH,
            "@lucian can we ship today?",
            Some(&op),
            None,
            NOW - 300,
        );
        w.post(&human, DM, "lunch?", None, None, NOW - 100);
        // Not to him, his own, and too old: no rows.
        w.post(&human, CH, "unrelated", None, None, NOW - 10);
        w.post(&op, CH, "@lucian note to self", Some(&op), None, NOW - 10);
        w.post(
            &human,
            CH,
            "@lucian old",
            Some(&op),
            None,
            NOW - HORIZON - 5,
        );
        let r = w.rows();
        assert_eq!(keys(&r), ["mention", "dm"]);
        assert_eq!(r[0].text, "@lucian can we ship today?");
        assert_eq!(r[0].who, World::pk(&human));
        // An unknown author counts as a person until a profile says bot.
        let stranger = Keys::generate();
        w.post(&stranger, CH, "@lucian hi", Some(&op), None, NOW - 20);
        assert_eq!(w.rows().len(), 3);
    }

    #[test]
    fn a_reply_after_the_message_in_its_thread_clears_it() {
        let mut w = World::new();
        let (op, human) = (w.op.clone(), w.human.clone());
        let ask = w.post(&human, CH, "@lucian which one?", Some(&op), None, NOW - 300);
        let reply_ask = w.post(
            &human,
            CH,
            "@lucian and this?",
            Some(&op),
            Some(&ask),
            NOW - 200,
        );
        // A post elsewhere in the channel, or before it, doesn't answer.
        w.post(&op, CH, "something else", None, None, NOW - 100);
        assert_eq!(w.rows().len(), 2);
        let r = &w.rows()[1];
        assert_eq!(
            (r.message.as_deref(), r.thread.as_deref()),
            (Some(reply_ask.as_str()), Some(ask.as_str()))
        );
        assert!(r.link().ends_with(&format!("id={reply_ask}&thread={ask}")));
        // In the thread after both: both clear.
        w.post(&op, CH, "the first", None, Some(&ask), NOW - 50);
        assert!(w.rows().is_empty());
        // A DM clears with any later post in it.
        w.post(&human, DM, "you there?", None, None, NOW - 40);
        assert_eq!(w.rows().len(), 1);
        w.post(&op, DM, "yes", None, None, NOW - 30);
        assert!(w.rows().is_empty());
    }

    #[test]
    fn a_watch_row_opens_the_thread_the_go_reply_sits_in() {
        let mut w = World::new();
        let (op, bot) = (w.op.clone(), w.bot.clone());
        let bk = World::pk(&bot);
        let root = w.post(&op, CH, "how's it look?", None, None, NOW - 4000);
        // The go is a reply in that thread, as it is when the operator says
        // go mid-conversation.
        let go = w.post(&op, CH, "yeah start a list", None, Some(&root), NOW - 3000);
        w.record(
            &bot,
            30471,
            format!("buzz-checklist/header/{CH}/{bk}"),
            NOW - 2900,
            serde_json::json!({"title": "t", "mode": "running", "go": go}),
        );
        // A watch record that names no thread: the row falls back to the go.
        w.watch("stalled", NOW - 2800, None, None);
        let r = w.rows();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].thread.as_deref(), Some(root.as_str()));
    }

    #[test]
    fn watcher_asks_until_they_move() {
        let mut w = World::new();
        let (op, bot) = (w.op.clone(), w.bot.clone());
        let bk = World::pk(&bot);
        let root = w.post(&op, CH, "go", None, None, NOW - 4000);
        let wk = w.watcher.clone();
        let ping = w.post(
            &wk,
            CH,
            "@lucian taskbot asks: which relay image?",
            Some(&op),
            Some(&root),
            NOW - 600,
        );
        // The agent's own @mention of the same ask, in the same thread.
        w.post(
            &bot,
            CH,
            "@lucian which relay image?",
            Some(&op),
            Some(&root),
            NOW - 700,
        );
        w.record(
            &bot,
            30471,
            format!("buzz-checklist/header/{CH}/{bk}"),
            NOW - 5000,
            serde_json::json!({"title": "t", "mode": "running", "go": root}),
        );
        w.record(
            &bot,
            30470,
            format!("buzz-checklist/item/{CH}/{bk}/000000a2"),
            NOW - 640,
            serde_json::json!({"text": "open one", "status": "open"}),
        );
        w.watch("waiting_on_lucian", NOW - 600, Some(&ping), Some(&root));
        let r = w.rows();
        // The watch row only; the ping and the agent's mention in that
        // thread aren't rows of their own.
        assert_eq!(keys(&r), ["waiting on lucian"]);
        assert_eq!(r[0].text, "waiting on lucian: which relay image?");
        assert_eq!(r[0].message.as_deref(), Some(ping.as_str()));
        assert_eq!(r[0].who, bk);
        assert_eq!(r[0].thread.as_deref(), Some(root.as_str()));
        // The watcher moves on: its row goes.
        w.watch("working", NOW - 5, None, Some(&root));
        let r = w.rows();
        // With no ask out, the agent's mention is no row either.
        assert!(r.is_empty());
    }

    #[test]
    fn republishing_keeps_row_keys_and_threadless_rows_clear() {
        let mut w = World::new();
        let (op, bot) = (w.op.clone(), w.bot.clone());
        let bk = World::pk(&bot);
        w.record(
            &bot,
            30471,
            format!("buzz-checklist/header/{CH}/{bk}"),
            NOW - 5000,
            serde_json::json!({"title": "t", "mode": "running"}),
        );
        w.record(&bot, 30470, format!("buzz-checklist/item/{CH}/{bk}/000000a1"), NOW - 650,
            serde_json::json!({"text": "migrate relay", "status": "parked", "parked_question": "tonight?"}));
        let wk = w.watcher.clone();
        let watch = |w: &mut World, at: u64| {
            w.record(
                &wk,
                30472,
                format!("buzz-checklist/watch/{CH}"),
                at,
                serde_json::json!({"state": "stalled", "nudges": at}),
            );
        };
        watch(&mut w, NOW - 600);
        let before: Vec<String> = w.rows().iter().map(|r| r.key.clone()).collect();
        assert_eq!(before.len(), 1, "a legacy parked item makes no row");
        // A nudge bump and a details edit: same asks, same keys.
        watch(&mut w, NOW - 300);
        w.record(&bot, 30470, format!("buzz-checklist/item/{CH}/{bk}/000000a1"), NOW - 290,
            serde_json::json!({"text": "migrate relay", "details": "more", "status": "parked", "parked_question": "tonight?"}));
        let after: Vec<String> = w.rows().iter().map(|r| r.key.clone()).collect();
        assert_eq!(
            before.iter().collect::<std::collections::HashSet<_>>(),
            after.iter().collect::<std::collections::HashSet<_>>()
        );
        // No thread anywhere: a top-level answer in the channel clears the watch row.
        w.post(&op, CH, "nightly", None, None, NOW - 100);
        assert!(w.rows().is_empty());
    }

    #[test]
    fn a_new_stall_without_ping_or_since_gets_a_new_key() {
        let mut w = World::new();
        let wk = w.watcher.clone();
        let watch = |w: &mut World, state: &str, at: u64| {
            w.record(
                &wk,
                30472,
                format!("buzz-checklist/watch/{CH}"),
                at,
                serde_json::json!({"state": state, "nudges": at}),
            );
        };
        let key = |w: &World| w.rows().first().map(|r| r.key.clone());
        watch(&mut w, "stalled", NOW - 900);
        let first = key(&w).unwrap();
        // A nudge: the same stall.
        watch(&mut w, "stalled", NOW - 800);
        assert_eq!(key(&w).as_ref(), Some(&first));
        // Working again, then stalled again: a new row.
        watch(&mut w, "working", NOW - 700);
        assert_eq!(key(&w), None);
        watch(&mut w, "stalled", NOW - 600);
        let second = key(&w).unwrap();
        assert_ne!(second, first);
        watch(&mut w, "stalled", NOW - 500);
        assert_eq!(key(&w), Some(second));
    }

    #[test]
    fn answering_the_ping_in_its_thread_clears_the_watch_row() {
        let mut w = World::new();
        let op = w.op.clone();
        let root = w.post(&op, CH, "go", None, None, NOW - 4000);
        let wk = w.watcher.clone();
        let ping = w.post(
            &wk,
            CH,
            "@lucian stalled",
            Some(&op),
            Some(&root),
            NOW - 600,
        );
        w.watch("stalled", NOW - 900, Some(&ping), Some(&root));
        w.watch("waiting_on_release", NOW - 600, Some(&ping), Some(&root));
        let r = w.rows();
        assert_eq!(keys(&r), ["waiting on release"]);
        assert_eq!(r[0].at, NOW - 600);
        w.post(&op, CH, "released", None, Some(&root), NOW - 60);
        assert!(w.rows().is_empty());
    }

    #[test]
    fn a_post_anywhere_in_the_channel_after_the_ask_clears_the_watch_row() {
        let mut w = World::new();
        let op = w.op.clone();
        let root = w.post(&op, CH, "go", None, None, NOW - 4000);
        let other = w.post(&op, CH, "another thread", None, None, NOW - 3000);
        let wk = w.watcher.clone();
        let ping = w.post(
            &wk,
            CH,
            "@lucian one more card",
            Some(&op),
            Some(&root),
            NOW - 600,
        );
        w.watch("waiting_on_lucian", NOW - 600, Some(&ping), Some(&root));
        // His post in another thread before the ask doesn't answer it.
        assert_eq!(keys(&w.rows()), ["waiting on lucian"]);
        // After the ask, in another thread: answered, as the watcher counts it.
        w.post(&op, CH, "catch me up", None, Some(&other), NOW - 60);
        assert!(w.rows().is_empty());
        // A release row waits on a thumb: talk elsewhere doesn't clear it.
        w.watch("waiting_on_release", NOW - 30, Some(&ping), Some(&root));
        w.post(&op, CH, "status?", None, Some(&other), NOW - 10);
        assert_eq!(keys(&w.rows()), ["waiting on release"]);
    }

    /// No parking (lucian 2026-10-20): the driver's legacy parked item is
    /// open work, not a question for the operator.
    #[test]
    fn a_legacy_parked_item_makes_no_row() {
        let mut w = World::new();
        let bot = w.bot.clone();
        let bk = World::pk(&bot);
        w.record(
            &bot,
            30471,
            format!("buzz-checklist/header/{CH}/{bk}"),
            NOW - 5000,
            serde_json::json!({"title": "t", "mode": "running"}),
        );
        w.record(
            &bot,
            30470,
            format!("buzz-checklist/item/{CH}/{bk}/000000c1"),
            NOW - 900,
            serde_json::json!({"text": "q", "status": "parked", "parked_question": "which?"}),
        );
        assert!(w.rows().is_empty());
    }

    /// Two lists claim a channel: one "Needs an answer" row while one runs,
    /// none while both ideate.
    #[test]
    fn a_contested_running_channel_asks_for_a_driver() {
        let mut w = World::new();
        let (bot, human) = (w.bot.clone(), w.human.clone());
        let (bk, hk) = (World::pk(&bot), World::pk(&human));
        let head = |w: &mut World, k: &Keys, pk: &str, mode: &str, at: u64| {
            w.record(
                k,
                30471,
                format!("buzz-checklist/header/{CH}/{pk}"),
                at,
                serde_json::json!({"title": "t", "mode": mode}),
            );
        };
        head(&mut w, &bot, &bk, "ideating", NOW - 500);
        head(&mut w, &human, &hk, "ideating", NOW - 400);
        assert!(w.rows().is_empty());
        head(&mut w, &human, &hk, "running", NOW - 300);
        let r = w.rows();
        assert_eq!(keys(&r), ["contested"]);
        assert_eq!(r[0].text, "two lists claim this channel; pick a driver");
        let mut both = vec![bk.clone(), hk.clone()];
        both.sort();
        assert_eq!(r[0].reason, Reason::Contested(both.clone()));
        assert_eq!(r[0].key, format!("contested:{CH}:{}", both.join(",")));
        // The owner picks: the row goes.
        let op = w.op.clone();
        head(&mut w, &op, &bk, "running", NOW - 200);
        assert!(w.rows().is_empty());
    }

    /// An event in #control: an ask note when `root` is None, else a reply
    /// in its thread (with `extra` tags, e.g. control-status).
    fn ctl_event(k: &Keys, kind: u16, content: &str, tags: Vec<Vec<String>>, at: u64) -> Event {
        EventBuilder::new(Kind::Custom(kind), content)
            .tags(tags.into_iter().map(|t| Tag::parse(t).unwrap()))
            .custom_created_at(Timestamp::from(at))
            .sign_with_keys(k)
            .unwrap()
    }

    fn t(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    impl World {
        /// `who` raises an ask at `level`, approver: the operator.
        fn ask(&mut self, who: &Keys, level: &str, what: &str, at: u64) -> String {
            let op = World::pk(&self.op);
            self.ask_to(who, &op, level, what, at)
        }

        /// `who` raises an ask at `level` naming `approver` (pubkey hex).
        fn ask_to(
            &mut self,
            who: &Keys,
            approver: &str,
            level: &str,
            what: &str,
            at: u64,
        ) -> String {
            let d = serde_json::json!({"level": level, "what": what, "do": "say go",
                "cost": "the lane waits", "channel": CH, "link": format!("buzz://message?channel={CH}")});
            self.ask_raw(who, approver, &d, true, at)
        }

        /// `who` posts an `ask` note with details `d` naming `approver`,
        /// declaring go/decline when `actions`.
        fn ask_raw(
            &mut self,
            who: &Keys,
            approver: &str,
            d: &serde_json::Value,
            actions: bool,
            at: u64,
        ) -> String {
            let op = approver.to_string();
            let content = format!("ask\n\n{}\n{d:#}\n```", crate::control::DETAILS_FENCE);
            let mut tags = vec![
                t(&["h", CTL]),
                t(&["t", "control"]),
                t(&["control-topic", "ask"]),
                t(&["control-day", "2027-01-15"]),
                t(&["control-source", "taskbot"]),
                t(&["control-schema", "ask/1"]),
                t(&["control-status", "open"]),
                t(&["control-approver", &op]),
                t(&["p", &op]),
            ];
            if actions {
                tags.push(t(&["control-action", "go", "👍"]));
                tags.push(t(&["control-action", "decline", "👎"]));
            }
            let ev = ctl_event(who, 9, &content, tags, at);
            assert!(self.control.apply(&ev));
            ev.id.to_hex()
        }

        fn react(&mut self, who: &Keys, id: &str, emoji: &str, at: u64) {
            let ev = ctl_event(who, 7, emoji, vec![t(&["h", CTL]), t(&["e", id])], at);
            assert!(self.control.apply(&ev));
        }

        fn ctl_reply(&mut self, who: &Keys, id: &str, text: &str, status: &[&str], at: u64) {
            let mut tags = vec![t(&["h", CTL]), t(&["e", id, "", "root"])];
            if !status.is_empty() {
                tags.push(t(status));
            }
            assert!(self.control.apply(&ctl_event(who, 9, text, tags, at)));
        }
    }

    #[test]
    fn an_open_ask_is_a_row_until_it_closes() {
        let mut w = World::new();
        let (op, bot, human) = (w.op.clone(), w.bot.clone(), w.human.clone());
        let id = w.ask(&bot, "waiting", "Merge the ask lane?\nmore", NOW - 600);
        let r = w.rows();
        assert_eq!(keys(&r), ["waiting"]);
        assert_eq!(r[0].key, format!("ask:{id}"));
        assert_eq!(r[0].text, "Merge the ask lane?");
        assert_eq!(
            (r[0].who.as_str(), r[0].at),
            (World::pk(&bot).as_str(), NOW - 600)
        );
        assert_eq!(r[0].link(), format!("buzz://message?channel={CTL}&id={id}"));
        // He posts elsewhere (the source channel, #control itself): it stays.
        w.post(&op, CH, "on it", None, None, NOW - 500);
        w.post(&op, CTL, "unrelated", None, None, NOW - 500);
        // Someone else's 👍, his reaction off the declared actions, the
        // watcher's ping and the asker's plain reply in the thread: it stays.
        w.react(&human, &id, "👍", NOW - 450);
        w.react(&op, &id, "🎉", NOW - 440);
        let watcher = w.watcher.clone();
        w.ctl_reply(&watcher, &id, "Ask: merge the ask lane?", &[], NOW - 430);
        w.ctl_reply(&bot, &id, "still waiting", &[], NOW - 420);
        // The same author raises a second ask: no supersede.
        let second = w.ask(&bot, "fyi", "Second thing", NOW - 400);
        assert_eq!(keys(&w.rows()), ["waiting", "fyi"]);
        // His 👍 (skin tone and all) closes the first.
        w.react(&op, &id, "👍🏽", NOW - 300);
        let r = w.rows();
        assert_eq!(keys(&r), ["fyi"]);
        assert_eq!(r[0].key, format!("ask:{second}"));
        let n = w.control.note(&id).unwrap().clone();
        let s = w.control.status(&n);
        assert_eq!(
            (s.status.as_deref(), s.outcome.as_deref()),
            (Some("closed"), Some("go"))
        );
        // His plain reply answers one; the author's `closed` reply withdraws one.
        w.ctl_reply(&op, &second, "fine, noted", &[], NOW - 200);
        assert!(w.rows().is_empty());
        let s = w.control.status(w.control.note(&second).unwrap());
        assert_eq!(s.outcome.as_deref(), Some("answered"));
        let third = w.ask(&bot, "hurting", "Prod is down", NOW - 100);
        assert_eq!(keys(&w.rows()), ["hurting"]);
        // A `closed` reply from someone else doesn't count.
        w.ctl_reply(
            &human,
            &third,
            "x",
            &["control-status", "closed", "done"],
            NOW - 60,
        );
        assert_eq!(keys(&w.rows()), ["hurting"]);
        w.ctl_reply(
            &bot,
            &third,
            "fixed",
            &["control-status", "closed", "withdrawn"],
            NOW - 50,
        );
        assert!(w.rows().is_empty());
        let s = w.control.status(w.control.note(&third).unwrap());
        assert_eq!(s.outcome.as_deref(), Some("withdrawn"));
    }

    /// The first close wins: an earlier 👎 before a later reply.
    #[test]
    fn an_ask_closes_at_its_first_close() {
        let mut w = World::new();
        let (op, bot) = (w.op.clone(), w.bot.clone());
        let id = w.ask(&bot, "waiting", "Ship it?", NOW - 600);
        w.ctl_reply(&op, &id, "no", &[], NOW - 100);
        w.react(&op, &id, "👎", NOW - 200);
        let s = w.control.status(w.control.note(&id).unwrap());
        assert_eq!(s.outcome.as_deref(), Some("decline"));
    }

    #[test]
    fn asks_sort_by_level_then_newest_ahead_of_the_rest() {
        let mut w = World::new();
        let (op, bot, human) = (w.op.clone(), w.bot.clone(), w.human.clone());
        assert_eq!(top_ask(&w.rows()), None);
        w.post(&human, DM, "lunch?", None, None, NOW - 1000);
        let fyi = w.ask(&bot, "fyi", "fyi", NOW - 500);
        let w_old = w.ask(&bot, "waiting", "old", NOW - 400);
        assert_eq!(top_ask(&w.rows()), Some(AskLevel::Waiting));
        let hurt = w.ask(&bot, "hurting", "down", NOW - 300);
        let w_new = w.ask(&bot, "waiting", "new", NOW - 200);
        let r = w.rows();
        let got: Vec<String> = r.iter().take(4).map(|r| r.key.clone()).collect();
        let want = [&hurt, &w_new, &w_old, &fyi].map(|id| format!("ask:{id}"));
        assert_eq!(got, want);
        assert_eq!(keys(&r)[4], "dm");
        assert_eq!(top_ask(&r), Some(AskLevel::Hurting));
        w.react(&op, &hurt, "👍", NOW - 10);
        assert_eq!(top_ask(&w.rows()), Some(AskLevel::Waiting));
    }

    /// Only an ask naming him as approver is his: he could never close
    /// another, so it would hold the flag for the whole read window.
    #[test]
    fn an_ask_he_does_not_approve_is_no_row() {
        let mut w = World::new();
        let (bot, human) = (w.bot.clone(), w.human.clone());
        let other = World::pk(&human);
        w.ask_to(&bot, &other, "hurting", "not his", NOW - 100);
        assert!(w.rows().is_empty());
        assert_eq!(top_ask(&w.rows()), None);
    }

    /// A reaction or reply dated before the ask doesn't close it.
    #[test]
    fn closes_dated_before_the_ask_do_not_count() {
        let mut w = World::new();
        let (op, bot) = (w.op.clone(), w.bot.clone());
        let id = w.ask(&bot, "waiting", "Ship it?", NOW - 600);
        w.react(&op, &id, "👍", NOW - 700);
        w.ctl_reply(&op, &id, "yes", &[], NOW - 650);
        w.ctl_reply(
            &bot,
            &id,
            "x",
            &["control-status", "closed", "done"],
            NOW - 601,
        );
        assert_eq!(keys(&w.rows()), ["waiting"]);
        w.react(&op, &id, "👍", NOW - 600);
        assert!(w.rows().is_empty());
    }

    /// His reaction on the watcher's ping (the watcher seat's `ask-ping`
    /// reply in the ask's thread) closes the ask as one on the ask would.
    #[test]
    fn his_reaction_on_an_ask_ping_closes_the_ask() {
        let mut w = World::new();
        let (op, bot, watcher) = (w.op.clone(), w.bot.clone(), w.watcher.clone());
        let id = w.ask(&bot, "hurting", "Prod is down", NOW - 600);
        let ping = ctl_event(
            &watcher,
            9,
            "Ask: Prod is down",
            vec![
                t(&["h", CTL]),
                t(&["e", &id, "", "root"]),
                t(&["ask-ping", "1"]),
            ],
            NOW - 500,
        );
        // Signed as the watcher seat (the only key whose ask-ping counts);
        // nothing here checks the signature.
        let seat = nostr::PublicKey::from_hex(crate::checklist::DEFAULT_WATCHER).unwrap();
        let ping = Event::new(
            ping.id,
            seat,
            ping.created_at,
            ping.kind,
            ping.tags,
            ping.content,
            ping.sig,
        );
        assert!(w.control.apply(&ping));
        assert_eq!(keys(&w.rows()), ["hurting"]);
        w.react(&op, &ping.id.to_hex(), "👎", NOW - 400);
        assert!(w.rows().is_empty());
        let s = w.control.status(w.control.note(&id).unwrap());
        assert_eq!(s.outcome.as_deref(), Some("decline"));
    }

    /// The watcher's ask-relayed mark in #control (he answered an agent's
    /// ask in its linked thread) takes the ask off: aei ask-push's
    /// `needs_lucian`. The same tag from anyone else, with no value, or
    /// outside #control counts for nothing.
    #[test]
    fn an_ask_the_watcher_marked_ask_relayed_is_no_row() {
        let mut w = World::new();
        let (bot, watcher) = (w.bot.clone(), w.watcher.clone());
        let relayed = w.ask(&bot, "hurting", "relayed", NOW - 600);
        let forged = w.ask(&bot, "hurting", "forged mark", NOW - 590);
        let bare = w.ask(&bot, "hurting", "bare tag", NOW - 580);
        let elsewhere = w.ask(&bot, "hurting", "marked elsewhere", NOW - 570);
        let seat = nostr::PublicKey::from_hex(crate::checklist::DEFAULT_WATCHER).unwrap();
        // A reply in `root`'s thread in `channel` with `tags`, by `who`, or
        // as the watcher seat (nothing here checks the signature).
        let mark = |root: &str, channel: &str, tag: &[&str], as_seat: bool, who: &Keys| {
            let ev = ctl_event(
                who,
                9,
                "answered in thread",
                vec![t(&["h", channel]), t(&["e", root, "", "root"]), t(tag)],
                NOW - 500,
            );
            if !as_seat {
                return ev;
            }
            Event::new(
                ev.id,
                seat,
                ev.created_at,
                ev.kind,
                ev.tags,
                ev.content,
                ev.sig,
            )
        };
        let marks = [
            mark(&relayed, CTL, &["ask-relayed", "answered"], true, &watcher),
            mark(&forged, CTL, &["ask-relayed", "answered"], false, &bot),
            mark(&bare, CTL, &["ask-relayed"], true, &watcher),
            mark(&elsewhere, CH, &["ask-relayed", "answered"], true, &watcher),
        ];
        for m in &marks {
            w.control.apply(m);
        }
        let got: Vec<String> = w.rows().iter().map(|r| r.key.clone()).collect();
        assert_eq!(
            got,
            [&elsewhere, &bare, &forged].map(|id| format!("ask:{id}"))
        );
    }

    /// Every malformed ask is no row; a well-formed one beside them is.
    #[test]
    fn a_malformed_ask_is_no_row() {
        let mut w = World::new();
        let (bot, op) = (w.bot.clone(), World::pk(&w.op));
        let good = serde_json::json!({"level": "fyi", "what": "w", "do": "d",
            "cost": "c", "channel": CH, "link": "l"});
        let with = |k: &str, v: serde_json::Value| {
            let mut d = good.clone();
            d[k] = v;
            d
        };
        let mut missing = good.clone();
        missing.as_object_mut().unwrap().remove("cost");
        for (i, d) in [
            with("level", "urgent".into()),
            missing,
            with("do", "  \n ".into()),
            with("link", "x".repeat(2001).into()),
            with("what", 5.into()),
            serde_json::json!(["not", "an", "object"]),
        ]
        .iter()
        .enumerate()
        {
            w.ask_raw(&bot, &op, d, true, NOW - 600 + i as u64);
        }
        w.ask_raw(&bot, &op, &good, false, NOW - 500);
        assert!(w.rows().is_empty());
        assert_eq!(top_ask(&w.rows()), None);
        let id = w.ask_raw(
            &bot,
            &op,
            &with("what", "x".repeat(2000).into()),
            true,
            NOW - 400,
        );
        let r = w.rows();
        assert_eq!(keys(&r), ["fyi"]);
        assert_eq!(r[0].key, format!("ask:{id}"));
    }
}
