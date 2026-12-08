//! Crash self-reporting, the Rust half. The app calls `install_panic_hook`
//! at launch; a panic appends one line (time, thread, message, file:line) to
//! a file in the app container before unwinding, so the next launch can post
//! it. Release builds are stripped, so there is no backtrace to add.
//! `crash_report` turns a pending report folder (written by the app's
//! Crash.swift) into the message the app posts.

use std::io::Write;

use serde_json::{Map, Value};

/// Panic messages can quote the string being sliced; keep only the start.
const MAX_MESSAGE: usize = 300;
/// A report file bigger than this is left out (a file dropped into the
/// folder from the Files app), so reading a report can't use up memory.
const MAX_FILE: u64 = 1024 * 1024;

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
        let message: String = message.chars().take(MAX_MESSAGE).collect();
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
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = f.write_all(line.as_bytes());
        }
        previous(info);
    }));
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
        let value = match name.ends_with(".json") {
            true => serde_json::from_str(&text).unwrap_or(Value::String(text)),
            false => Value::String(text),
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
        summary.push_str(&format!("- {l}\n"));
    }
    summary.push_str("Full JSON attached.");
    // A DM tab's label is `@name`: posted as is, it would mention them.
    Some(CrashReport {
        summary: summary.replace('@', "\u{FF20}"),
        json: serde_json::to_string_pretty(&Value::Object(files)).unwrap_or_default(),
    })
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
            .map(|i| format!("t{i} foot=120 avail=900 tab=#a tick"))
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
             - crumb: t2 foot=120 avail=900 tab=#a tick\n\
             - crumb: t3 foot=120 avail=900 tab=#a tick\n\
             - crumb: t4 foot=120 avail=900 tab=#a tick\n\
             Full JSON attached."
        );
        let v: Value = serde_json::from_str(&r.json).unwrap();
        assert_eq!(v["panic.txt"], "T thread main: boom at ffi/src/lib.rs:9\n");
        assert!(v["crumbs"].as_str().unwrap().contains("t0 "));
    }

    #[test]
    fn report_mentions_nobody_and_skips_huge_files() {
        let big = "y".repeat(MAX_FILE as usize + 1);
        let dir = folder(&[
            ("running", "build 1, foreground since T"),
            ("crumbs", "t0 foot=900 avail=10 tab=@alice tick"),
            ("movie.mov", &big),
        ]);
        let r = crash_report(dir.clone()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!r.summary.contains('@'), "{}", r.summary);
        assert!(
            r.summary.contains("tab=\u{FF20}alice tick"),
            "{}",
            r.summary
        );
        let v: Value = serde_json::from_str(&r.json).unwrap();
        assert_eq!(v["movie.mov"], format!("left out: {} bytes", MAX_FILE + 1));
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

    #[test]
    fn panic_hook_appends_message_and_place() {
        let path = std::env::temp_dir().join(format!("bv-panic-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        install_panic_hook(path.to_string_lossy().into_owned());
        let long = "x".repeat(1000);
        let r = std::panic::catch_unwind(|| panic!("boom {long}"));
        assert!(r.is_err());
        let _ = std::panic::catch_unwind(force_panic);
        let _ = std::panic::take_hook();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].contains(": boom xxx"), "{text}");
        assert!(lines[0].contains(" at ffi/src/crash.rs:"), "{text}");
        assert!(lines[0].len() < MAX_MESSAGE + 150, "{text}");
        assert!(lines[1].contains("forced panic"), "{text}");
    }
}
