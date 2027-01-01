//! An ask put on ice: set aside with a reason until a day (the contract is
//! [`crate::control::TAG_ASK_ICE`]). Here, what lucian types ("waiting on
//! legal until Friday") and the day as words; the marks themselves are read
//! in `control.rs`. Both apps share it.

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, TimeZone};

/// How long an ask stays on ice when the reason names no day.
pub const DAYS: u64 = 7;
/// The local hour it comes back on a named day.
const HOUR: u32 = 9;

const WEEKDAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

/// An ask's ice: until when (unix seconds; 0 takes it off) and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ice {
    pub until: u64,
    pub reason: String,
}

impl Ice {
    /// "on ice until Fri Jan 8: waiting on legal", or "off ice".
    pub fn label(&self, now: u64) -> String {
        match self.until {
            0 => "off ice".into(),
            u => format!("on ice until {}: {}", day(u, now), self.reason),
        }
    }
}

/// What was typed, as the ice it makes: the reason, and the day a trailing
/// "until <weekday | tomorrow | date | N days>" names (at 9:00 local), else
/// 7 days from `now`. Words after "until" that are no day stay in the
/// reason. Err says what is wrong: no reason, or a day gone by.
pub fn parse(text: &str, now: u64) -> Result<Ice, String> {
    parse_in(&Local, text, now)
}

/// The day `at` falls on, for a row: "Fri Jan 8", with the year when it
/// isn't this one.
pub fn day(at: u64, now: u64) -> String {
    day_in(&Local, at, now)
}

fn time<Tz: TimeZone>(tz: &Tz, at: u64) -> Option<DateTime<Tz>> {
    tz.timestamp_opt(i64::try_from(at).ok()?, 0).single()
}

fn day_in<Tz: TimeZone>(tz: &Tz, at: u64, now: u64) -> String {
    let Some(d) = time(tz, at).map(|t| t.date_naive()) else {
        return "?".into();
    };
    let this_year = time(tz, now).is_some_and(|n| n.year() == d.year());
    d.format(if this_year {
        "%a %b %-d"
    } else {
        "%a %b %-d %Y"
    })
    .to_string()
}

fn parse_in<Tz: TimeZone>(tz: &Tz, text: &str, now: u64) -> Result<Ice, String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let cut = words.iter().rposition(|w| w.eq_ignore_ascii_case("until"));
    let named = match cut {
        Some(i) => until_in(tz, &words[i + 1..], now)?.map(|u| (&words[..i], u)),
        None => None,
    };
    let (reason, until) = named.unwrap_or((&words, now + DAYS * 86_400));
    let reason = reason.join(" ");
    let reason = reason.trim_end_matches([' ', ',', ';', ':', '-', '–', '—']);
    if reason.is_empty() {
        return Err("it needs a reason: who or what is it waiting on?".into());
    }
    Ok(Ice {
        until,
        reason: reason.into(),
    })
}

