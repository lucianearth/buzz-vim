//! Crash self-reporting, the Rust half. The app calls `install_panic_hook`
//! at launch; a panic appends one line (time, thread, message, file:line) to
//! a file in the app container before unwinding, so the next launch can post
//! it. Release builds are stripped, so there is no backtrace to add.
//! `crash_report` turns a pending report folder (written by the app's
//! Crash.swift) into the message the app posts.

use std::io::Write;

use buzz_vim_core::relay::{BlobDescriptor, Relay};
use serde_json::{Map, Value};

/// Panic messages can quote the string being sliced; keep only the start.
const MAX_MESSAGE: usize = 300;
/// A report file bigger than this is left out (a file dropped into the
/// folder from the Files app), so reading a report can't use up memory.
const MAX_FILE: u64 = 1024 * 1024;
/// panic.txt stops growing here (a panic in a loop): the first panics are
/// the ones that say what went wrong, and the report keeps them.
const MAX_PANIC_FILE: u64 = 64 * 1024;

/// Append each panic to `path`, then run the default hook as before.
#[uniffi::export]
pub fn install_panic_hook(path: String) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("(no message)");
        let message: String = redact(message).chars().take(MAX_MESSAGE).collect();
        let place = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let thread = std::thread::current();
        let line = format!(
            "{} thread {}: {} at {}\n",
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            thread.name().unwrap_or("?"),
            message.replace('\n', " "),
            place,
        );
        let room = std::fs::metadata(&path).map_or(0, |m| m.len()) < MAX_PANIC_FILE;
        if room
            && let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
        {
            let _ = f.write_all(line.as_bytes());
        }
        previous(info);
    }));
}

/// Panic text without the text it quotes. A bad slice quotes the string it
/// cut (`...`) and an unwrapped error's Debug quotes its strings ("..."):
/// either can be a channel's or a person's name, and the report goes to a
/// shared channel. Each quote becomes its length; the code a message names
/// in backticks (`Option::unwrap()`, `None`) stays.
fn redact(message: &str) -> String {
    let code = |s: &str| s.contains("::") || matches!(s, "None" | "Some" | "Ok" | "Err");
    let mut out = String::new();
    let mut chars = message.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        if c != '`' && c != '"' {
            continue;
        }
        let mut inner = String::new();
        let mut closed = false;
        while let Some(d) = chars.next() {
            if d == c {
                closed = true;
                break;
            }
            inner.push(d);
            // Debug escapes a quote inside a string as \".
            if d == '\\'
                && let Some(e) = chars.next()
            {
                inner.push(e);
            }
        }
        match c == '`' && code(&inner) {
            true => out.push_str(&inner),
            false => out.push_str(&format!("{} chars", inner.chars().count())),
        }
        if closed {
            out.push(c);
        }
    }
    out
}

/// A summary line as plain text: the markdown the app reads (emphasis,
/// code, links, `<...>`) escaped, so a crumb or a panic can't style the
/// message or open a code fence.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        if "\\`*_[]<>~|".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A crumb as an older build wrote it, with the tab's label (`#name`,
/// `@name`): the label and the rest of the line go. Builds since log the
/// tab's kind and a short id (Crash.swift `tag`).
fn unnamed(crumb: &str) -> String {
    match crumb.split_once(" tab=") {
        Some((head, tab)) if tab.starts_with(['#', '@']) => format!("{head} tab=(name hidden)"),
        _ => crumb.to_string(),
    }
}

/// For the simulator check only (BUZZ_VIM_FORCE_PANIC): a real Rust panic
/// through the FFI, as a bug would cause.
#[uniffi::export]
pub fn force_panic() {
    panic!("forced panic (BUZZ_VIM_FORCE_PANIC)");
}

/// What the app posts: a short summary, and every file as one JSON.
#[derive(uniffi::Record)]
pub struct CrashReport {
    pub summary: String,
    pub json: String,
}

