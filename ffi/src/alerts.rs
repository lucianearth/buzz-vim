//! The alert half of Buzz Vim (checklist d2b68f40, folded into the app from
//! the separate Buzz Alerts app): one-shot calls over HTTP with no `Client`
//! and no sync, so the app's token reports and the notification extension's
//! receipts each do one small thing and stop.
//! - `alert_post`: a message in a channel (the app's tokens and receipts for
//!   aei's host/ask-push.py, in the channel the sender reads).

use buzz_vim_core::relay::Relay;

fn relay(relay_url: &str, secret: &str, auth_tag: Option<&str>) -> Result<Relay, crate::BuzzError> {
    let (keys, auth) = crate::login(secret, auth_tag)?;
    Ok(Relay::new(relay_url, keys, auth)?)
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