/// The time the words after "until" name; None when they name none.
fn until_in<Tz: TimeZone>(tz: &Tz, words: &[&str], now: u64) -> Result<Option<u64>, String> {
    let words = words.join(" ").to_lowercase().replace(',', " ");
    let words: Vec<&str> = words
        .trim_end_matches(['.', '!', '?', ';'])
        .split_whitespace()
        .collect();
    let Some(today) = time(tz, now).map(|t| t.date_naive()) else {
        return Ok(None);
    };
    let at = |d: NaiveDate| {
        let t = tz.from_local_datetime(&d.and_hms_opt(HOUR, 0, 0)?);
        u64::try_from(t.earliest()?.timestamp()).ok()
    };
    let ahead = |n: u64| {
        let d = today.checked_add_days(Days::new(n));
        d.and_then(at).map(Some).ok_or("that day is too far off")
    };
    match words[..] {
        ["tomorrow"] => return Ok(ahead(1)?),
        [n, "day" | "days"] => {
            return match n.parse() {
                Ok(0) => Err("0 days is now: give a later day".into()),
                Ok(n) => Ok(ahead(n)?),
                Err(_) => Ok(None),
            };
        }
        // The next such day: "until Friday" on a Friday is a week from now.
        [w] if w.len() >= 3 => {
            if let Some(i) = WEEKDAYS.iter().position(|d| d.starts_with(w)) {
                let from = today.weekday().num_days_from_monday() as usize;
                return Ok(ahead(((i + 6 - from) % 7 + 1) as u64)?);
            }
        }
        _ => {}
    }
    // "Jan 8", "January 8th", "8 Jan", each with a year or not; "2027-01-08".
    let words: Vec<&str> = words
        .iter()
        .map(|w| {
            let n = w.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            let ordinal = !n.is_empty() && matches!(&w[n.len()..], "st" | "nd" | "rd" | "th");
            match *w {
                "sept" => "sep",
                _ if ordinal => n,
                w => w,
            }
        })
        .collect();
    let s = words.join(" ");
    // chrono would read "March 2027" as March 20, year 27.
    let year = |w: &&str| w.len() == 4 && w.parse::<u32>().is_ok();
    let dated = words.len() == 1 || words.len() == 3 && words.last().is_some_and(year);
    let date = |s: &str| {
        ["%Y-%m-%d", "%B %d %Y", "%d %B %Y"]
            .iter()
            .find_map(|f| NaiveDate::parse_from_str(s, f).ok())
    };
    if let Some(d) = date(&s).filter(|_| dated) {
        return match at(d).filter(|t| *t > now) {
            Some(t) => Ok(Some(t)),
            None => Err(format!(
                "{} has gone by: give a later day",
                d.format("%b %-d %Y")
            )),
        };
    }
    if words.len() != 2 {
        return Ok(None);
    }
    // No year: the next one (8 years cover a Feb 29).
    Ok((0..=8).find_map(|y| at(date(&format!("{s} {}", today.year() + y))?).filter(|t| *t > now)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    /// New York in winter; the day must be local, not UTC.
    fn tz() -> FixedOffset {
        FixedOffset::west_opt(5 * 3600).unwrap()
    }

    /// Local wall time as unix seconds.
    fn at(s: &str) -> u64 {
        let t = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap();
        tz().from_local_datetime(&t).unwrap().timestamp() as u64
    }

    #[test]
    fn a_trailing_until_sets_the_day_and_leaves_the_reason() {
        // Friday night: already Saturday in UTC.
        let now = at("2027-01-01 20:30");
        for (words, want) in [
            ("tomorrow", "2027-01-02"),
            ("Friday", "2027-01-08"),
            ("fri", "2027-01-08"),
            ("saturday", "2027-01-02"),
            ("Thurs", "2027-01-07"),
            ("Monday.", "2027-01-04"),
            ("3 days", "2027-01-04"),
            ("1 day", "2027-01-02"),
            ("Jan 8", "2027-01-08"),
            ("January 8th", "2027-01-08"),
            ("8 jan", "2027-01-08"),
            ("Jan 8, 2028", "2028-01-08"),
            ("2027-01-08", "2027-01-08"),
            ("dec 31", "2027-12-31"),
            ("Sept 15", "2027-09-15"),
            // Its 9:00 has gone by: next year's. A leap day finds its year.
            ("Jan 1", "2028-01-01"),
            ("feb 29", "2028-02-29"),
        ] {
            let got = parse_in(&tz(), &format!(" waiting on  legal, UNTIL {words} "), now);
            let want = Ice {
                until: at(&format!("{want} 09:00")),
                reason: "waiting on legal".into(),
            };
            assert_eq!(got, Ok(want), "{words}");
        }
    }

    #[test]
    fn without_a_day_it_is_seven_days_and_until_stays_in_the_reason() {
        let now = at("2027-01-01 20:30");
        for s in [
            "AWS access",
            "can't move until legal replies",
            "wait until",
            "until may I say so",
            "until",
            "on hold until ma",
            "until Jan 32",
            "legal until March 2027",
            "legal until Jan 8 27",
        ] {
            let got = parse_in(&tz(), s, now).unwrap();
            assert_eq!((got.reason.as_str(), got.until), (s, now + 7 * 86_400));
        }
        // Only the last one is the day.
        let got = parse_in(&tz(), "blocked until legal replies until tuesday", now).unwrap();
        assert_eq!(got.reason, "blocked until legal replies");
        assert_eq!(got.until, at("2027-01-05 09:00"));
    }

    #[test]
    fn no_reason_or_a_day_gone_by_is_an_error() {
        let now = at("2027-01-01 20:30");
        for (s, want) in [
            ("", "needs a reason"),
            ("  ", "needs a reason"),
            ("until Friday", "needs a reason"),
            ("legal until 2026-12-31", "Dec 31 2026 has gone by"),
            ("legal until jan 1 2027", "Jan 1 2027 has gone by"),
            ("legal until 0 days", "0 days is now"),
            ("legal until 99999999999999 days", "too far off"),
        ] {
            let got = parse_in(&tz(), s, now).unwrap_err();
            assert!(got.contains(want), "{s:?}: {got}");
        }
    }

    #[test]
    fn a_day_names_its_year_only_when_it_is_another() {
        let now = at("2027-01-01 20:30");
        let day = |s: &str| day_in(&tz(), at(s), now);
        assert_eq!(day("2027-01-08 23:59"), "Fri Jan 8");
        assert_eq!(day("2028-01-08 09:00"), "Sat Jan 8 2028");
        assert_eq!(day_in(&tz(), u64::MAX, now), "?");
    }
}
