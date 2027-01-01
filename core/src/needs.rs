//! "Needs you": what waits on the operator, derived from relay data
//! only (messages, profiles, checklist records), so both apps show the same
//! rows and nothing is a local flag.
//!
//! Needs an answer: open asks (an fyi one is listed but waits on nobody, `Reason::waits`), a contested channel whose lists run, and
//! people's @mentions and DMs he hasn't answered. Bots' @mentions don't
//! count, and the watcher's state is no row of its own: a channel waits on
//! him through an ask (aei stall-judge, 2026-12-11). A message row clears
//! once he posts in its thread (in a DM: anywhere in it) after the message.
//!
//! Asks: each open ask (ask/1, a request note in #control) naming him as
//! approver is a row by its level, ahead of the rest, until its own close
//! rule closes it (`control::Board::status`: his reaction, its author's
//! close, or the watcher's stale sweep); no reply clears one, his own in its
//! thread or anywhere else included. One on ice is in [`iced_rows`] instead
//! until its day. The row sits in the ask's source channel
//! (`details.channel`) and opens its source thread (`details.link`).

use std::collections::HashMap;

use crate::checklist::Checklists;
use crate::control::{AskLevel, Board, Note};
use crate::ice::Ice;
use crate::model::{Message, Store};
use crate::telemetry::Agents;

/// How far back an unanswered mention still counts.
pub const HORIZON: u64 = crate::unread::HORIZON;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// Two or more lists claim the channel and one runs: the owner picks a
    /// driver. Their creators.
    Contested(Vec<String>),
    /// A person @mentioned him.
    Mention,
    /// A person wrote to him in a DM.
    Dm,
    /// An open ask (a note in #control), at its level.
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
    /// When it started waiting: the message's or ask's time, the
    /// contest's start.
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
            Reason::Contested(_) => "contested".into(),
            Reason::Mention => "mention".into(),
            Reason::Dm => "dm".into(),
            Reason::Ask(l) => l.label().into(),
        }
    }

    /// The #control note behind an ask row (its votes are the ask's
    /// choices).
    pub fn ask_id(&self) -> Option<&str> {
        self.key.strip_prefix("ask:")
    }

    /// The newest `n` messages we hold of the row's thread (its root and
    /// replies), oldest first: the queue's context lines. None for a row
    /// with no thread (a contested list).
    pub fn tail<'a>(&self, store: &'a Store, n: usize) -> Vec<&'a Message> {
        let (Some(t), Some(ch)) = (&self.thread, store.channels.get(&self.channel)) else {
            return vec![];
        };
        let mut ms: Vec<&Message> = std::iter::once(t)
            .chain(ch.replies.get(t).into_iter().flatten())
            .filter_map(|id| ch.messages.get(id))
            .filter(|m| !m.deleted && !m.system)
            .collect();
        ms.split_off(ms.len().saturating_sub(n))
    }
}

impl Reason {
    /// It waits on him: every row but an fyi ask, a reminder that waits on
    /// nobody (no 🚩, no push, not counted; aei ask-push skips it too).
    pub fn waits(&self) -> bool {
        !matches!(self, Reason::Ask(AskLevel::Fyi))
    }

