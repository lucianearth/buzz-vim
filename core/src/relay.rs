//! HTTP side of the relay: NIP-98 `/query` and `/events`, Blossom upload and
//! authenticated media download. Signing helpers mirror `buzz-cli`'s client.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use nostr::{Event, EventBuilder, JsonUtil, Keys, Kind, Tag, Timestamp};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// MIME types the relay's Blossom endpoint accepts (`buzz-cli` ALLOWED_MIMES).
pub const ALLOWED_MIMES: &[&str] = &[
    "image/jpeg",
    "image/png",
    "image/gif",
    "image/webp",
    "video/mp4",
];
/// Also the most a download reads, so one oversized "image" can't eat memory.
pub const MAX_IMAGE_BYTES: usize = 50 * 1024 * 1024;
pub const MAX_VIDEO_BYTES: usize = 500 * 1024 * 1024;
/// Any other file: the relay sniffs it and stores what it can't name as
/// `application/octet-stream` (`buzz-cli` MAX_FILE_BYTES).
pub const MAX_FILE_BYTES: usize = 100 * 1024 * 1024;

#[derive(Clone)]
pub struct Relay {
    http: reqwest::Client,
    /// `https://host` form.
    pub base: String,
    /// `wss://host` form.
    pub ws_url: String,
    pub keys: Keys,
    pub auth_tag: Option<Tag>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BlobDescriptor {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    #[serde(rename = "type", default)]
    pub mime_type: String,
    #[serde(default)]
    pub dim: Option<String>,
    #[serde(default)]
    pub blurhash: Option<String>,
    #[serde(default)]
    pub thumb: Option<String>,
    /// The file's name as we uploaded it, sent as imeta `filename`. Ours,
    /// never the relay's.
    #[serde(skip)]
    pub name: Option<String>,
}

impl BlobDescriptor {
    /// NIP-92 `imeta` tag, same shape `buzz-cli` builds.
    pub fn imeta_tag(&self) -> Vec<String> {
        let mut tag = vec![
            "imeta".to_string(),
            format!("url {}", self.url),
            format!("m {}", self.mime_type),
            format!("x {}", self.sha256),
            format!("size {}", self.size),
        ];
        if let Some(dim) = &self.dim {
            tag.push(format!("dim {dim}"));
        }
        if let Some(bh) = &self.blurhash {
            tag.push(format!("blurhash {bh}"));
        }
        if let Some(th) = &self.thumb {
            tag.push(format!("thumb {th}"));
        }
        if let Some(name) = &self.name {
            tag.push(format!("filename {name}"));
        }
        tag
    }

