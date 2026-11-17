//! Crash self-reporting, the Rust half. The app calls `install_panic_hook`
//! at launch; a panic appends one line (time, thread, message, file:line) to
//! a file in the app container before unwinding, so the next launch can post
//! it. Release builds are stripped, so there is no backtrace to add.

use std::io::Write;

/// Panic messages can quote the string being sliced; keep only the start.
const MAX_MESSAGE: usize = 300;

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

#[cfg(test)]
mod tests {
    use super::*;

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
