//! A channel's mode (🧠 ideating, 🚀 running, or off) and whether its tab
//! needs the operator (🚩, or 📣 for a person's mention).
//!
//! The mode: a running list's header says running; else the owner's saved
//! pick for the channel (a plain kind 30078, `d` = `buzz-mode:<channel>`,
//! content `ideating` or `off`, `h` = the channel; the aei watcher reads the
//! same record; the relay keeps 30078 global, so read it by `#d`, never
//! `#h`); else a list makes it ideating; else ideating once the
//! owner has @mentioned a bot there, otherwise off. DMs are always off.
//!
//! Needs you (🚩) means exactly: the channel has an ask or a contested list
//! in the "waiting on you" queue, an open ask from the channel (conversation asks included,
//! the aei ask manager's queue rows) or a contested running list (cd963ee5).
//! Nothing else raises it: not an fyi ask, not a bot posting after the owner, not a
//! finished wrap-up, not the watcher's state. An ask clears by its close
//! rule, a contested row when he picks a driver. A person's mention or DM
//! is 📣 (🚩 outranks it); it clears once the owner posts (or types) there.
//! Bold, dot and count stay plain unread.

use std::collections::HashMap;

use nostr::{Event, EventBuilder, Kind, Tag, Timestamp};

use crate::checklist::{Checklists, Header, Mode};
use crate::model::{Store, tag};
use crate::needs::{Reason, Row};

pub const KIND: u16 = 30078;
pub const D_PREFIX: &str = "buzz-mode:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChanMode {
    Ideating,
    Running,
    Off,
}

impl ChanMode {
    pub const ALL: [ChanMode; 3] = [ChanMode::Ideating, ChanMode::Running, ChanMode::Off];

    pub fn label(self) -> &'static str {
        match self {
            ChanMode::Ideating => "ideating",
            ChanMode::Running => "running",
            ChanMode::Off => "off",
        }
    }

    /// The tab's icon; off has none.
    pub fn icon(self) -> Option<&'static str> {
        match self {
            ChanMode::Ideating => Some("🧠"),
            ChanMode::Running => Some("🚀"),
            ChanMode::Off => None,
        }
    }
}

/// The owner's saved picks, newest per channel.
#[derive(Debug, Default)]
pub struct Overrides {
    by: HashMap<String, (u64, ChanMode)>,
}

/// A mode record's channel and pick, before trust.
fn parse(ev: &Event) -> Option<(&str, ChanMode)> {
    if ev.kind.as_u16() != KIND {
        return None;
    }
    let channel = tag(ev, "d")?.strip_prefix(D_PREFIX)?;
    let mode = match ev.content.trim() {
        "ideating" => ChanMode::Ideating,
        "off" => ChanMode::Off,
        _ => return None,
    };
    Some((channel, mode))
}

pub fn is_record(ev: &Event) -> bool {
    ev.kind.as_u16() == KIND && tag(ev, "d").is_some_and(|d| d.starts_with(D_PREFIX))
}

impl Overrides {
    /// Fold one record, if the owner signed it. True when it is the newest.
    pub fn apply(&mut self, ev: &Event, owner: &str) -> bool {
        let Some((channel, mode)) = parse(ev).filter(|_| ev.pubkey.to_hex() == owner) else {
            return false;
        };
        let at = ev.created_at.as_secs();
        match self.by.get(channel) {
            Some((old, _)) if *old >= at => false,
            _ => {
                self.by.insert(channel.to_string(), (at, mode));
                true
            }
        }
    }

    pub fn get(&self, channel: &str) -> Option<ChanMode> {
        self.by.get(channel).map(|(_, m)| *m)
    }

    /// [`record`] dated `now`, or a second after the previous pick when
    /// that is not older: two picks in one second must not tie, since the
    /// relay keeps the lowest id on a same-second replace.
    pub fn record(&self, channel: &str, mode: ChanMode, now: u64) -> EventBuilder {
        let after = self.by.get(channel).map_or(0, |(at, _)| at + 1);
        record(channel, mode).custom_created_at(Timestamp::from(now.max(after)))
    }
}

/// The owner's pick for a channel with no running list.
pub fn record(channel: &str, mode: ChanMode) -> EventBuilder {
    let tags = [["d", &format!("{D_PREFIX}{channel}")], ["h", channel]]
        .map(|t| Tag::parse(t).expect("tag"));
    EventBuilder::new(Kind::Custom(KIND), mode.label()).tags(tags)
}

