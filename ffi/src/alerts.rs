//! The alert app's Rust half (Buzz Alerts, ios/Alerts): one-shot calls over
//! HTTP with no `Client` and no sync, so the app, its Live Activity buttons
//! and its notification extension each do one small thing and stop.
//! - `alert_asks`: the open asks in #control still lucian's, most urgent
//!   first.
//! - `alert_react`: answer an ask (its declared emoji as a reaction).
//! - `alert_post`: a message in a channel (the app's tokens and receipts for
//!   aei's host/ask-push.py, in the channel the sender reads).

use buzz_vim_core::control::{self, AskLevel, Board, Note};
use buzz_vim_core::relay::Relay;
use nostr::EventId;

/// One declared action: the button's name and the reaction it sends.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct AlertAction {
    pub name: String,
    pub emoji: String,
}

/// An open ask, as the app lists it.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct AlertAsk {
    pub id: String,
    /// "hurting", "waiting" or "fyi".
    pub level: String,
    pub what: String,
    /// The one action (details' `do`).
    pub action: String,
    pub cost: String,
    /// Where the ask came from: a buzz:// link Buzz Vim opens.
    pub link: String,
    pub at: u64,
    pub actions: Vec<AlertAction>,
}

fn level_name(l: AskLevel) -> &'static str {
    match l {
        AskLevel::Hurting => "hurting",
        AskLevel::Waiting => "waiting",
        AskLevel::Fyi => "fyi",
    }
}