    /// The Markdown a message carries for it, as `buzz-cli` writes it:
    /// media the relay takes inline embed, any other file is a named link.
    pub fn markdown(&self) -> String {
        if ALLOWED_MIMES.contains(&self.mime_type.as_str()) {
            let label = if self.mime_type.starts_with("video/") {
                "video"
            } else {
                "image"
            };
            return format!("![{label}]({})", self.url);
        }
        let mut label = String::new();
        for c in self.name.as_deref().unwrap_or("File").chars() {
            if "\\`*_{}[]()!<>&".contains(c) {
                label.push('\\');
            }
            label.push(c);
        }
        format!("[{label}](<{}>)", self.url)
    }
}

pub fn http_base(url: &str) -> String {
    url.replace("wss://", "https://")
        .replace("ws://", "http://")
        .trim_end_matches('/')
        .to_string()
}

pub fn ws_base(url: &str) -> String {
    http_base(url)
        .replace("https://", "wss://")
        .replace("http://", "ws://")
}

fn authority(url: &str) -> Result<String> {
    let a = buzz_core::tenant::relay_url_authority(url);
    if a.is_empty() {
        bail!("invalid relay url: {url}");
    }
    Ok(a)
}

impl Relay {
    pub fn new(url: &str, keys: Keys, auth_tag: Option<Tag>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            http,
            base: http_base(url),
            ws_url: ws_base(url),
            keys,
            auth_tag,
        })
    }

    /// Sign an event we publish, carrying the NIP-OA tag when we have one.
    pub fn sign(&self, builder: EventBuilder) -> Result<Event> {
        let builder = match &self.auth_tag {
            Some(t) => builder.tags([t.clone()]),
            None => builder,
        };
        Ok(builder.sign_with_keys(&self.keys)?)
    }

    fn authed(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.auth_tag {
            Some(t) => req.header(
                "x-auth-tag",
                serde_json::to_string(t.as_slice()).unwrap_or_default(),
            ),
            None => req,
        }
    }

    fn nip98(&self, method: &str, url: &str, body: Option<&[u8]>) -> Result<String> {
        let mut tags = vec![
            Tag::parse(["u", url])?,
            Tag::parse(["method", method])?,
            Tag::parse(["nonce", &format!("{:x}", rand_nonce())])?,
        ];
        if let Some(b) = body {
            tags.push(Tag::parse(["payload", &hex::encode(Sha256::digest(b))])?);
        }
        let ev = EventBuilder::new(Kind::Custom(27235), "")
            .tags(tags)
            .sign_with_keys(&self.keys)?;
        Ok(format!("Nostr {}", STANDARD.encode(ev.as_json())))
    }

    /// One-shot historical query (`POST /query`). Filters are ORed.
    pub async fn query(&self, filters: &[Value]) -> Result<Vec<Event>> {
        let url = format!("{}/query", self.base);
        let body = serde_json::to_vec(filters)?;
        let mut last = None;
        for attempt in 0..3u64 {
            let auth = self.nip98("POST", &url, Some(&body))?;
            let res = self
                .authed(self.http.post(&url))
                .header("Authorization", auth)
                .header("Content-Type", "application/json")
                .body(body.clone())
                .send()
                .await;
            match res {
                Ok(r) if r.status().is_success() => {
                    let raw: Vec<Value> = r.json().await?;
                    return Ok(raw
                        .into_iter()
                        .filter_map(|v| serde_json::from_value::<Event>(v).ok())
                        .collect());
                }
                Ok(r) => {
                    let s = r.status();
                    let t = r.text().await.unwrap_or_default();
                    if !(s.as_u16() == 429 || s.is_server_error()) {
                        bail!("query failed ({s}): {t}");
                    }
                    last = Some(anyhow!("query failed ({s}): {t}"));
                }
                Err(e) => last = Some(e.into()),
            }
            tokio::time::sleep(Duration::from_millis(400 * (attempt + 1))).await;
        }
        Err(last.unwrap_or_else(|| anyhow!("query failed")))
    }

    /// Every event one filter matches, page after page (see [`page_all`]):
    /// the relay answers at most [`PAGE`] per query.
    pub async fn query_all(&self, filter: Value) -> Result<Vec<Event>> {
        page_all(filter, PAGE, QUERY_ALL_BOUND, |f| {
            let r = self.clone();
            async move { r.query(&[f]).await }
        })
        .await
    }

    /// [`Relay::query_all`] with a hard ceiling: an error past `max` events
    /// rather than a silently short list.
    pub async fn query_all_at_most(&self, filter: Value, max: usize) -> Result<Vec<Event>> {
        let out = page_all(filter, PAGE, max.saturating_add(1), |f| {
            let r = self.clone();
            async move { r.query(&[f]).await }
        })
        .await?;
        if out.len() > max {
            bail!("more than {max} events; not showing a partial list");
        }
        Ok(out)
    }

    /// Add each agent to the channel as a bot (NIP-29 kind 9000), one at a
    /// time. Stops at the first the relay refuses.
    pub async fn add_members(&self, channel: &str, pubkeys: &[String]) -> Result<()> {
        let uuid = uuid::Uuid::parse_str(channel).context("bad channel id")?;
        for pk in pubkeys {
            let ev = self.sign(buzz_sdk::build_add_member(
                uuid,
                pk,
                Some(buzz_sdk::MemberRole::Bot),
            )?)?;
            self.publish(&ev).await?;
        }
        Ok(())
    }

    /// Submit a signed event (`POST /events`). Errors when the relay rejects
    /// it ([`refused`]), or when we can't know (no answer, a 5xx). A reaction
    /// the relay already has counts as sent.
    pub async fn publish(&self, event: &Event) -> Result<()> {
        self.submit(event).await.map(|_| ())
    }

    /// Submit a newly signed replaceable event that must be stored. The
    /// relay answers `accepted: true, "duplicate: …"` for one it dominates
    /// (an older created_at, or the same second and a higher id) without
    /// storing it; for an id never sent before that means not stored.
    pub async fn publish_new(&self, event: &Event) -> Result<()> {
        let message = self.submit(event).await?;
        if is_duplicate(&message) {
            bail!("the relay kept a newer record and dropped this one ({message})");
        }
        Ok(())
    }

    /// `publish`, returning the relay's message.
    async fn submit(&self, event: &Event) -> Result<String> {
        let url = format!("{}/events", self.base);
        let body = event.as_json().into_bytes();
        let auth = self.nip98("POST", &url, Some(&body))?;
        let r = self
            .authed(self.http.post(&url))
            .header("Authorization", auth)
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await?;
        let s = r.status();
        let t = if s.is_success() {
            // An answer cut off is no answer.
            r.text().await?
        } else {
            r.text().await.unwrap_or_default()
        };
        // A 5xx may have stored it anyway, so it isn't a rejection: sending
        // the same event again is the safe retry.
        if s.is_server_error() {
            bail!("relay error ({s}): {t}");
        }
        if !s.is_success() {
            return Err(Refused(format!("relay rejected event ({s}): {t}")).into());
        }
        // The relay's every 2xx says `accepted`, true or false. Without it
        // (a proxy's page, a cut body) this is no answer.
        let v = serde_json::from_str::<Value>(&t).unwrap_or_default();
        let Some(accepted) = v.get("accepted").and_then(Value::as_bool) else {
            bail!("no answer from the relay ({s} without \"accepted\")");
        };
        let message = v
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        // One reaction per person, target and emoji: a repeat is answered
        // `accepted: false, "duplicate: reaction already exists"`.
        let had = event.kind == Kind::Reaction && is_duplicate(&message);
        if !accepted && !had {
            return Err(Refused(format!("relay rejected event: {message}")).into());
        }
        Ok(message)
    }

    fn blossom_auth(&self, verb: &str, sha256: Option<&str>, server_url: &str) -> Result<String> {
        let exp = (Timestamp::now().as_secs() + 60).to_string();
        let mut tags = vec![Tag::parse(["t", verb])?];
        if let Some(x) = sha256 {
            tags.push(Tag::parse(["x", x])?);
        }
        tags.push(Tag::parse(["expiration", &exp])?);
        tags.push(Tag::parse(["server", &authority(server_url)?])?);
        let content = if verb == "upload" {
            "Upload file"
        } else {
            "Get media"
        };
        let ev = EventBuilder::new(Kind::from(24242), content)
            .tags(tags)
            .sign_with_keys(&self.keys)?;
        Ok(format!("Nostr {}", URL_SAFE_NO_PAD.encode(ev.as_json())))
    }

    /// True when `url` is on our relay's media host (same scheme, host and
    /// port), the only place our Blossom auth may go.
    pub fn is_ours(&self, url: &str) -> bool {
        same_origin(url, &self.base)
    }

    /// A file in our relay's media store: a link to it needs our auth, so
    /// we download it ourselves instead of handing it to a browser.
    pub fn is_file(&self, url: &str) -> bool {
        self.is_ours(url) && reqwest::Url::parse(url).is_ok_and(|u| u.path().starts_with("/media/"))
    }

    /// BUD-02 upload. Caller has already checked type and size.
    pub async fn upload(&self, bytes: Vec<u8>, mime: &str) -> Result<BlobDescriptor> {
        let sha = hex::encode(Sha256::digest(&bytes));
        // Cheap to clone for the legacy-endpoint retry.
        let bytes = bytes::Bytes::from(bytes);
        // Images are capped at 50 MB; video and other files go up to 500 and
        // 100 MB, which need the longer timeout on a slow uplink.
        let timeout = if mime.starts_with("image/") { 120 } else { 600 };
        let mut url = format!("{}/upload", self.base);
        for legacy in [false, true] {
            if legacy {
                url = format!("{}/media/upload", self.base);
            }
            let auth = self.blossom_auth("upload", Some(&sha), &self.base)?;
            let r = self
                .authed(self.http.put(&url))
                .timeout(Duration::from_secs(timeout))
                .header("Authorization", auth)
                .header("Content-Type", mime)
                .header("X-SHA-256", &sha)
                .body(bytes.clone())
                .send()
                .await?;
            let s = r.status();
            if s.is_success() {
                let mut d: BlobDescriptor = r.json().await.context("bad upload response")?;
                if d.mime_type.is_empty() {
                    d.mime_type = mime.to_string();
                }
                return Ok(d);
            }
            let t = r.text().await.unwrap_or_default();
            if !legacy && (s.as_u16() == 404 || s.as_u16() == 405) {
                continue;
            }
            bail!("upload failed ({s}): {t}");
        }
        unreachable!()
    }

    /// Authenticated BUD-01 GET of a media URL on this relay.
    pub async fn download(&self, url: &str) -> Result<Vec<u8>> {
        self.download_progress(url, |_, _| {}).await
    }

    /// `download`, calling `progress(bytes so far, total if known)` as
    /// chunks arrive.
    pub async fn download_progress(
        &self,
        url: &str,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>> {
        let auth = self.blossom_auth("get", None, url)?;
        let mut r = self
            .authed(self.http.get(url))
            .timeout(Duration::from_secs(120))
            .header("Authorization", auth)
            .send()
            .await?;
        let s = r.status();
        if !s.is_success() {
            bail!("download failed ({s})");
        }
        let total = r.content_length();
        if total.is_some_and(|t| t > MAX_IMAGE_BYTES as u64) {
            bail!("too large to download");
        }
        let mut out = Vec::with_capacity(total.unwrap_or(0) as usize);
        while let Some(chunk) = r.chunk().await? {
            if out.len() as u64 + chunk.len() as u64 > MAX_IMAGE_BYTES as u64 {
                bail!("too large to download");
            }
            out.extend_from_slice(&chunk);
            progress(out.len() as u64, total);
        }
        Ok(out)
    }

    /// Authenticated GET of any file on this relay, streamed into `path`
    /// (no size cap: it goes to disk, not memory). A failed download,
    /// refused or cut off, leaves nothing behind, not even the empty file
    /// the caller made to claim the name.
    pub async fn download_to(&self, url: &str, path: &std::path::Path) -> Result<u64> {
        use tokio::io::AsyncWriteExt;
        // A big video on a slow link can take a long time; what counts as
        // failure is the bytes stopping.
        const STALL: Duration = Duration::from_secs(60);
        let res = async {
            let auth = self.blossom_auth("get", None, url)?;
            let mut r = tokio::time::timeout(
                STALL,
                self.authed(self.http.get(url))
                    // The client's 30 s total is for small calls.
                    .timeout(Duration::from_secs(24 * 3600))
                    .header("Authorization", auth)
                    .send(),
            )
            .await
            .map_err(|_| anyhow::anyhow!("download timed out"))??;
            let s = r.status();
            if !s.is_success() {
                bail!("download failed ({s})");
            }
            let mut f = tokio::fs::File::create(path).await?;
            let mut n = 0u64;
            while let Some(chunk) = tokio::time::timeout(STALL, r.chunk())
                .await
                .map_err(|_| anyhow::anyhow!("download stalled"))??
            {
                f.write_all(&chunk).await?;
                n += chunk.len() as u64;
            }
            f.flush().await?;
            anyhow::Ok(n)
        }
        .await;
        if res.is_err() {
            let _ = tokio::fs::remove_file(path).await;
        }
        res
    }

    /// Archived identities (NIP-IA): the `p` tags of the newest kind 13535
    /// signed by the relay's own NIP-11 `self` key.
    pub async fn archived(&self) -> Result<Vec<String>> {
        let info: Value = self
            .authed(self.http.get(&self.base))
            .header("Accept", "application/nostr+json")
            .send()
            .await?
            .json()
            .await?;
        let me = info
            .get("self")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("relay info has no self key"))?
            .to_ascii_lowercase();
        let evs = self
            .query(&[serde_json::json!({"kinds": [13535], "authors": [me], "limit": 1})])
            .await?;
        Ok(evs
            .iter()
            .filter(|e| e.pubkey.to_hex() == me)
            .max_by_key(|e| e.created_at)
            .map(|e| {
                crate::model::tags(e, "p")
                    .filter_map(|t| t.get(1).cloned())
                    .collect()
            })
            .unwrap_or_default())
    }
}