/// The report in `dir`, a pending folder holding any of `running` (the
/// marker: the last run ended in the foreground), `crumbs`, `panic.txt`,
/// `diagnostic.json` and `metrics.json` (MetricKit payloads). None when
/// there's nothing worth posting: a daily metrics payload with only normal
/// exits.
#[uniffi::export]
pub fn crash_report(dir: String) -> Option<CrashReport> {
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    names.sort();
    let mut files = Map::new();
    for name in names {
        let path = std::path::Path::new(&dir).join(&name);
        match std::fs::metadata(&path) {
            Ok(m) if m.len() > MAX_FILE => {
                files.insert(name, Value::String(format!("left out: {} bytes", m.len())));
                continue;
            }
            Ok(_) => {}
            Err(_) => continue,
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let value = match name.as_str() {
            n if n.ends_with(".json") => serde_json::from_str(&text).unwrap_or(Value::String(text)),
            "crumbs" => Value::String(text.lines().map(unnamed).collect::<Vec<_>>().join("\n")),
            _ => Value::String(text),
        };
        files.insert(name, value);
    }
    let text = |name: &str| files.get(name).and_then(Value::as_str).unwrap_or("");
    let mut lines = vec![];
    let running = text("running").trim();
    if !running.is_empty() {
        lines.push(format!("died in the foreground: {running}"));
    }
    for l in text("panic.txt").lines().take(3) {
        lines.push(format!("panic: {l}"));
    }
    if let Some(d) = files.get("diagnostic.json") {
        lines.extend(diagnostics(d));
    }
    if let Some(m) = files.get("metrics.json") {
        lines.extend(exits(m));
    }
    if lines.is_empty() {
        return None;
    }
    let crumbs: Vec<&str> = text("crumbs").lines().collect();
    for c in &crumbs[crumbs.len().saturating_sub(3)..] {
        lines.push(format!("crumb: {c}"));
    }
    let mut summary = String::from("buzz-vim iOS crash report\n");
    for l in &lines {
        summary.push_str(&format!("- {}\n", plain(l)));
    }
    summary.push_str("Full JSON attached.");
    // An `@name` (a DM tab's label, before builds logged a tab's kind),
    // posted as is, would mention them.
    Some(CrashReport {
        summary: summary.replace('@', "\u{FF20}"),
        json: serde_json::to_string_pretty(&Value::Object(files)).unwrap_or_default(),
    })
}

/// Post a report to `channel` straight over HTTP: upload the JSON, then
/// publish the message, and return its id once the relay has accepted it.
/// No `Client`, no sync: the app calls this at launch before it starts the
/// client, so a report gets out even when the startup is what kills it.
#[uniffi::export(async_runtime = "tokio")]
pub async fn post_crash_report(
    relay_url: String,
    secret: String,
    auth_tag: Option<String>,
    channel: String,
    report: CrashReport,
) -> Result<String, crate::BuzzError> {
    let (keys, auth) = crate::login(&secret, auth_tag.as_deref())?;
    let relay = Relay::new(&relay_url, keys, auth)?;
    let uuid = uuid::Uuid::parse_str(&channel)
        .map_err(|_| crate::BuzzError::Failed("bad channel id".into()))?;
    let file: crate::Attachment = relay
        .upload(report.json.into_bytes(), "application/json")
        .await?
        .into();
    let content = crate::with_links(&report.summary, std::slice::from_ref(&file));
    let media = [BlobDescriptor::from(&file).imeta_tag()];
    let builder = buzz_sdk::build_message(uuid, &content, None, &[], false, &media, &[])
        .map_err(|e| crate::BuzzError::Failed(e.to_string()))?;
    let ev = relay.sign(builder)?;
    relay.publish(&ev).await?;
    Ok(ev.id.to_hex())
}

/// One line per MetricKit crash or hang diagnostic: its kind and the
/// metadata that says why (exception type and signal, termination reason,
/// hang duration). CPU, disk-write and launch diagnostics aren't deaths.
fn diagnostics(payload: &Value) -> Vec<String> {
    const KINDS: [(&str, &str); 2] = [("crashDiagnostics", "crash"), ("hangDiagnostics", "hang")];
    const KEYS: [&str; 7] = [
        "exceptionType",
        "exceptionCode",
        "signal",
        "terminationReason",
        "hangDuration",
        "appBuildVersion",
        "osVersion",
    ];
    let mut out = vec![];
    for (key, kind) in KINDS {
        for d in payload[key].as_array().into_iter().flatten() {
            let meta = &d["diagnosticMetaData"];
            let parts: Vec<String> = KEYS
                .iter()
                .filter_map(|k| match &meta[k] {
                    Value::Null => None,
                    Value::String(s) => Some(format!("{k} {s}")),
                    v => Some(format!("{k} {v}")),
                })
                .collect();
            out.push(format!("{kind}: {}", parts.join(", ")));
        }
    }
    out
}

/// The day's abnormal foreground exits from a MetricKit metrics payload,
/// by kind, e.g. "foreground exits: MemoryResourceLimit 2". Normal exits
/// are left out, and so are background kills (routine, not crashes).
fn exits(payload: &Value) -> Vec<String> {
    let Some(counts) = payload["applicationExitMetrics"]["foregroundExitData"].as_object() else {
        return vec![];
    };
    let parts: Vec<String> = counts
        .iter()
        .filter(|(k, v)| !k.contains("Normal") && v.as_u64().unwrap_or(0) > 0)
        .map(|(k, v)| {
            let k = k
                .trim_start_matches("cumulative")
                .trim_end_matches("ExitCount");
            format!("{k} {v}")
        })
        .collect();
    match parts.is_empty() {
        true => vec![],
        false => vec![format!("foreground exits: {}", parts.join(", "))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A relay that takes an upload and an event: each request's first
    /// line and body go to the channel.
    async fn relay() -> (
        String,
        tokio::sync::mpsc::UnboundedReceiver<(String, String)>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let url = format!("{base}/media/abc.json");
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let mut buf = vec![];
                let mut chunk = [0u8; 8192];
                let (head, body) = loop {
                    let n = c.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let len: usize = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if body.len() >= len || n == 0 {
                            break (head.to_string(), body.to_string());
                        }
                    }
                };
                let line = head.lines().next().unwrap_or("").to_string();
                let answer = if line.starts_with("PUT") {
                    json!({"url": url, "sha256": "ab", "size": body.len(), "type": "application/json"})
                } else {
                    json!({"event_id": "x", "accepted": true, "message": ""})
                }
                .to_string();
                let _ = tx.send((line, body));
                let r = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = c.write_all(r.as_bytes()).await;
            }
        });
        (base, rx)
    }

    /// The launch path: a report goes out with no Client and no sync, as
    /// the summary with its JSON attached as a file.
    #[tokio::test]
    async fn a_report_posts_without_a_client() {
        let (base, mut rx) = relay().await;
        let keys = nostr::Keys::generate();
        let channel = "19701ec5-606d-46b9-a4e5-60605054c42a";
        let report = CrashReport {
            summary: "buzz-vim iOS crash report\n- died".into(),
            json: r#"{"crumbs": "x"}"#.into(),
        };
        let id = post_crash_report(
            base,
            keys.secret_key().to_secret_hex(),
            None,
            channel.into(),
            report,
        )
        .await
        .unwrap();
        let (up, body) = rx.recv().await.unwrap();
        assert!(up.starts_with("PUT /upload"), "{up}");
        assert_eq!(body, r#"{"crumbs": "x"}"#);
        let (post, body) = rx.recv().await.unwrap();
        assert!(post.starts_with("POST /events"), "{post}");
        let ev: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(ev["id"], id.as_str());
        let content = ev["content"].as_str().unwrap();
        assert!(
            content.starts_with("buzz-vim iOS crash report"),
            "{content}"
        );
        assert!(content.contains("\n[file](http://127.0.0.1"), "{content}");
        let tags = ev["tags"].as_array().unwrap();
        assert!(tags.iter().any(|t| t[0] == "h" && t[1] == channel));
        assert!(
            tags.iter()
                .any(|t| t[0] == "imeta" && t[2] == "m application/json")
        );
        // A bad key fails before anything is sent.
        let bad = CrashReport {
            summary: "s".into(),
            json: "{}".into(),
        };
        assert!(
            post_crash_report(
                "http://127.0.0.1:1".into(),
                "nope".into(),
                None,
                channel.into(),
                bad
            )
            .await
            .is_err()
        );
    }

    fn folder(files: &[(&str, &str)]) -> String {
        let dir = std::env::temp_dir().join(format!("bv-report-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn foreground_death_with_panic_and_crumbs() {
        let crumbs: Vec<String> = (0..5)
            .map(|i| format!("t{i} foot=120 avail=900 tab=ch:19701e tick"))
            .collect();
        let dir = folder(&[
            (
                "running",
                "build 46, iOS 27.0, iPhone17,1, foreground since T\n",
            ),
            ("panic.txt", "T thread main: boom at ffi/src/lib.rs:9\n"),
            ("crumbs", &crumbs.join("\n")),
        ]);
        let r = crash_report(dir.clone()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            r.summary,
            "buzz-vim iOS crash report\n\
             - died in the foreground: build 46, iOS 27.0, iPhone17,1, foreground since T\n\
             - panic: T thread main: boom at ffi/src/lib.rs:9\n\
             - crumb: t2 foot=120 avail=900 tab=ch:19701e tick\n\
             - crumb: t3 foot=120 avail=900 tab=ch:19701e tick\n\
             - crumb: t4 foot=120 avail=900 tab=ch:19701e tick\n\
             Full JSON attached."
        );
        let v: Value = serde_json::from_str(&r.json).unwrap();
        assert_eq!(v["panic.txt"], "T thread main: boom at ffi/src/lib.rs:9\n");
        assert!(v["crumbs"].as_str().unwrap().contains("t0 "));
    }

    /// An older build's crumbs name the tab (`@alice`, `#secret`): the
    /// report, summary and JSON, names neither, and mentions nobody.
    #[test]
    fn report_names_no_tab_and_skips_huge_files() {
        let big = "y".repeat(MAX_FILE as usize + 1);
        let dir = folder(&[
            ("running", "build 1, foreground since T"),
            (
                "crumbs",
                "t0 foot=900 avail=10 tab=@alice tick\n\
                 t1 foot=900 avail=10 tab=#secret plans › thread tab\n\
                 t2 foot=900 avail=10 tab=dm:3fa85f tick\n\
                 t3 safe start: last run died, tab dm:3fa85f and threads not restored",
            ),
            ("movie.mov", &big),
        ]);
        let r = crash_report(dir.clone()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        for name in ["alice", "secret"] {
            assert!(!r.summary.contains(name), "{}", r.summary);
            assert!(!r.json.contains(name), "{}", r.json);
        }
        assert!(!r.summary.contains('@'), "{}", r.summary);
        assert!(
            r.summary
                .contains("- crumb: t1 foot=900 avail=10 tab=(name hidden)\n"),
            "{}",
            r.summary
        );
        assert!(
            r.summary
                .contains("- crumb: t2 foot=900 avail=10 tab=dm:3fa85f tick\n"),
            "{}",
            r.summary
        );
        let v: Value = serde_json::from_str(&r.json).unwrap();
        assert_eq!(
            v["crumbs"].as_str().unwrap().lines().next(),
            Some("t0 foot=900 avail=10 tab=(name hidden)")
        );
        assert_eq!(v["movie.mov"], format!("left out: {} bytes", MAX_FILE + 1));
    }

    /// What a crumb or a panic says can't style the post or open a fence.
    #[test]
    fn summary_escapes_markdown() {
        let dir = folder(&[
            ("running", "build 1, foreground since T"),
            (
                "panic.txt",
                "T thread main: **x** [a](b) `c` <d> at e_f.rs:1\n",
            ),
            ("crumbs", "```\nt0 tab=ch:1 *tick*"),
        ]);
        let r = crash_report(dir.clone()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            r.summary.contains(
                "- panic: T thread main: \\*\\*x\\*\\* \\[a\\](b) \\`c\\` \\<d\\> at e\\_f.rs:1\n"
            ),
            "{}",
            r.summary
        );
        assert!(r.summary.contains("- crumb: \\`\\`\\`\n"), "{}", r.summary);
        assert!(
            r.summary.contains("- crumb: t0 tab=ch:1 \\*tick\\*\n"),
            "{}",
            r.summary
        );
        // Not a fence for the app's parser (ffi lib.rs `fences`).
        assert!(!r.summary.lines().any(|l| l.trim_start().starts_with("```")));
    }

    #[test]
    fn panic_text_keeps_code_and_hides_quotes() {
        assert_eq!(
            redact(
                r#"called `Result::unwrap()` on an `Err` value: Failed("no #secret for \"bob\"")"#
            ),
            r#"called `Result::unwrap()` on an `Err` value: Failed("22 chars")"#
        );
        assert_eq!(
            redact(
                "byte index 2 is not a char boundary; it is inside 'é' (bytes 1..3) of `héllo alice`"
            ),
            "byte index 2 is not a char boundary; it is inside 'é' (bytes 1..3) of `11 chars`"
        );
        assert_eq!(redact("unclosed `alice"), "unclosed `5 chars");
        assert_eq!(
            redact("index out of bounds: the len is 3 but the index is 5"),
            "index out of bounds: the len is 3 but the index is 5"
        );
    }

    #[test]
    fn metrickit_crash_diagnostic() {
        let d = json!({"crashDiagnostics": [{
            "callStackTree": {"callStacks": []},
            "diagnosticMetaData": {"exceptionType": 1, "signal": 11, "appBuildVersion": "46",
                                   "terminationReason": "Namespace SIGNAL, Code 11", "bundleIdentifier": "x"}
        }], "hangDiagnostics": [{"diagnosticMetaData": {"hangDuration": "3.1 sec"}}]});
        let dir = folder(&[("diagnostic.json", &d.to_string())]);
        let r = crash_report(dir.clone()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(r.summary.contains(
            "- crash: exceptionType 1, signal 11, terminationReason Namespace SIGNAL, Code 11, appBuildVersion 46\n"
        ), "{}", r.summary);
        assert!(
            r.summary.contains("- hang: hangDuration 3.1 sec\n"),
            "{}",
            r.summary
        );
        let v: Value = serde_json::from_str(&r.json).unwrap();
        assert_eq!(
            v["diagnostic.json"]["crashDiagnostics"][0]["diagnosticMetaData"]["signal"],
            11
        );
    }

    #[test]
    fn metrickit_non_death_diagnostics_post_nothing() {
        let d = json!({"cpuExceptionDiagnostics": [{"diagnosticMetaData": {"exceptionType": 1}}],
                       "diskWriteExceptionDiagnostics": [{"diagnosticMetaData": {}}],
                       "appLaunchDiagnostics": [{"diagnosticMetaData": {}}]});
        let dir = folder(&[("diagnostic.json", &d.to_string())]);
        let r = crash_report(dir.clone());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(r.is_none());
    }

    #[test]
    fn daily_metrics_post_only_with_abnormal_exits() {
        let m = |memory: u64| {
            json!({"applicationExitMetrics": {
                "foregroundExitData": {"cumulativeNormalAppExitCount": 4, "cumulativeMemoryResourceLimitExitCount": memory},
                "backgroundExitData": {"cumulativeNormalAppExitCount": 9, "cumulativeMemoryPressureExitCount": 3}
            }})
            .to_string()
        };
        let quiet = folder(&[("metrics.json", &m(0))]);
        assert!(crash_report(quiet.clone()).is_none());
        let bad = folder(&[("metrics.json", &m(2))]);
        let r = crash_report(bad.clone()).unwrap();
        std::fs::remove_dir_all(&quiet).unwrap();
        std::fs::remove_dir_all(&bad).unwrap();
        assert!(
            r.summary
                .contains("- foreground exits: MemoryResourceLimit 2\n"),
            "{}",
            r.summary
        );
        assert!(!r.summary.contains("background exits"), "{}", r.summary);
    }

    /// One test, not two: the hook is process-wide.
    #[test]
    fn panic_hook_appends_message_and_place_up_to_a_cap() {
        let path = std::env::temp_dir().join(format!("bv-panic-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        install_panic_hook(path.to_string_lossy().into_owned());
        let long = "x".repeat(1000);
        let r = std::panic::catch_unwind(|| panic!("boom {long}"));
        assert!(r.is_err());
        let _ = std::panic::catch_unwind(force_panic);
        let _ = std::panic::catch_unwind(|| panic!("no channel `#secret-plans`"));
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[0].contains(": boom xxx"), "{text}");
        assert!(lines[0].contains(" at ffi/src/crash.rs:"), "{text}");
        assert!(lines[0].len() < MAX_MESSAGE + 150, "{text}");
        assert!(lines[1].contains("forced panic"), "{text}");
        assert!(lines[2].contains(": no channel `13 chars` at "), "{text}");
        // A panic loop: the file stops near the cap, with the first ones.
        for i in 0..400 {
            let _ = std::panic::catch_unwind(|| panic!("loop {i} {long}"));
        }
        let _ = std::panic::take_hook();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(text.len() as u64 >= MAX_PANIC_FILE, "{}", text.len());
        assert!(text.len() as u64 <= MAX_PANIC_FILE + 500, "{}", text.len());
        assert!(text.starts_with(lines[0]), "{text}");
    }
}