/// Has the owner @mentioned a bot in this channel (in what we hold)? A
/// watcher is not one: answering its ping does not make a channel ideating.
pub fn mentioned_bot(
    store: &Store,
    owner: &str,
    channel: &str,
    watchers: &[String],
    is_bot: impl Fn(&str) -> bool,
) -> bool {
    let bot = |p: &str| is_bot(p) && !watchers.iter().any(|w| w == p);
    store.channels.get(channel).is_some_and(|c| {
        c.messages
            .values()
            .any(|m| m.author == owner && m.mentions.iter().any(|p| bot(p)))
    })
}

/// The channel's mode (see the module doc).
pub fn effective(
    header: Option<&Header>,
    saved: Option<ChanMode>,
    dm: bool,
    mentioned_bot: bool,
) -> ChanMode {
    match (header.map(|h| h.mode), saved) {
        _ if dm => ChanMode::Off,
        (Some(Mode::Running), _) => ChanMode::Running,
        (_, Some(m)) => m,
        (Some(_), None) => ChanMode::Ideating,
        (None, None) if mentioned_bot => ChanMode::Ideating,
        (None, None) => ChanMode::Off,
    }
}

/// What picking a mode publishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// The owner's saved pick (`record`).
    Save(ChanMode),
    /// The owner signs the running header back to ideating.
    Flip,
    /// The owner signs the header to running, its `go` the id of the go
    /// [`Step::Send`] before it; published once the relay stores the go.
    FlipRunning,
    /// A message from the owner @mentioning `to`: the go to the list's
    /// creator ([`GO_TEXT`]), or with no list, the ask for one
    /// ([`ASK_LIST_TEXT`]).
    Send { text: &'static str, to: String },
}

/// The steps for picking `pick` in `channel`, from what we hold: [`plan`]
/// with the list's header, the saved pick and the newest bot. DMs have no
/// mode, and a contested channel waits for the owner to pick a driver.
pub fn steps(
    store: &Store,
    lists: &Checklists,
    saved: &Overrides,
    channel: &str,
    pick: ChanMode,
    is_bot: impl Fn(&str) -> bool,
) -> Result<Vec<Step>, &'static str> {
    if store.channels.get(channel).is_some_and(|c| c.is_dm) {
        return Err("DMs have no mode");
    }
    if !lists.driver(channel).contested.is_empty() {
        return Err("two lists claim this channel; pick a driver first (checklist mode --driver)");
    }
    let header = lists.header(channel);
    let bot = last_bot(store, channel, &lists.trust.watchers, is_bot);
    plan(pick, header.as_ref(), saved.get(channel), bot.as_deref())
}

/// The steps for picking `pick` in a channel. `bot`: who to ask for a list
/// when there is none. Err says why nothing can happen.
pub fn plan(
    pick: ChanMode,
    header: Option<&Header>,
    saved: Option<ChanMode>,
    bot: Option<&str>,
) -> Result<Vec<Step>, &'static str> {
    let running = header.is_some_and(|h| h.mode == Mode::Running);
    Ok(match pick {
        ChanMode::Running => match header {
            None => {
                let mut s = vec![Step::Send {
                    text: ASK_LIST_TEXT,
                    to: bot
                        .ok_or("no list here, and no bot to ask for one")?
                        .to_string(),
                }];
                // A saved off would hide the list the bot makes.
                if saved.is_some() {
                    s.push(Step::Save(ChanMode::Ideating));
                }
                s
            }
            Some(_) if running => vec![],
            Some(h) => {
                let mut s = vec![
                    Step::Send {
                        text: GO_TEXT,
                        to: h.creator.clone(),
                    },
                    Step::FlipRunning,
                ];
                // The saved pick would outlive the run.
                if saved.is_some() {
                    s.push(Step::Save(ChanMode::Ideating));
                }
                s
            }
        },
        m => {
            let mut s = if running { vec![Step::Flip] } else { vec![] };
            s.push(Step::Save(m));
            s
        }
    })
}

