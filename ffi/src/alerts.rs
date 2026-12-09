//! The alert half of Buzz Vim (checklist d2b68f40, folded into the app from
//! the separate Buzz Alerts app): one-shot calls over HTTP with no `Client`
//! and no sync, so the Live Activity's buttons, the ASK notification
//! actions and the notification extension each do one small thing and stop.
//! - `alert_react`: answer an ask (its declared emoji as a reaction).
//! - `alert_post`: a message in a channel (the app's tokens and receipts for
//!   aei's host/ask-push.py, in the channel the sender reads).

use buzz_vim_core::relay::Relay;
use nostr::EventId;

fn relay(relay_url: &str, secret: &str, auth_tag: Option<&str>) -> Result<Relay, crate::BuzzError> {
    let (keys, auth) = crate::login(secret, auth_tag)?;
    Ok(Relay::new(relay_url, keys, auth)?)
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