    /// An open ask's level; None for every other row.
    pub fn ask_level(&self) -> Option<AskLevel> {
        match self {
            Reason::Ask(l) => Some(*l),
            Reason::Contested(_) | Reason::Mention | Reason::Dm => None,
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
/// those can they close), neither hidden by the ask manager
/// ([`Board::hidden`]) nor on ice ([`Board::on_ice`]): by level (hurting
/// first), then newest first.
fn ask_rows(control: &Board, store: &Store, op: &str, now: u64) -> Vec<Row> {
    control
        .card_requests(now)
        .into_iter()
        .filter_map(|n| ask_row(n, store, op))
        .collect()
}

/// The operator's asks on ice ([`Board::iced`]), the soonest back first.
/// They wait on nobody: no flag, no count, no card color, so they are not
/// among [`rows`].
pub fn iced_rows(store: &Store, lists: &Checklists, control: &Board, now: u64) -> Vec<(Row, Ice)> {
    control
        .iced(now)
        .into_iter()
        .filter_map(|(n, ice)| Some((ask_row(n, store, &lists.trust.owner)?, ice.clone())))
        .collect()
}

/// An ask's row, when it names `op` as an approver,
/// from its asker (the watcher raises the manager's asks for an agent). Its
/// channel is the ask's source channel and it opens the source thread
/// ([`crate::control::Note::source_link`]; a link with no thread means its
/// message's own); without a usable link, the source channel itself.
fn ask_row(n: &Note, store: &Store, op: &str) -> Option<Row> {
    let level = n.ask_level()?;
    if !n.approvers.iter().any(|a| a == op) {
        return None;
    }
    // A well-formed ask has a string `what` and `channel`.
    let what = n.details.as_ref().ok().and_then(|d| d["what"].as_str());
    let (message, thread) = match n.source_link().map(crate::links::target) {
        Some(crate::links::Target::Message { id, thread, .. }) => (id, thread),
        _ => (None, None),
    };
    let channel = n.ask_channel().unwrap_or_default().to_string();
    let thread = thread.or_else(|| {
        let id = message.as_ref()?;
        let held = store.channels.get(&channel)?.messages.get(id);
        Some(held.and_then(|m| m.root.clone()).unwrap_or(id.clone()))
    });
    Some(Row {
        reason: Reason::Ask(level),
        channel,
        who: n.asker.clone().unwrap_or_else(|| n.author.clone()),
        text: one_line(what.unwrap_or_default()),
        at: n.created_at,
        message,
        thread,
        key: format!("ask:{}", n.id),
    })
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
    // Answered: he posted in that thread (in a DM: anywhere) after `at`.
    let answered = |channel: &str, thread: &str, at: u64| {
        let dm = store.channels.get(channel).is_some_and(|c| c.is_dm);
        said.get(channel).is_some_and(|posts| {
            posts.iter().any(|m| {
                m.created_at > at && (dm || m.root.as_deref() == Some(thread) || m.id == thread)
            })
        })
    };
    let mut out = vec![];
    for channel in lists.channels() {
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
                || is_bot(&m.author)
            {
                continue;
            }
            let thread = m.root.clone().unwrap_or_else(|| m.id.clone());
            if answered(id, &thread, m.created_at) {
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
    let mut asks = ask_rows(control, store, op, now);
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
    fn a_rows_tail_is_its_threads_newest_messages_oldest_first() {
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let k = Keys::generate();
        let mut store = Store::new("me".into());
        let at = |n: u64, root: Option<&str>| {
            let mut tags = vec![Tag::parse(["h", "c"]).unwrap()];
            if let Some(r) = root {
                tags.push(Tag::parse(["e", r, "", "root"]).unwrap());
            }
            EventBuilder::new(Kind::Custom(9), format!("m{n}\nmore"))
                .tags(tags)
                .custom_created_at(nostr::Timestamp::from(n))
                .sign_with_keys(&k)
                .unwrap()
        };
        let root = at(1, None);
        let rid = root.id.to_hex();
        store.apply(&root);
        for n in 2..=5 {
            store.apply(&at(n, Some(&rid)));
        }
        store.apply(&at(6, None));
        let row = Row {
            reason: Reason::Mention,
            channel: "c".into(),
            who: String::new(),
            text: String::new(),
            at: 1,
            message: None,
            thread: Some(rid),
            key: String::new(),
        };
        let tail: Vec<String> = row
            .tail(&store, 3)
            .iter()
            .map(|m| one_line(&m.content))
            .collect();
        assert_eq!(tail, ["m3", "m4", "m5"]);
        assert!(
            Row {
                thread: None,
                ..row.clone()
            }
            .tail(&store, 3)
            .is_empty()
        );
        assert_eq!(
            Row {
                key: "ask:x".into(),
                ..row
            }
            .ask_id(),
            Some("x")
        );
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

    /// The watcher's state is no row (2026-12-11): a channel waits on him
    /// through an ask. Its ping is no mention row either.
    #[test]
    fn a_watch_record_makes_no_row() {
        let mut w = World::new();
        let (op, wk) = (w.op.clone(), w.watcher.clone());
        let root = w.post(&op, CH, "go", None, None, NOW - 4000);
        let ping = w.post(
            &wk,
            CH,
            "@lucian stalled",
            Some(&op),
            Some(&root),
            NOW - 600,
        );
        for (i, state) in ["stalled", "waiting_on_lucian", "waiting_on_release"]
            .into_iter()
            .enumerate()
        {
            w.watch(state, NOW - 600 + i as u64, Some(&ping), Some(&root));
            assert!(w.rows().is_empty(), "{state}");
        }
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
        // Its source channel, opening the source channel (the link names
        // no message).
        assert_eq!(r[0].channel, CH);
        assert_eq!(r[0].link(), format!("buzz://message?channel={CH}"));
        // He posts elsewhere (the source channel, #control itself): it stays.
        w.post(&op, CH, "on it", None, None, NOW - 500);
        w.post(&op, CTL, "unrelated", None, None, NOW - 500);
        // Someone else's 👍, the watcher's ping and the asker's plain reply
        // in the thread: it stays.
        w.react(&human, &id, "👍", NOW - 450);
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
        // No plain reply closes one, his own included (lucian 6bdfd0b6).
        // His reaction or anyone's `closed` reply in its thread does.
        w.ctl_reply(&op, &second, "fine, noted", &[], NOW - 200);
        assert_eq!(keys(&w.rows()), ["fyi"]);
        w.ctl_reply(
            &bot,
            &second,
            "x",
            &["control-status", "closed", "noted"],
            NOW - 198,
        );
        assert!(w.rows().is_empty());
        let s = w.control.status(w.control.note(&second).unwrap());
        assert_eq!(s.outcome.as_deref(), Some("noted"));
        let third = w.ask(&bot, "hurting", "Prod is down", NOW - 100);
        assert_eq!(keys(&w.rows()), ["hurting"]);
        // A `closed` reply by someone else in its #control thread counts
        // too: the agent working its channel closes it (lucian 9041371a);
        // one outside #control does not.
        w.control.apply(&ctl_event(
            &human,
            9,
            "x",
            vec![
                t(&["h", CH]),
                t(&["e", &third, "", "root"]),
                t(&["control-status", "closed", "elsewhere"]),
            ],
            NOW - 75,
        ));
        assert_eq!(keys(&w.rows()), ["hurting"]);
        // A hurting one is the exception: only its author, the watcher or
        // lucian closes it (aei review 2026-12-15), so another agent's close
        // mid-incident does not take it off the card.
        w.ctl_reply(
            &human,
            &third,
            "x",
            &["control-status", "closed", "x"],
            NOW - 70,
        );
        assert_eq!(keys(&w.rows()), ["hurting"]);
        w.ctl_reply(
            &bot,
            &third,
            "fixed",
            &["control-status", "closed", "done"],
            NOW - 60,
        );
        let s = w.control.status(w.control.note(&third).unwrap());
        assert_eq!(s.outcome.as_deref(), Some("done"));
        assert!(w.rows().is_empty());
        // A waiting one closes by any member's close reply.
        let fourth = w.ask(&bot, "waiting", "Merge it", NOW - 40);
        assert_eq!(keys(&w.rows()), ["waiting"]);
        w.ctl_reply(
            &human,
            &fourth,
            "x",
            &["control-status", "closed", "x"],
            NOW - 30,
        );
        assert!(w.rows().is_empty());
    }

    /// The first close wins: an earlier 👎 before a later close.
    #[test]
    fn an_ask_closes_at_its_first_close() {
        let mut w = World::new();
        let (op, bot) = (w.op.clone(), w.bot.clone());
        let id = w.ask(&bot, "waiting", "Ship it?", NOW - 600);
        w.ctl_reply(
            &bot,
            &id,
            "x",
            &["control-status", "closed", "done"],
            NOW - 100,
        );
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

    /// Of the watcher's ask-relayed marks in #control only the stale
    /// sweep's closes an ask (aei ask-watch); any other value, a mark not
    /// the watcher's, a bare tag, or one outside #control counts for nothing.
    #[test]
    fn only_the_watchers_stale_mark_closes_an_ask() {
        let mut w = World::new();
        let (bot, watcher) = (w.bot.clone(), w.watcher.clone());
        let stale = w.ask(&bot, "hurting", "stale", NOW - 610);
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
            mark(&stale, CTL, &["ask-relayed", "stale"], true, &watcher),
            mark(&relayed, CTL, &["ask-relayed", "answered"], true, &watcher),
            mark(&forged, CTL, &["ask-relayed", "stale"], false, &bot),
            mark(&bare, CTL, &["ask-relayed"], true, &watcher),
            mark(&elsewhere, CH, &["ask-relayed", "stale"], true, &watcher),
        ];
        for m in &marks {
            w.control.apply(m);
        }
        let got: Vec<String> = w.rows().iter().map(|r| r.key.clone()).collect();
        assert_eq!(
            got,
            [&elsewhere, &bare, &forged, &relayed].map(|id| format!("ask:{id}"))
        );
        // The Control page hides it too: off the open requests and the
        // ask topic's days.
        let open: Vec<&str> = w
            .control
            .open_requests()
            .iter()
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(open, [&elsewhere, &bare, &forged, &relayed]);
        let days: Vec<&str> = w
            .control
            .days("ask")
            .iter()
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(days, [&elsewhere, &bare, &forged, &relayed]);
        assert_eq!(w.control.topics()[0].open, 4);
        let s = w.control.status(w.control.note(&stale).unwrap());
        assert_eq!(
            (s.status.as_deref(), s.outcome.as_deref()),
            (Some("closed"), Some("stale"))
        );
    }

    /// The ask manager's card mark (aei ask-manager.py, the watcher seat's
    /// `["ask-gate", "hidden"|"shown", why]` reply, the newest winning)
    /// takes an open ask off the card and the Control strip, as ask-push
    /// does; the ask stays open. A mark not the watcher's counts for
    /// nothing. The manager's own asks show their asker, not the watcher.
    #[test]
    fn the_ask_managers_hidden_mark_takes_an_ask_off_the_card() {
        let mut w = World::new();
        let (bot, watcher) = (w.bot.clone(), w.watcher.clone());
        let hidden = w.ask(&bot, "waiting", "settled since", NOW - 610);
        let shown = w.ask(&bot, "waiting", "his again", NOW - 600);
        let forged = w.ask(&bot, "waiting", "forged mark", NOW - 590);
        let seat = nostr::PublicKey::from_hex(crate::checklist::DEFAULT_WATCHER).unwrap();
        let as_seat = |ev: Event| {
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
        let mark = |root: &str, value: &str, at: u64, seat_signed: bool, who: &Keys| {
            let ev = ctl_event(
                who,
                9,
                "Off lucian's card",
                vec![
                    t(&["h", CTL]),
                    t(&["e", root, "", "root"]),
                    t(&["ask-gate", value, "why"]),
                ],
                at,
            );
            if seat_signed { as_seat(ev) } else { ev }
        };
        for m in [
            mark(&hidden, "hidden", NOW - 500, true, &watcher),
            mark(&shown, "hidden", NOW - 500, true, &watcher),
            mark(&shown, "shown", NOW - 400, true, &watcher),
            mark(&forged, "hidden", NOW - 500, false, &bot),
        ] {
            w.control.apply(&m);
        }
        let got: Vec<String> = w.rows().iter().map(|r| r.key.clone()).collect();
        assert_eq!(got, [&forged, &shown].map(|id| format!("ask:{id}")));
        let card: Vec<&str> = w
            .control
            .card_requests(NOW)
            .iter()
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(card, [&forged, &shown]);
        // still open: only a close closes it
        let s = w.control.status(w.control.note(&hidden).unwrap());
        assert_eq!(s.status.as_deref(), Some("open"));
        assert_eq!(w.control.open_requests().len(), 3);

        // An ask the manager raised (watcher seat) for an agent: its row is the agent's.
        let d = serde_json::json!({"level": "waiting", "what": "pick A or B", "do": "say which",
            "cost": "the lane waits", "channel": CH, "link": format!("buzz://message?channel={CH}")});
        let op = World::pk(&w.op);
        let content = format!("ask\n\n{}\n{d:#}\n```", crate::control::DETAILS_FENCE);
        let bot_hex = World::pk(&bot);
        let tags = |asker: &str| {
            vec![
                t(&["h", CTL]),
                t(&["control-topic", "ask"]),
                t(&["control-schema", "ask/1"]),
                t(&["control-status", "open"]),
                t(&["control-approver", &op]),
                t(&["control-action", "go", "👍"]),
                t(&["control-asker", asker]),
            ]
        };
        let raised = as_seat(ctl_event(&watcher, 9, &content, tags(&bot_hex), NOW - 300));
        assert!(w.control.apply(&raised));
        let posed = ctl_event(&bot, 9, &content, tags(&World::pk(&w.human)), NOW - 290);
        assert!(w.control.apply(&posed));
        let who = |id: &str| {
            w.rows()
                .into_iter()
                .find(|r| r.key == format!("ask:{id}"))
                .unwrap()
                .who
        };
        assert_eq!(who(&raised.id.to_hex()), bot_hex);
        assert_eq!(
            who(&posed.id.to_hex()),
            bot_hex,
            "control-asker counts on the watcher's notes only"
        );
    }

    /// On ice an ask is in no row, so it sets no flag and no card color; it
    /// is in the iced group till its time, then a row again, nothing read.
    #[test]
    fn an_iced_ask_is_no_row_until_its_time() {
        let mut w = World::new();
        let (op, bot, human) = (w.op.clone(), w.bot.clone(), w.human.clone());
        let id = w.ask(&bot, "hurting", "AWS access", NOW - 600);
        let late = w.ask(&bot, "waiting", "legal", NOW - 500);
        let stays = w.ask(&bot, "waiting", "merge?", NOW - 400);
        let (human_pk, soon) = (World::pk(&human), (NOW + 60).to_string());
        let theirs = w.ask_to(&bot, &human_pk, "waiting", "not his", NOW - 300);
        let week = (NOW + 7 * 86_400).to_string();
        w.ctl_reply(&op, &id, "x", &["ask-ice", &soon, "ops"], NOW - 50);
        w.ctl_reply(&op, &late, "x", &["ask-ice", &week, "legal"], NOW - 50);
        w.ctl_reply(&human, &theirs, "x", &["ask-ice", &week, "x"], NOW - 50);
        let r = w.rows();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].key, format!("ask:{stays}"));
        assert_eq!(top_ask(&r), Some(AskLevel::Waiting), "not the iced hurting");
        let iced = |now: u64| -> Vec<(String, String)> {
            iced_rows(&w.store, &w.lists, &w.control, now)
                .into_iter()
                .map(|(r, i)| (r.key, i.reason))
                .collect()
        };
        let want = [(&id, "ops"), (&late, "legal")].map(|(i, y)| (format!("ask:{i}"), y.into()));
        assert_eq!(iced(NOW), want);
        assert_eq!(iced(NOW + 60), want[1..]);
        let op = World::pk(&w.op);
        let back = ask_rows(&w.control, &w.store, &op, NOW + 60);
        assert_eq!(back[0].key, format!("ask:{id}"));
    }

    /// A closed ask leaves the ask topic's days, its tile and its topic
    /// row.
    #[test]
    fn a_closed_ask_leaves_the_topic_days() {
        let mut w = World::new();
        let (op, bot) = (w.op.clone(), w.bot.clone());
        let id = w.ask(&bot, "waiting", "Ship it?", NOW - 600);
        let open = w.ask(&bot, "fyi", "Heads up", NOW - 500);
        assert_eq!(w.control.days("ask").len(), 2);
        w.react(&op, &id, "👍", NOW - 100);
        let days: Vec<&str> = w
            .control
            .days("ask")
            .iter()
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(days, [open.as_str()]);
        // Both closed: off the tile and the topic rows too.
        w.react(&op, &open, "👍", NOW - 50);
        assert!(w.control.days("ask").is_empty());
        let tiles = w.control.tiles("2027-01-15");
        let tile = tiles.iter().find(|t| t.topic == "ask");
        assert!(
            tile.is_none_or(|t| t.latest_day.is_none() && t.open == 0),
            "{tile:?}"
        );
        assert!(w.control.topics().iter().all(|t| t.topic != "ask"));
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

    /// An ask's row sits in its source channel and opens its source thread
    /// (`details.link`), not #control. A link into another channel, or not
    /// a message link, opens the source channel.
    #[test]
    fn an_ask_row_opens_its_source_thread() {
        let mut w = World::new();
        let (bot, op) = (w.bot.clone(), World::pk(&w.op));
        let d = |link: String| {
            serde_json::json!({"level": "waiting", "what": "Merge it?", "do": "say go",
                "cost": "c", "channel": CH, "link": link})
        };
        let id = w.ask_raw(
            &bot,
            &op,
            &d(format!("buzz://message?channel={CH}&id=m1&thread=r1")),
            true,
            NOW - 600,
        );
        let r = w.rows();
        assert_eq!(r[0].key, format!("ask:{id}"));
        assert_eq!(
            (
                r[0].channel.as_str(),
                r[0].message.as_deref(),
                r[0].thread.as_deref()
            ),
            (CH, Some("m1"), Some("r1"))
        );
        assert_eq!(
            r[0].link(),
            format!("buzz://message?channel={CH}&id=m1&thread=r1")
        );
        let n = w.control.note(&id).unwrap().clone();
        assert_eq!(
            n.source_link(),
            Some(format!("buzz://message?channel={CH}&id=m1&thread=r1").as_str())
        );
        // No thread in the link: the message's own, so ⏎ answers there.
        let mut w = World::new();
        let op = World::pk(&w.op);
        w.store.channel_mut(CH);
        let link = format!("buzz://message?channel={CH}&id=m1");
        w.ask_raw(&bot, &op, &d(link), true, NOW - 600);
        assert_eq!(w.rows()[0].thread.as_deref(), Some("m1"));
        for link in [format!("buzz://message?channel={DM}&id=m2"), "l".into()] {
            let mut w = World::new();
            let op = World::pk(&w.op);
            w.ask_raw(&bot, &op, &d(link), true, NOW - 600);
            let r = w.rows();
            assert_eq!(
                (r[0].channel.as_str(), r[0].link()),
                (CH, format!("buzz://message?channel={CH}"))
            );
        }
    }
}