/// A pick's steps, signed in publish order by `sign`: the saved picks,
/// the header flips, and a go that a [`Step::FlipRunning`] names, before
/// it. A Send with no FlipRunning (the ask for a list) is left in `sends`,
/// for the caller to send as his own message.
pub fn sign_steps(
    steps: Vec<Step>,
    channel: &str,
    lists: &Checklists,
    saved: &Overrides,
    now: u64,
    mut sign: impl FnMut(EventBuilder) -> Result<Event, String>,
) -> Result<Signed, String> {
    let inline = steps.contains(&Step::FlipRunning);
    let mut out = Signed::default();
    let mut go = None;
    for step in steps {
        let is_go = matches!(step, Step::Send { .. });
        let built = match step {
            Step::Save(m) => saved.record(channel, m, now),
            Step::Flip => match lists.flip_to_ideating(channel, now) {
                Some(b) => b,
                None => continue,
            },
            // As a send from the box: no p tag for himself.
            Step::Send { text, to } if inline => {
                let to = Some(to.as_str()).filter(|t| *t != lists.trust.owner);
                message(channel, text, to)?
            }
            Step::Send { text, to } => {
                out.sends.push((text, to));
                continue;
            }
            Step::FlipRunning => match go
                .as_deref()
                .and_then(|g| lists.flip_to_running(channel, g, now))
            {
                Some(b) => b,
                None => continue,
            },
        };
        let ev = sign(built)?;
        if is_go {
            go = Some(ev.id.to_hex());
        }
        out.events.push(ev);
    }
    Ok(out)
}

/// [`sign_steps`]' result.
#[derive(Debug, Default)]
pub struct Signed {
    /// To publish in order, each once the relay stores the one before.
    pub events: Vec<Event>,
    /// Messages to send as the owner's own: (text, to).
    pub sends: Vec<(&'static str, String)>,
}

/// A [`Step::Send`] as the owner's top-level message p-tagging `to`, as
/// a send from the box builds it: signed by the caller so a
/// [`Step::FlipRunning`] after it can name its id.
pub fn message(channel: &str, text: &str, to: Option<&str>) -> Result<EventBuilder, String> {
    let uuid = uuid::Uuid::parse_str(channel).map_err(|_| "bad channel id".to_string())?;
    let to: Vec<&str> = to.into_iter().collect();
    buzz_sdk::build_message(uuid, text, None, &to, false, &[], &[]).map_err(|e| e.to_string())
}

/// The go message's text and the ask for a list.
pub const GO_TEXT: &str = "go";
pub const ASK_LIST_TEXT: &str = "make a checklist for this channel";

/// The newest bot in a channel, not a watcher: who a list request goes to.
pub fn last_bot(
    store: &Store,
    channel: &str,
    watchers: &[String],
    is_bot: impl Fn(&str) -> bool,
) -> Option<String> {
    store
        .channels
        .get(channel)?
        .messages
        .values()
        .filter(|m| !m.deleted && is_bot(&m.author) && !watchers.contains(&m.author))
        .max_by_key(|m| (m.created_at, &m.id))
        .map(|m| m.author.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Flag {
    /// 📣 a person's mention or DM.
    Mention,
    /// 🚩 needs you.
    NeedsYou,
}

impl Flag {
    pub fn icon(self) -> &'static str {
        match self {
            Flag::Mention => "📣",
            Flag::NeedsYou => "🚩",
        }
    }
}

/// One tab's mode and flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tab {
    pub mode: ChanMode,
    /// The flag and since when.
    pub flag: Option<(Flag, u64)>,
}

impl Tab {
    /// Flashes (mode icon <-> flag); off channels and DMs hold a steady 📣.
    pub fn flashes(&self) -> bool {
        self.mode != ChanMode::Off && self.flag.is_some()
    }

    /// The icon to draw on frame `on` (flash phase).
    pub fn icon(&self, on: bool) -> Option<&'static str> {
        match self.flag {
            Some((f, _)) if self.mode == ChanMode::Off || on => Some(f.icon()),
            _ => self.mode.icon(),
        }
    }
}

/// Inputs for one channel's [`tab`].
pub struct World<'a> {
    pub store: &'a Store,
    pub lists: &'a Checklists,
    pub saved: &'a Overrides,
    /// The needs rows (`needs::rows`).
    pub rows: &'a [Row],
    pub is_bot: &'a dyn Fn(&str) -> bool,
    /// When the owner last typed there (0: not known).
    pub typed: u64,
}