fn rand_nonce() -> u128 {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    t ^ (std::process::id() as u128) << 64
}

fn same_origin(a: &str, b: &str) -> bool {
    let origin = |u: &str| {
        reqwest::Url::parse(u).ok().map(|u| {
            (
                u.scheme().to_string(),
                u.host_str().map(str::to_string),
                u.port_or_known_default(),
            )
        })
    };
    matches!((origin(a), origin(b)), (Some(x), Some(y)) if x == y)
}

/// The relay's own no to an event: it isn't stored.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Whether a failed [`Relay::publish`] is the relay's no. Any other error
/// (no answer, a 5xx) leaves it open whether the event was stored.
pub fn refused(e: &anyhow::Error) -> bool {
    e.is::<Refused>()
}

/// The relay's "accepted but not stored" answer (buzz-cli's own rule).
fn is_duplicate(message: &str) -> bool {
    message == "duplicate" || message.starts_with("duplicate:")
}

/// The most the relay bridge returns for one query.
pub const PAGE: usize = 500;
/// Where [`Relay::query_all`] stops paging: a runaway filter costs at most
/// this many events, and what came back so far is kept.
pub const QUERY_ALL_BOUND: usize = 20_000;

/// Fetch every event `filter` matches, newest first, following the relay
/// bridge's composite `(until, before_id)` cursor (`created_at < until`, or
/// the same second and `id > before_id`) until a short page. Stops at
/// `bound` events, or if a page brings nothing new.
pub async fn page_all<F, Fut>(
    mut filter: Value,
    page: usize,
    bound: usize,
    mut fetch: F,
) -> Result<Vec<Event>>
where
    F: FnMut(Value) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<Event>>>,
{
    let mut out: Vec<Event> = vec![];
    let mut seen = std::collections::HashSet::new();
    loop {
        filter["limit"] = serde_json::json!(page);
        let got = fetch(filter.clone()).await?;
        let full = got.len() >= page;
        let Some(last) = got.last().map(|e| (e.created_at.as_secs(), e.id.to_hex())) else {
            return Ok(out);
        };
        let before = out.len();
        out.extend(got.into_iter().filter(|e| seen.insert(e.id)));
        if !full || out.len() == before || out.len() >= bound {
            return Ok(out);
        }
        filter["until"] = serde_json::json!(last.0);
        filter["before_id"] = serde_json::json!(last.1);
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use nostr::Event;
    use serde_json::Value;

    /// The relay bridge's answer to one filter over `all`, kinds and tags
    /// aside: newest first, ties by id ascending, the composite cursor,
    /// `limit`.
    pub fn answer(all: &[Event], f: &Value) -> Vec<Event> {
        let mut v: Vec<&Event> = all.iter().collect();
        v.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.id.to_hex().cmp(&b.id.to_hex()))
        });
        let until = f["until"].as_u64();
        let before = f["before_id"].as_str();
        v.into_iter()
            .filter(|e| match (until, before) {
                (Some(u), Some(b)) => {
                    let at = e.created_at.as_secs();
                    at < u || (at == u && e.id.to_hex().as_str() > b)
                }
                (Some(u), None) => e.created_at.as_secs() <= u,
                _ => true,
            })
            .take(f["limit"].as_u64().unwrap_or(500) as usize)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{fake, page_all};
    use nostr::{EventBuilder, Keys, Kind, Timestamp};

    fn evs(n: u64, per_second: u64) -> Vec<nostr::Event> {
        let k = Keys::generate();
        (0..n)
            .map(|i| {
                EventBuilder::new(Kind::Custom(30470), format!("{i}"))
                    .custom_created_at(Timestamp::from(1000 + i / per_second))
                    .sign_with_keys(&k)
                    .unwrap()
            })
            .collect()
    }

    /// 1234 events, seven to a second so ties straddle every page edge:
    /// all of them come back once, in three pages.
    #[tokio::test]
    async fn paging_gets_every_event_past_one_page() {
        let all = evs(1234, 7);
        let mut calls = 0;
        let got = page_all(serde_json::json!({"kinds": [30470]}), 500, 20_000, |f| {
            calls += 1;
            let page = fake::answer(&all, &f);
            async move { Ok(page) }
        })
        .await
        .unwrap();
        assert_eq!(calls, 3);
        assert_eq!(got.len(), 1234);
        let mut ids: Vec<_> = got.iter().map(|e| e.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 1234);
        // Exactly one page's worth ends with an empty page.
        let all = evs(500, 3);
        let got = page_all(serde_json::json!({}), 500, 20_000, |f| {
            let page = fake::answer(&all, &f);
            async move { Ok(page) }
        })
        .await
        .unwrap();
        assert_eq!(got.len(), 500);
    }

    /// A bound stops the paging; a relay that ignores the cursor can't loop.
    #[tokio::test]
    async fn paging_stops_at_the_bound_and_on_a_stuck_cursor() {
        let all = evs(1234, 1);
        let got = page_all(serde_json::json!({}), 500, 600, |f| {
            let page = fake::answer(&all, &f);
            async move { Ok(page) }
        })
        .await
        .unwrap();
        assert_eq!(got.len(), 1000);
        let mut calls = 0;
        let got = page_all(serde_json::json!({}), 500, 20_000, |_| {
            calls += 1;
            let page = all[..500].to_vec();
            async move { Ok(page) }
        })
        .await
        .unwrap();
        assert_eq!((got.len(), calls), (500, 2));
    }

    /// A relay that answers every request with `body` (HTTP 200).
    async fn answering(body: &'static str) -> super::Relay {
        answering_status("200 OK", body).await
    }

    /// The same, with another HTTP status.
    async fn answering_status(status: &'static str, body: &'static str) -> super::Relay {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let mut buf = vec![0u8; 1 << 16];
                let _ = c.read(&mut buf).await;
                let r = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = c.write_all(r.as_bytes()).await;
            }
        });
        super::Relay::new(
            &format!("http://127.0.0.1:{port}"),
            nostr::Keys::generate(),
            None,
        )
        .unwrap()
    }

    fn signed(r: &super::Relay) -> nostr::Event {
        r.sign(nostr::EventBuilder::new(nostr::Kind::from(30078u16), "{}"))
            .unwrap()
    }

    /// A dominated replaceable event: accepted, "duplicate:", not stored.
    #[tokio::test]
    async fn a_duplicate_answer_to_a_new_record_is_not_stored() {
        let r = answering(r#"{"event_id":"x","accepted":true,"message":"duplicate: superseded"}"#)
            .await;
        let ev = signed(&r);
        let err = r.publish_new(&ev).await.unwrap_err().to_string();
        assert!(
            err.contains("dropped") && err.contains("duplicate: superseded"),
            "{err}"
        );
        // A plain publish (a resend is fine) still takes it as sent.
        assert!(r.publish(&ev).await.is_ok());
        let r = answering(r#"{"accepted":true,"message":"duplicate"}"#).await;
        assert!(r.publish_new(&signed(&r)).await.is_err());
    }

    #[tokio::test]
    async fn a_stored_record_and_a_refusal() {
        let r = answering(r#"{"event_id":"x","accepted":true,"message":""}"#).await;
        assert!(r.publish_new(&signed(&r)).await.is_ok());
        let r = answering(r#"{"accepted":false,"message":"blocked: no"}"#).await;
        let err = r.publish_new(&signed(&r)).await.unwrap_err().to_string();
        assert!(err.contains("relay rejected event: blocked: no"), "{err}");
        // "duplicate" inside another message is not the duplicate answer.
        let r = answering(r#"{"accepted":true,"message":"stored; not a duplicate:"}"#).await;
        assert!(r.publish_new(&signed(&r)).await.is_ok());
    }

    /// A repeated reaction is sent; another kind's duplicate, or any other
    /// no, is the relay's; no answer is neither.
    #[tokio::test]
    async fn a_repeated_reaction_is_sent_and_silence_is_no_refusal() {
        let r =
            answering(r#"{"accepted":false,"message":"duplicate: reaction already exists"}"#).await;
        let react = |r: &super::Relay| {
            r.sign(EventBuilder::new(Kind::Reaction, "\u{1F44D}"))
                .unwrap()
        };
        assert!(r.publish(&react(&r)).await.is_ok());
        assert!(super::refused(&r.publish(&signed(&r)).await.unwrap_err()));
        let r = answering(r#"{"accepted":false,"message":"blocked: no"}"#).await;
        assert!(super::refused(&r.publish(&react(&r)).await.unwrap_err()));
        let r = super::Relay::new("http://127.0.0.1:1", Keys::generate(), None).unwrap();
        assert!(!super::refused(&r.publish(&react(&r)).await.unwrap_err()));
    }

    /// A 4xx is the relay's no; a 5xx may have stored the event anyway.
    #[tokio::test]
    async fn a_4xx_is_a_refusal_and_a_5xx_is_not() {
        for (status, no) in [
            ("400 Bad Request", true),
            ("403 Forbidden", true),
            ("500 Internal Server Error", false),
            ("503 Service Unavailable", false),
        ] {
            let r = answering_status(status, r#"{"error":"no"}"#).await;
            let err = r.publish(&signed(&r)).await.expect_err(status);
            // The answer itself, not a failed connection.
            assert!(err.to_string().contains(status), "{status}: {err}");
            assert_eq!(super::refused(&err), no, "{status}: {err}");
        }
    }

    /// A 2xx that doesn't say `accepted` leaves it open.
    #[tokio::test]
    async fn a_success_without_accepted_is_no_answer() {
        for body in [
            "",
            "<html>busy</html>",
            r#"{"event_id":"x","accepted":true,"mess"#,
            r#"{"message":""}"#,
            r#"{"accepted":"true"}"#,
        ] {
            let r = answering(body).await;
            let err = r.publish(&signed(&r)).await.expect_err(body);
            assert!(!super::refused(&err), "{body}: {err}");
            assert!(err.to_string().starts_with("no answer"), "{err}");
        }
        let r = answering(r#"{"event_id":"x","accepted":true,"message":""}"#).await;
        assert!(r.publish(&signed(&r)).await.is_ok());
    }

    /// A refused download takes the claimed name back out of the folder.
    #[tokio::test]
    async fn refused_download_leaves_nothing() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let mut buf = [0u8; 4096];
                let _ = c.read(&mut buf).await;
                let _ = c
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .await;
            }
        });
        let relay = super::Relay::new(
            &format!("ws://127.0.0.1:{port}"),
            nostr::Keys::generate(),
            None,
        )
        .unwrap();
        let dir = std::env::temp_dir().join(format!("bv-dl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let url = format!("http://127.0.0.1:{port}/media/abc.pdf");
        let path = crate::links::free_path(&dir, "my doc.pdf").unwrap();
        let err = relay.download_to(&url, &path).await.unwrap_err();
        assert!(err.to_string().contains("404"), "{err}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn same_origin_is_exact() {
        let base = "https://buzz.gitcoin.co";
        assert!(super::same_origin(
            "https://buzz.gitcoin.co/media/a.png",
            base
        ));
        assert!(super::same_origin(
            "https://buzz.gitcoin.co:443/media/a.png",
            base
        ));
        assert!(!super::same_origin(
            "https://buzz.gitcoin.co.evil.com/a.png",
            base
        ));
        assert!(!super::same_origin(
            "https://buzz.gitcoin.co@evil.com/a.png",
            base
        ));
        assert!(!super::same_origin("http://buzz.gitcoin.co/a.png", base));
    }

    /// A body with no length that runs past the cap stops at the cap.
    #[tokio::test]
    async fn download_stops_past_the_cap() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut req = [0u8; 4096];
            let _ = s.read(&mut req).await;
            s.write_all(b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n")
                .await
                .unwrap();
            let chunk = vec![0u8; 1 << 20];
            for _ in 0..(super::MAX_IMAGE_BYTES >> 20) + 2 {
                if s.write_all(&chunk).await.is_err() {
                    return;
                }
            }
        });
        let r = super::Relay::new(
            &format!("http://127.0.0.1:{port}"),
            nostr::Keys::generate(),
            None,
        )
        .unwrap();
        let err = r
            .download(&format!("http://127.0.0.1:{port}/x.png"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("too large"), "{err}");
    }
}