fn row(n: &Note, level: AskLevel) -> AlertAsk {
    let d = n.details.as_ref().ok();
    let field = |k: &str| {
        d.and_then(|d| d.get(k))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    AlertAsk {
        id: n.id.clone(),
        level: level_name(level).into(),
        what: field("what"),
        action: field("do"),
        cost: field("cost"),
        link: field("link"),
        at: n.created_at,
        actions: n
            .actions
            .iter()
            .map(|a| AlertAction {
                name: a.name.clone(),
                emoji: a.emoji.clone(),
            })
            .collect(),
    }
}

/// The board's open asks still lucian's, most urgent level first, then
/// oldest first: aei ask-push's `needs_lucian` (the Lock Screen card's list),
/// which drops an ask the watcher marked ask-relayed, and its order.
fn open_asks(board: &Board) -> Vec<AlertAsk> {
    let mut v: Vec<(AskLevel, AlertAsk)> = board
        .open_requests()
        .into_iter()
        .filter(|n| !board.relayed(n))
        .filter_map(|n| n.ask_level().map(|l| (l, row(n, l))))
        .collect();
    v.sort_by(|(la, a), (lb, b)| (lb, a.at, &a.id).cmp(&(la, b.at, &b.id)));
    v.into_iter().map(|(_, a)| a).collect()
}

fn relay(relay_url: &str, secret: &str, auth_tag: Option<&str>) -> Result<Relay, crate::BuzzError> {
    let (keys, auth) = crate::login(secret, auth_tag)?;
    Ok(Relay::new(relay_url, keys, auth)?)
}

/// The open asks in `channel` (#control), read the way Buzz Vim's Control
/// page reads it (`control::fetch`: 60 days, and the reactions).
#[uniffi::export(async_runtime = "tokio")]
pub async fn alert_asks(
    relay_url: String,
    secret: String,
    auth_tag: Option<String>,
    channel: String,
) -> Result<Vec<AlertAsk>, crate::BuzzError> {
    let r = relay(&relay_url, &secret, auth_tag.as_deref())?;
    let (evs, _) = control::fetch(&r, &channel, crate::now()).await?;
    let mut board = Board::new(&channel);
    for ev in &evs {
        board.apply(ev);
    }
    Ok(open_asks(&board))
}

/// React `emoji` on the event `target` (an ask: its declared action's
/// emoji). Returns the reaction's id once the relay has accepted it.
#[uniffi::export(async_runtime = "tokio")]
pub async fn alert_react(
    relay_url: String,
    secret: String,
    auth_tag: Option<String>,
    target: String,
    emoji: String,
) -> Result<String, crate::BuzzError> {
    let r = relay(&relay_url, &secret, auth_tag.as_deref())?;
    let id = EventId::from_hex(&target).map_err(|e| crate::BuzzError::Failed(e.to_string()))?;
    let ev = r.sign(buzz_sdk::build_reaction(id, &emoji).map_err(anyhow::Error::from)?)?;
    r.publish(&ev).await?;
    Ok(ev.id.to_hex())
}

/// Post `text` to `channel`. Returns the message id once the relay has
/// accepted it.
#[uniffi::export(async_runtime = "tokio")]
pub async fn alert_post(
    relay_url: String,
    secret: String,
    auth_tag: Option<String>,
    channel: String,
    text: String,
) -> Result<String, crate::BuzzError> {
    let r = relay(&relay_url, &secret, auth_tag.as_deref())?;
    let uuid = uuid::Uuid::parse_str(&channel)
        .map_err(|_| crate::BuzzError::Failed("bad channel id".into()))?;
    let builder = buzz_sdk::build_message(uuid, &text, None, &[], false, &[], &[])
        .map_err(|e| crate::BuzzError::Failed(e.to_string()))?;
    let ev = r.sign(builder)?;
    r.publish(&ev).await?;
    Ok(ev.id.to_hex())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nostr::{EventBuilder, Keys, Kind, Tag};
    use serde_json::json;

    const CH: &str = control::DEFAULT_CHANNEL;

    fn ask(keys: &Keys, op: &str, level: &str, what: &str, at: u64) -> nostr::Event {
        let d = json!({"level": level, "what": what, "do": "👍 to ship", "cost": "users wait",
                       "channel": CH, "link": "buzz://message?channel=x&id=y"});
        let content = format!("x\n\n```json control-details\n{d:#}\n```");
        let tags = [
            vec!["h", CH],
            vec!["control-topic", "ask"],
            vec!["control-day", "2026-12-09"],
            vec!["control-source", "taskbot"],
            vec!["control-status", "open"],
            vec!["control-approver", op],
            vec!["control-action", "go", "👍"],
            vec!["control-action", "decline", "👎"],
        ];
        EventBuilder::new(Kind::Custom(9), content)
            .tags(tags.iter().map(|t| Tag::parse(t.clone()).unwrap()))
            .custom_created_at(nostr::Timestamp::from(at))
            .sign_with_keys(keys)
            .unwrap()
    }

    /// A kind-9 reply in `root`'s thread in `channel` with `tags`, signed as
    /// the watcher seat (the board matches the pubkey, not the signature).
    fn watcher_reply(root: &nostr::Event, channel: &str, tags: &[&[&str]]) -> nostr::Event {
        let root = root.id.to_hex();
        let (h, e) = (["h", channel], ["e", root.as_str(), "", "root"]);
        let mut all: Vec<&[&str]> = vec![&h, &e];
        all.extend_from_slice(tags);
        let ev = EventBuilder::new(Kind::Custom(9), "answered in thread")
            .tags(all.iter().map(|t| Tag::parse(t.to_vec()).unwrap()))
            .sign_with_keys(&Keys::generate())
            .unwrap();
        let watcher =
            nostr::PublicKey::from_hex(buzz_vim_core::checklist::DEFAULT_WATCHER).unwrap();
        nostr::Event::new(
            ev.id,
            watcher,
            ev.created_at,
            ev.kind,
            ev.tags,
            ev.content,
            ev.sig,
        )
    }

    #[test]
    fn open_asks_drop_ones_the_watcher_marked_ask_relayed_in_control() {
        let (bot, lucian) = (Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let relayed = ask(&bot, &op, "hurting", "relayed", 10);
        let forged = ask(&bot, &op, "hurting", "forged mark", 11);
        let bare = ask(&bot, &op, "hurting", "bare tag", 12);
        let elsewhere = ask(&bot, &op, "hurting", "marked elsewhere", 13);
        let other_ch = "00000000-0000-4000-8000-000000000000";
        let marks = [
            // aei ask-watch's mark: the watcher's reply in #control.
            watcher_reply(&relayed, CH, &[&["ask-relayed", "answered"]]),
            // The same tag from anyone else, with no value, or posted
            // outside #control counts for nothing.
            {
                let w = watcher_reply(&forged, CH, &[&["ask-relayed", "answered"]]);
                EventBuilder::new(w.kind, w.content.clone())
                    .tags(w.tags.iter().cloned())
                    .sign_with_keys(&bot)
                    .unwrap()
            },
            watcher_reply(&bare, CH, &[&["ask-relayed"]]),
            watcher_reply(&elsewhere, other_ch, &[&["ask-relayed", "answered"]]),
        ];
        let mut b = Board::new(CH);
        for e in [&relayed, &forged, &bare, &elsewhere]
            .into_iter()
            .chain(&marks)
        {
            b.apply(e);
        }
        let whats: Vec<String> = open_asks(&b).into_iter().map(|a| a.what).collect();
        assert_eq!(whats, ["forged mark", "bare tag", "marked elsewhere"]);
    }

    #[test]
    fn open_asks_rank_by_level_then_oldest_and_drop_answered_ones() {
        let (bot, lucian) = (Keys::generate(), Keys::generate());
        let op = lucian.public_key().to_hex();
        let evs = [
            ask(&bot, &op, "fyi", "a note", 10),
            ask(&bot, &op, "waiting", "newer wait", 30),
            ask(&bot, &op, "waiting", "older wait", 20),
            ask(&bot, &op, "hurting", "relay down", 40),
            ask(&bot, &op, "hurting", "answered", 5),
        ];
        let mut b = Board::new(CH);
        for e in &evs {
            b.apply(e);
        }
        // lucian's 👎 on the last one closes it.
        let no = buzz_sdk::build_reaction(evs[4].id, "👎")
            .unwrap()
            .sign_with_keys(&lucian)
            .unwrap();
        b.apply(&no);
        let got = open_asks(&b);
        let whats: Vec<&str> = got.iter().map(|a| a.what.as_str()).collect();
        assert_eq!(whats, ["relay down", "older wait", "newer wait", "a note"]);
        assert_eq!(got[0].level, "hurting");
        assert_eq!(
            (got[0].action.as_str(), got[0].cost.as_str()),
            ("👍 to ship", "users wait")
        );
        assert_eq!(
            got[0].actions,
            [
                AlertAction {
                    name: "go".into(),
                    emoji: "👍".into()
                },
                AlertAction {
                    name: "decline".into(),
                    emoji: "👎".into()
                },
            ]
        );
    }
}