/// One channel's tab.
pub fn tab(w: &World, channel: &str) -> Tab {
    let op = w.lists.trust.owner.as_str();
    let ch = w.store.channels.get(channel);
    let dm = ch.is_some_and(|c| c.is_dm);
    let header = w.lists.header(channel);
    let mode = effective(
        header.as_ref(),
        w.saved.get(channel),
        dm,
        mentioned_bot(w.store, op, channel, &w.lists.trust.watchers, w.is_bot),
    );
    // He's been back: posted or typed there.
    let back = ch
        .into_iter()
        .flat_map(|c| c.messages.values())
        .filter(|m| m.author == op && !m.deleted)
        .map(|m| m.created_at)
        .max()
        .unwrap_or(0)
        .max(w.typed);
    let flags: Vec<(Flag, u64)> = w
        .rows
        .iter()
        .filter(|r| r.channel == channel)
        .filter_map(|r| match r.reason {
            // 📣 clears once he has been back to the channel.
            Reason::Mention | Reason::Dm => (r.at > back).then_some((Flag::Mention, r.at)),
            // A queue row: an ask (its row sits in its source channel) stays
            // until its close rule closes it, a contested list until he
            // picks a driver, whatever the mode.
            // An fyi ask waits on nobody: no flag.
            Reason::Contested(_) | Reason::Ask(_) => {
                r.reason.waits().then_some((Flag::NeedsYou, r.at))
            }
        })
        .collect();
    // The strongest flag, since its oldest cause.
    let flag = flags
        .iter()
        .copied()
        .min_by_key(|&(f, at)| (std::cmp::Reverse(f), at));
    Tab { mode, flag }
}

/// `!`: the next flagged channel among `tabs` after `current`, oldest
/// flag first, round again at the end.
pub fn next_flagged<'a>(flagged: &'a [(String, u64)], current: Option<&str>) -> Option<&'a str> {
    let mut order: Vec<&(String, u64)> = flagged.iter().collect();
    order.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
    let at = current.and_then(|c| order.iter().position(|(id, _)| id == c));
    let next = match at {
        Some(i) => order.get(i + 1).or(order.first()),
        None => order.first(),
    };
    next.map(|(id, _)| id.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checklist::Trust;
    use crate::model::Profile;
    use nostr::{Keys, Timestamp};
    use serde_json::json;

    const CH: &str = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
    const DM: &str = "bcd11c3d-f78b-4934-8e48-c08b6baed1c5";
    const NOW: u64 = 1_800_000_000;

    struct T {
        store: Store,
        lists: Checklists,
        saved: Overrides,
        op: Keys,
        human: Keys,
        bot: Keys,
        watcher: Keys,
        control: crate::control::Board,
    }

    fn pk(k: &Keys) -> String {
        k.public_key().to_hex()
    }

    fn sign(who: &Keys, b: EventBuilder, at: u64) -> Event {
        b.custom_created_at(Timestamp::from(at))
            .sign_with_keys(who)
            .unwrap()
    }

    impl T {
        fn new() -> Self {
            let (op, human, bot, watcher) = (
                Keys::generate(),
                Keys::generate(),
                Keys::generate(),
                Keys::generate(),
            );
            let mut store = Store::new(pk(&op));
            store.profiles.insert(
                pk(&bot),
                Profile {
                    is_agent: true,
                    ..Default::default()
                },
            );
            let dm = store.channel_mut(DM);
            dm.is_dm = true;
            dm.members = vec![pk(&op), pk(&human)];
            store.channel_mut(CH);
            let lists = Checklists::new(Trust {
                owner: pk(&op),
                watchers: vec![pk(&watcher)],
            });
            T {
                store,
                lists,
                saved: Overrides::default(),
                op,
                human,
                bot,
                watcher,
                control: crate::control::Board::default(),
            }
        }

        fn post(&mut self, who: &Keys, ch: &str, to: Option<&Keys>, at: u64) -> String {
            let mut tags = vec![Tag::parse(["h", ch]).unwrap()];
            if let Some(k) = to {
                tags.push(Tag::parse(["p", &pk(k)]).unwrap());
            }
            let ev = sign(who, EventBuilder::new(Kind::Custom(9), "hi").tags(tags), at);
            self.store.apply(&ev);
            ev.id.to_hex()
        }

        fn record(&mut self, who: &Keys, kind: u16, d: String, at: u64, v: serde_json::Value) {
            let ty = match kind {
                30470 => "item",
                30471 => "header",
                _ => "watch",
            };
            let tags = [
                ["d", d.as_str()],
                ["h", CH],
                ["t", "buzz-checklist"],
                ["channel", CH],
                ["checklist-type", ty],
            ]
            .map(|t| Tag::parse(t).unwrap());
            let ev = sign(
                who,
                EventBuilder::new(Kind::Custom(kind), v.to_string()).tags(tags),
                at,
            );
            assert!(self.lists.apply(&ev));
        }

        fn list(&mut self, mode: &str, at: u64) {
            let b = self.bot.clone();
            let d = format!("buzz-checklist/header/{CH}/{}", pk(&b));
            self.record(
                &b,
                30471,
                d,
                at,
                json!({"v": 1, "title": "t", "mode": mode}),
            );
        }

        fn wrap_up(&mut self, status: &str, at: u64) {
            let b = self.bot.clone();
            let d = format!("buzz-checklist/item/{CH}/{}/0000000f", pk(&b));
            self.record(
                &b,
                30470,
                d,
                at,
                json!({"text": "wrap-up", "status": status, "standing": "last", "done_at": at}),
            );
        }

        fn tab(&self, ch: &str) -> Tab {
            let bots = [pk(&self.bot), pk(&self.watcher)];
            let is_bot = |p: &str| bots.iter().any(|b| b == p);
            let rows = crate::needs::rows(&self.store, &self.lists, &self.control, is_bot, NOW);
            tab(
                &World {
                    store: &self.store,
                    lists: &self.lists,
                    saved: &self.saved,
                    rows: &rows,
                    is_bot: &is_bot,
                    typed: 0,
                },
                ch,
            )
        }
    }

    #[test]
    fn mode_is_list_then_saved_pick_then_bot_mention() {
        use ChanMode::*;
        let mut t = T::new();
        assert_eq!(t.tab(CH).mode, Off);
        let bot = t.bot.clone();
        let op = t.op.clone();
        t.post(&op, CH, Some(&bot), NOW - 100);
        assert_eq!(t.tab(CH).mode, Ideating);
        let off = sign(&op, record(CH, Off), NOW - 90);
        assert_eq!(parse(&off), Some((CH, Off)));
        // Only the owner's records count, the newest wins.
        assert!(
            !t.saved
                .apply(&sign(&bot, record(CH, Ideating), NOW), &pk(&op))
        );
        assert!(t.saved.apply(&off, &pk(&op)));
        assert!(
            !t.saved
                .apply(&sign(&op, record(CH, Ideating), NOW - 95), &pk(&op))
        );
        assert_eq!(t.tab(CH).mode, Off);
        t.list("running", NOW - 80);
        assert_eq!(t.tab(CH).mode, Running);
        t.list("ideating", NOW - 70);
        assert_eq!(t.tab(CH).mode, Off);
        assert_eq!(t.tab(DM).mode, Off);
    }

    #[test]
    fn a_bot_speaking_after_him_is_no_flag_in_any_mode() {
        // cd963ee5: 🚩 is a queue row; the aei ask manager judges whether a
        // bot's message needs him and raises a conversation ask if so.
        let mut t = T::new();
        let (op, bot) = (t.op.clone(), t.bot.clone());
        t.post(&op, CH, Some(&bot), NOW - 100);
        assert_eq!(t.tab(CH).mode, ChanMode::Ideating);
        t.post(&bot, CH, None, NOW - 90);
        assert_eq!(t.tab(CH).flag, None);
        t.list("running", NOW - 80);
        t.post(&bot, CH, Some(&op), NOW - 70);
        assert_eq!(t.tab(CH).flag, None, "a bot's @mention is no row either");
    }

    #[test]
    fn mentions_flash_a_megaphone_and_hold_it_steady_when_off() {
        let mut t = T::new();
        let (op, human) = (t.op.clone(), t.human.clone());
        t.post(&human, CH, Some(&op), NOW - 50);
        let off = t.tab(CH);
        assert_eq!(
            (off.mode, off.flag),
            (ChanMode::Off, Some((Flag::Mention, NOW - 50)))
        );
        assert!(!off.flashes());
        assert_eq!((off.icon(true), off.icon(false)), (Some("📣"), Some("📣")));
        t.post(&human, DM, None, NOW - 40);
        assert_eq!(t.tab(DM).flag, Some((Flag::Mention, NOW - 40)));
        t.post(&op, CH, None, NOW - 20);
        assert_eq!(t.tab(CH).flag, None);
    }

    /// Running, the watcher's stall alone flags nothing (2026-12-11), nor
    /// does a finished wrap-up (done is never a queue row, cd963ee5): an
    /// open ask from the channel does, and 🚩 outranks 📣.
    #[test]
    fn running_flags_on_an_ask_only() {
        let mut t = T::new();
        let (op, w, bot) = (t.op.clone(), t.watcher.clone(), t.bot.clone());
        t.post(&op, CH, None, NOW - 200);
        t.list("running", NOW - 150);
        t.wrap_up("open", NOW - 150);
        assert_eq!(
            t.tab(CH),
            Tab {
                mode: ChanMode::Running,
                flag: None
            }
        );
        t.record(
            &w,
            30472,
            format!("buzz-checklist/watch/{CH}"),
            NOW - 100,
            json!({"state": "waiting_on_lucian", "since": NOW - 100}),
        );
        assert_eq!(t.tab(CH).flag, None);
        // An ask in #control from this channel: its 🚩 is here, and his
        // post here doesn't clear it.
        let ctl = t.control.channel.clone();
        let raise = |level: &str, at: u64| {
            let d = json!({"level": level, "what": "w", "do": "d", "cost": "c",
                "channel": CH, "link": format!("buzz://message?channel={CH}")});
            sign(
                &bot,
                EventBuilder::new(
                    Kind::Custom(9),
                    format!("ask\n\n{}\n{d}\n```", crate::control::DETAILS_FENCE),
                )
                .tags(
                    [
                        vec!["h".to_string(), ctl.clone()],
                        vec!["control-topic".into(), "ask".into()],
                        vec!["control-action".into(), "go".into(), "👍".into()],
                        vec!["control-approver".into(), pk(&op)],
                    ]
                    .map(|t| Tag::parse(t).unwrap()),
                ),
                at,
            )
        };
        // An fyi ask is a row that waits on nobody: no 🚩 (lucian 9e4b2d64).
        assert!(t.control.apply(&raise("fyi", NOW - 95)));
        assert_eq!(t.tab(CH).flag, None);
        let ask = raise("waiting", NOW - 90);
        assert!(t.control.apply(&ask));
        t.post(&op, CH, None, NOW - 85);
        assert_eq!(t.tab(CH).flag, Some((Flag::NeedsYou, NOW - 90)));
        // 🚩 outranks 📣.
        let h = t.human.clone();
        t.post(&h, CH, Some(&op), NOW - 84);
        assert_eq!(t.tab(CH).flag, Some((Flag::NeedsYou, NOW - 90)));
        t.post(&op, CH, None, NOW - 82);
        assert_eq!(t.tab(&ctl).flag, None);
        let close = sign(
            &bot,
            EventBuilder::new(Kind::Custom(9), "done").tags(
                [
                    vec!["h".to_string(), ctl],
                    vec!["e".into(), ask.id.to_hex(), "".into(), "root".into()],
                    vec!["control-status".into(), "closed".into(), "withdrawn".into()],
                ]
                .map(|t| Tag::parse(t).unwrap()),
            ),
            NOW - 80,
        );
        assert!(t.control.apply(&close));
        assert_eq!(t.tab(CH).flag, None);
        t.wrap_up("done", NOW - 60);
        t.list("ideating", NOW - 59);
        assert_eq!(
            t.tab(CH),
            Tab {
                mode: ChanMode::Ideating,
                flag: None
            }
        );
    }

    #[test]
    fn watchers_are_not_the_bots_mode_and_list_asks_look_for() {
        // Review 94dc1a6f: is_bot counts watchers; these two must not.
        let mut t = T::new();
        let (op, bot, w) = (t.op.clone(), t.bot.clone(), t.watcher.clone());
        t.post(&op, CH, Some(&w), NOW - 100);
        assert_eq!(t.tab(CH).mode, ChanMode::Off, "answering the watcher");
        t.post(&bot, CH, None, NOW - 90);
        t.post(&w, CH, None, NOW - 80);
        let bots = [pk(&bot), pk(&w)];
        let is_bot = |p: &str| bots.iter().any(|b| b == p);
        let watchers = &t.lists.trust.watchers.clone();
        assert_eq!(last_bot(&t.store, CH, watchers, is_bot), Some(pk(&bot)));
        assert!(!mentioned_bot(&t.store, &pk(&op), CH, watchers, is_bot));
        t.post(&op, CH, Some(&bot), NOW - 70);
        assert!(mentioned_bot(&t.store, &pk(&op), CH, watchers, is_bot));
    }

    #[test]
    fn dms_and_contested_channels_refuse_a_pick() {
        let mut t = T::new();
        let is_bot = |_: &str| false;
        let pick =
            |t: &T, ch: &str| steps(&t.store, &t.lists, &t.saved, ch, ChanMode::Ideating, is_bot);
        assert_eq!(pick(&t, DM), Err("DMs have no mode"));
        assert_eq!(pick(&t, CH), Ok(vec![Step::Save(ChanMode::Ideating)]));
        t.list("running", NOW - 10);
        let h = t.human.clone();
        let d = format!("buzz-checklist/header/{CH}/{}", pk(&h));
        t.record(
            &h,
            30471,
            d,
            NOW - 5,
            json!({"v": 1, "title": "u", "mode": "ideating"}),
        );
        assert!(!t.lists.driver(CH).contested.is_empty());
        assert!(pick(&t, CH).unwrap_err().contains("pick a driver"));
    }

    #[test]
    fn a_contested_tab_keeps_its_flag_with_no_mode() {
        // Review 755d1328: two lists, no saved pick, no bot mention: the
        // mode is Off, yet the contested 🚩 must stay for `!` and ⚑ N.
        let mut t = T::new();
        t.list("running", NOW - 10);
        let h = t.human.clone();
        let d = format!("buzz-checklist/header/{CH}/{}", pk(&h));
        t.record(
            &h,
            30471,
            d,
            NOW - 5,
            json!({"v": 1, "title": "u", "mode": "ideating"}),
        );
        let tab = t.tab(CH);
        assert_eq!(tab.mode, ChanMode::Off);
        assert_eq!(tab.flag.map(|(f, _)| f), Some(Flag::NeedsYou));
        assert_eq!((tab.icon(true), tab.icon(false)), (Some("🚩"), Some("🚩")));
    }

    #[test]
    fn a_pick_is_dated_after_the_previous_one() {
        let mut t = T::new();
        let op = t.op.clone();
        let at = |b: EventBuilder| b.sign_with_keys(&op).unwrap().created_at.as_secs();
        assert_eq!(at(t.saved.record(CH, ChanMode::Off, NOW)), NOW);
        let first = t
            .saved
            .record(CH, ChanMode::Off, NOW)
            .sign_with_keys(&op)
            .unwrap();
        assert!(t.saved.apply(&first, &pk(&op)));
        // Same second: a second later, so the newer pick wins.
        let next = t
            .saved
            .record(CH, ChanMode::Ideating, NOW)
            .sign_with_keys(&op)
            .unwrap();
        assert_eq!(next.created_at.as_secs(), NOW + 1);
        assert!(t.saved.apply(&next, &pk(&op)));
        assert_eq!(t.saved.get(CH), Some(ChanMode::Ideating));
        assert_eq!(at(t.saved.record(CH, ChanMode::Off, NOW + 50)), NOW + 50);
    }

    #[test]
    fn the_owner_flips_the_drivers_header_to_ideating() {
        let mut t = T::new();
        t.list("running", NOW - 10);
        let flip = t.lists.flip_to_ideating(CH, NOW - 20).unwrap();
        let ev = flip.sign_with_keys(&t.op).unwrap();
        assert_eq!(
            ev.created_at.as_secs(),
            NOW - 9,
            "newer than the version it replaces"
        );
        assert!(t.lists.apply(&ev));
        let h = t.lists.header(CH).unwrap();
        assert_eq!(
            (h.mode, h.creator, h.title),
            (Mode::Ideating, pk(&t.bot), "t".to_string())
        );
    }

    #[test]
    fn the_owner_flips_the_drivers_header_to_running_with_his_go() {
        let mut t = T::new();
        t.list("ideating", NOW - 10);
        let go = message(CH, GO_TEXT, Some(&pk(&t.bot)))
            .unwrap()
            .sign_with_keys(&t.op)
            .unwrap();
        assert_eq!(tag(&go, "h"), Some(CH));
        assert_eq!(tag(&go, "p").map(str::to_string), Some(pk(&t.bot)));
        let id = go.id.to_hex();
        let flip = t.lists.flip_to_running(CH, &id, NOW - 20).unwrap();
        let ev = flip.sign_with_keys(&t.op).unwrap();
        assert_eq!(ev.created_at.as_secs(), NOW - 9);
        assert_eq!(
            tag(&ev, "d").map(str::to_string),
            Some(format!("buzz-checklist/header/{CH}/{}", pk(&t.bot))),
            "the driver's address, not the owner's"
        );
        assert!(t.lists.apply(&ev));
        let h = t.lists.header(CH).unwrap();
        assert_eq!(
            (h.mode, h.go.clone(), h.creator.clone(), h.title.as_str()),
            (Mode::Running, Some(id), pk(&t.bot), "t")
        );
        assert_eq!(
            plan(ChanMode::Running, Some(&h), None, None),
            Ok(vec![]),
            "already running"
        );
    }

    #[test]
    fn a_pick_signs_in_publish_order_and_leaves_the_ask_to_send() {
        use ChanMode::*;
        let mut t = T::new();
        let bot = pk(&t.bot);
        let op = t.op.clone();
        let sign = |b: EventBuilder| b.sign_with_keys(&op).map_err(|e| e.to_string());
        // No list: the ask goes out as his own message, the save is signed.
        let ask = vec![
            Step::Send {
                text: ASK_LIST_TEXT,
                to: bot.clone(),
            },
            Step::Save(Ideating),
        ];
        let s = sign_steps(ask, CH, &t.lists, &t.saved, NOW, sign).unwrap();
        assert_eq!(s.sends, vec![(ASK_LIST_TEXT, bot.clone())]);
        assert_eq!(s.events.len(), 1);
        assert!(is_record(&s.events[0]));
        // A list and a saved pick: the go, the header naming it, the save.
        t.list("ideating", NOW - 10);
        let h = t.lists.header(CH);
        let steps = plan(Running, h.as_ref(), Some(Off), None).unwrap();
        let s = sign_steps(steps, CH, &t.lists, &t.saved, NOW, sign).unwrap();
        assert!(s.sends.is_empty());
        let [go, flip, save] = s.events.as_slice() else {
            panic!("{:?}", s.events);
        };
        assert_eq!(go.kind.as_u16(), 9);
        assert!(t.lists.apply(flip));
        assert_eq!(t.lists.header(CH).unwrap().go, Some(go.id.to_hex()));
        assert!(is_record(save));
        // His own list: the go p-tags nobody.
        let me = pk(&op);
        let steps = vec![
            Step::Send {
                text: GO_TEXT,
                to: me,
            },
            Step::FlipRunning,
        ];
        let s = sign_steps(steps, CH, &t.lists, &t.saved, NOW, sign).unwrap();
        assert_eq!(tag(&s.events[0], "p"), None);
    }

    #[test]
    fn picking_a_mode_plans_what_to_publish() {
        use ChanMode::*;
        let mut t = T::new();
        let bot = pk(&t.bot);
        assert_eq!(
            plan(Running, None, None, None),
            Err("no list here, and no bot to ask for one")
        );
        assert_eq!(
            plan(Running, None, None, Some(&bot)),
            Ok(vec![Step::Send {
                text: ASK_LIST_TEXT,
                to: bot.clone()
            }])
        );
        assert_eq!(plan(Off, None, None, None), Ok(vec![Step::Save(Off)]));
        // Review 53509a4d: a saved off would hide the list the bot makes.
        assert_eq!(
            plan(Running, None, Some(Off), Some(&bot)),
            Ok(vec![
                Step::Send {
                    text: ASK_LIST_TEXT,
                    to: bot.clone()
                },
                Step::Save(Ideating)
            ])
        );
        t.list("ideating", NOW);
        let h = t.lists.header(CH);
        // The go, then the header to running with it (lucian 2026-11-13).
        assert_eq!(
            plan(Running, h.as_ref(), None, None),
            Ok(vec![
                Step::Send {
                    text: GO_TEXT,
                    to: bot.clone()
                },
                Step::FlipRunning
            ])
        );
        assert_eq!(
            plan(Running, h.as_ref(), Some(Off), None),
            Ok(vec![
                Step::Send {
                    text: GO_TEXT,
                    to: bot.clone()
                },
                Step::FlipRunning,
                Step::Save(Ideating)
            ])
        );
        t.list("running", NOW + 1);
        let h = t.lists.header(CH);
        assert_eq!(plan(Running, h.as_ref(), None, None), Ok(vec![]));
        assert_eq!(
            plan(Ideating, h.as_ref(), None, None),
            Ok(vec![Step::Flip, Step::Save(Ideating)])
        );
        assert_eq!(
            plan(Off, h.as_ref(), None, None),
            Ok(vec![Step::Flip, Step::Save(Off)])
        );
    }

    #[test]
    fn bang_goes_oldest_first_and_round() {
        let f = vec![
            ("b".to_string(), 20),
            ("a".to_string(), 10),
            ("c".to_string(), 30),
        ];
        assert_eq!(next_flagged(&f, None), Some("a"));
        assert_eq!(next_flagged(&f, Some("a")), Some("b"));
        assert_eq!(next_flagged(&f, Some("c")), Some("a"));
        assert_eq!(next_flagged(&f, Some("x")), Some("a"));
        assert_eq!(next_flagged(&[], Some("x")), None);
    }
}
