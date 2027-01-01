//! The Control view (see `buzz_vim_core::control`): the #control channel's
//! daily ops notes and requests, as the terminal's Control tab shows them.
//! An overview (open requests with their vote buttons, a tile per topic,
//! the newest hooks note's gauges and seats), a topic's days, and a note.
//! Flat records with their labels already written, like the rest of the
//! door: Swift draws, the core decides.

use std::time::{Duration, Instant};

use buzz_vim_core::control::{self, Board, Gauge, Health, Note, Tone, Unit};
use buzz_vim_core::ice::{self, Ice};
use buzz_vim_core::model::THUMBS_UP;
use buzz_vim_core::reach::{self, Also, Kind, Reach};
use buzz_vim_core::relay::refused;
use nostr::{Event, EventId};
use serde_json::Value;

use crate::{BuzzError, Client, Engine, Msg, now};

/// A topic's state: no note yet (dim), ok, warn, page.
#[derive(uniffi::Enum, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ControlHealth {
    NoNote,
    Ok,
    Warn,
    Page,
}

impl From<Health> for ControlHealth {
    fn from(h: Health) -> Self {
        match h {
            Health::NoNote => ControlHealth::NoNote,
            Health::Ok => ControlHealth::Ok,
            Health::Warn => ControlHealth::Warn,
            Health::Page => ControlHealth::Page,
        }
    }
}

/// How a delta reads: plain, better than its baseline, a flag, a page.
/// A flag is never green.
#[derive(uniffi::Enum, Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeltaTone {
    Plain,
    Better,
    Flag,
    Page,
}

impl From<Tone> for DeltaTone {
    fn from(t: Tone) -> Self {
        match t {
            Tone::Plain => DeltaTone::Plain,
            Tone::Better => DeltaTone::Better,
            Tone::Flag => DeltaTone::Flag,
            Tone::Page => DeltaTone::Page,
        }
    }
}

#[derive(uniffi::Enum, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ControlUnit {
    Tokens,
    Pct,
    Count,
    /// A rate with no unit of its own: 2 significant digits.
    Ratio,
}

impl From<Unit> for ControlUnit {
    fn from(u: Unit) -> Self {
        match u {
            Unit::Tokens => ControlUnit::Tokens,
            Unit::Pct => ControlUnit::Pct,
            Unit::Count => ControlUnit::Count,
            Unit::Ratio => ControlUnit::Ratio,
        }
    }
}

impl From<ControlUnit> for Unit {
    fn from(u: ControlUnit) -> Self {
        match u {
            ControlUnit::Tokens => Unit::Tokens,
            ControlUnit::Pct => Unit::Pct,
            ControlUnit::Count => Unit::Count,
            ControlUnit::Ratio => Unit::Ratio,
        }
    }
}

/// A value in its unit as the terminal writes it (767k, 42%, 3), for chart
/// axes.
#[uniffi::export]
pub fn control_value_label(value: f64, unit: ControlUnit) -> String {
    control::value_label(value, unit.into())
}

/// One declared action on a request: its button.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlAction {
    /// What `control_vote` takes back.
    pub index: u32,
    pub name: String,
    /// The reaction the button sends.
    pub emoji: String,
    /// Votes that count (from approvers when the note names any).
    pub votes: u32,
    /// Whether you are among them.
    pub mine: bool,
    /// Why you can't vote this, None when you can.
    pub blocked: Option<String>,
}

/// A request: a note that declares actions.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlRequest {
    pub id: String,
    pub topic: String,
    /// An ask's channel by name ("#alerts"), from its details' `channel`
    /// (as the needs rows name it); None for any other request. The strip
    /// shows it in place of the topic.
    pub channel: Option<String>,
    pub day: String,
    pub source: String,
    /// What it asks: an ask's `what`, else the summary's first line.
    pub line: String,
    /// An ask's `do`, how to answer it, without `link` (a tap opens that);
    /// None for any other request.
    pub how: Option<String>,
    /// Where an ask came from ([`Note::source_link`]), so where an answer in
    /// words goes; None: a tap opens the note.
    pub link: Option<String>,
    /// "open", "closed", "superseded" (a newer note for its day and source
    /// replaced it; not votable), or "?" when it has none.
    pub status: String,
    pub outcome: Option<String>,
    pub actions: Vec<ControlAction>,
    /// What else a 👍 here does ("👍 also approves the big item: …"), or why
    /// it doesn't: plain text, over the buttons. A tap hands it back to
    /// `control_vote`.
    pub also: Option<String>,
    /// The approvers by name; empty means anyone may vote.
    pub approvers: Vec<String>,
    /// Why you can't put it on ice or take it off; None when you can
    /// ([`Client::control_ice`]).
    pub no_ice: Option<String>,
    pub at: u64,
    /// "2h", "3d".
    pub age: String,
}

/// One topic's tile on the overview.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlTile {
    pub topic: String,
    pub health: ControlHealth,
    /// ✓ ▲ ✗ ·, as in the terminal.
    pub glyph: String,
    /// The first line of the worst note on the newest day, or "no note".
    pub line: String,
    pub latest_day: Option<String>,
    pub sources: Vec<String>,
    /// What the sparkline draws ("cost / useful call", "held runs").
    pub metric: String,
    pub unit: ControlUnit,
    /// The sparkline's days, oldest first, ending today.
    pub days: Vec<String>,
    /// One value per day; None = no note that day.
    pub spark: Vec<Option<f64>>,
    /// The newest value, in its unit.
    pub latest: Option<String>,
    /// Requests still open in this topic.
    pub open: u32,
}

/// A hooks metric against its baseline (or a reset against its threshold).
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlGauge {
    pub title: String,
    pub value: f64,
    pub value_label: String,
    pub baseline: Option<f64>,
    pub baseline_label: Option<String>,
    /// "+25%", "+1pt"; None without a baseline.
    pub delta: Option<String>,
    pub tone: DeltaTone,
    pub unit: ControlUnit,
    /// The sample size, "n=12".
    pub aside: Option<String>,
    /// A reset against its threshold rather than a metric against its
    /// baseline: "vs" reads as a limit.
    pub threshold: bool,
    pub days: Vec<String>,
    pub spark: Vec<Option<f64>>,
}

/// A seat in the newest hooks note.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlSeat {
    pub name: String,
    pub health: ControlHealth,
}

/// The first screen.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlOverview {
    /// False until the first load answers.
    pub loaded: bool,
    pub error: Option<String>,
    /// Every open request, in [`Board::card_requests`]' order.
    pub requests: Vec<ControlRequest>,
    /// The asks on ice ([`Board::iced`]), the soonest back first: in no count.
    pub iced: Vec<ControlIced>,
    pub tiles: Vec<ControlTile>,
    /// The newest hooks note's id, its gauges, seats and "hooks 10-21 taskbot".
    pub hooks: Option<String>,
    pub hooks_label: String,
    pub gauges: Vec<ControlGauge>,
    pub seats: Vec<ControlSeat>,
}

/// An ask on ice.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlIced {
    pub request: ControlRequest,
    /// "until Fri Jan 8 · waiting on legal".
    pub line: String,
}

/// A row in a topic's list of days.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlDay {
    pub id: String,
    pub day: String,
    pub source: String,
    /// A request's status, else the details' status ("unreadable" when the
    /// details don't parse).
    pub status: Option<String>,
    pub health: ControlHealth,
    pub line: String,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlSeries {
    pub label: String,
    /// One per chart day; None = a gap.
    pub points: Vec<Option<f64>>,
    pub baseline: Option<f64>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlChart {
    pub title: String,
    pub unit: ControlUnit,
    pub series: Vec<ControlSeries>,
}

/// A hooks status for one day: "ok", "partial", "dead", None for a gap.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlStatusDay {
    pub day: String,
    pub status: Option<String>,
    pub health: ControlHealth,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlTable {
    pub title: String,
    pub head: Vec<String>,
    pub rows: Vec<ControlRow>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlRow {
    pub cells: Vec<String>,
    /// Highlighted: a dead seat (page), a flagged agent type (warn).
    pub hot: Option<ControlHealth>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlReaction {
    pub emoji: String,
    pub count: u32,
}

/// One note, everything the note page shows.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ControlNote {
    pub id: String,
    pub topic: String,
    pub day: Option<String>,
    pub source: Option<String>,
    pub schema: Option<String>,
    pub author: String,
    pub at: u64,
    /// Markdown.
    pub summary: String,
    pub health: ControlHealth,
    pub reactions: Vec<ControlReaction>,
    pub replies: u32,
    pub request: Option<ControlRequest>,
    /// hooks/1: each day's status, the gauges, the trend charts over
    /// `chart_days`, and the seats / agent types / ramp tables. flow/1:
    /// its three rate charts (drawn stacked) and its items table.
    pub strip: Vec<ControlStatusDay>,
    pub gauges: Vec<ControlGauge>,
    pub chart_days: Vec<String>,
    pub charts: Vec<ControlChart>,
    pub tables: Vec<ControlTable>,
    /// Any other schema: the details as pretty JSON, cut to what a code
    /// block in a message row may draw ([`crate::clip`]).
    pub details_json: Option<String>,
    /// `details_json` was cut: [`Client::control_details_full`] has all of
    /// it, for the "show all" view. Not carried here: a `control-details`
    /// fence of 300 lines of 1400 columns would be copied on every redraw
    /// of the note page (as [`crate::Message::shortened`]).
    pub details_shortened: bool,
    pub details_error: Option<String>,
    /// Files on the note, by name.
    pub files: Vec<String>,
    /// `buzz://` link: a well-formed ask's source thread
    /// ([`Note::source_link`]), else the note in its channel.
    pub link: String,
    /// What opening `link` does, for its button: "open thread" or
    /// "open in #control".
    pub link_label: String,
}

fn glyph(h: Health) -> &'static str {
    match h {
        Health::Ok => "✓",
        Health::Warn => "▲",
        Health::Page => "✗",
        Health::NoNote => "·",
    }
}

/// "2h", "3d": how long before `now` `at` was.
fn age(at: u64, now: u64) -> String {
    match now.saturating_sub(at) {
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// The day the overview's sparklines end on, as the terminal's.
fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

fn seat_health(s: Option<&str>) -> Health {
    match s {
        Some("ok") => Health::Ok,
        Some("dead") => Health::Page,
        _ => Health::NoNote,
    }
}

fn status_health(s: Option<&str>) -> ControlHealth {
    match s {
        Some("ok") => ControlHealth::Ok,
        Some("dead") => ControlHealth::Page,
        None => ControlHealth::NoNote,
        Some(_) => ControlHealth::Warn,
    }
}

fn num(v: &Value) -> String {
    match v.as_f64() {
        Some(x) if x.fract() == 0.0 && x.abs() < 1e4 => format!("{x:.0}"),
        Some(x) if x.abs() < 1e4 => format!("{x:.1}"),
        Some(x) => control::short_tokens(x),
        None => "-".into(),
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "-".into(),
        other => other.to_string(),
    }
}

pub(crate) fn request(
    board: &Board,
    n: &Note,
    me: &str,
    name: &dyn Fn(&str) -> String,
    label: &dyn Fn(&str) -> String,
    now: u64,
) -> ControlRequest {
    let st = board.status(n);
    let link = n.source_link();
    // The 👍 on the merge card the row is about: a button after its own.
    let i = n.actions.len();
    let merge = board.also(n, i).map(|_| ControlAction {
        index: i as u32,
        name: reach::MERGE.into(),
        emoji: THUMBS_UP.into(),
        votes: 0,
        mine: false,
        blocked: board.can_vote(n, i, me).err(),
    });
    // An ask's own words; None for any other request.
    let ask = |k: &str| n.ask_level().and(n.details.as_ref().ok()?[k].as_str());
    ControlRequest {
        id: n.id.clone(),
        topic: n.topic.clone(),
        channel: n.ask_channel().map(label),
        day: n.day.clone().unwrap_or_else(|| "?".into()),
        source: n.source.clone().unwrap_or_else(|| "?".into()),
        line: ask("what").map_or_else(|| control::one_liner(&n.summary), |w| w.trim().into()),
        // "Answer taskbot in #fixes: <link>" loses the link and its colon.
        how: ask("do")
            .map(|d| {
                let d = d.trim();
                link.and_then(|l| d.strip_suffix(l))
                    .map_or(d, |d| d.trim_end().trim_end_matches(':'))
            })
            .filter(|d| !d.is_empty())
            .map(str::to_string),
        link: link.map(str::to_string),
        status: st.status.unwrap_or_else(|| "?".into()),
        outcome: st.outcome,
        actions: board
            .votes(n)
            .into_iter()
            .enumerate()
            .map(|(i, t)| ControlAction {
                index: i as u32,
                name: t.action.name.clone(),
                emoji: t.action.emoji.clone(),
                votes: t.voters.len() as u32,
                mine: t.voters.iter().any(|v| v == me),
                blocked: board.can_vote(n, i, me).err(),
            })
            .chain(merge)
            .collect(),
        also: board.reach_line(n),
        approvers: n.approvers.iter().map(|p| name(p)).collect(),
        no_ice: board.can_ice(n, me).err(),
        at: n.created_at,
        age: age(n.created_at, now),
    }
}

fn gauge(g: Gauge, days: &[String]) -> ControlGauge {
    let threshold = g.title.ends_with(" reset");
    ControlGauge {
        value_label: control::value_label(g.value, g.unit),
        baseline_label: g.baseline.map(|b| control::value_label(b, g.unit)),
        delta: g
            .baseline
            .map(|b| control::delta_label(g.value, b, g.unit))
            .filter(|d| !d.is_empty()),
        tone: g.tone.into(),
        unit: g.unit.into(),
        title: g.title,
        value: g.value,
        baseline: g.baseline,
        aside: g.aside,
        threshold,
        days: days.to_vec(),
        spark: g.spark,
    }
}

fn gauges(board: &Board, n: &Note) -> Vec<ControlGauge> {
    let days = control::days_ending(n.day.as_deref().unwrap_or(""), control::SPARK_DAYS);
    control::hooks_gauges(board, n)
        .into_iter()
        .map(|g| gauge(g, &days))
        .collect()
}

pub(crate) fn overview(
    board: &Board,
    me: &str,
    name: &dyn Fn(&str) -> String,
    label: &dyn Fn(&str) -> String,
    today: &str,
    now: u64,
) -> ControlOverview {
    let days = control::days_ending(today, control::SPARK_DAYS);
    let hooks = board.newest_hooks();
    let seats = hooks
        .and_then(|n| n.details.as_ref().ok())
        .and_then(|d| d["seats"].as_array())
        .into_iter()
        .flatten()
        .map(|s| ControlSeat {
            name: text(&s["seat"]),
            health: seat_health(s["status"].as_str()).into(),
        })
        .collect();
    ControlOverview {
        loaded: board.loaded,
        error: board.error.clone(),
        requests: board
            .card_requests(now)
            .into_iter()
            .map(|n| request(board, n, me, name, label, now))
            .collect(),
        iced: board
            .iced(now)
            .into_iter()
            .map(|(n, i)| ControlIced {
                request: request(board, n, me, name, label, now),
                line: format!("until {} · {}", ice::day(i.until, now), i.reason),
            })
            .collect(),
        tiles: board
            .tiles(today)
            .into_iter()
            .map(|t| ControlTile {
                glyph: glyph(t.health).into(),
                health: t.health.into(),
                latest: t
                    .spark
                    .iter()
                    .rev()
                    .find_map(|v| *v)
                    .map(|v| control::value_label(v, t.metric.unit)),
                metric: t.metric.label.into(),
                unit: t.metric.unit.into(),
                days: days.clone(),
                spark: t.spark,
                topic: t.topic,
                line: t.line,
                latest_day: t.latest_day,
                sources: t.sources,
                open: t.open as u32,
            })
            .collect(),
        hooks: hooks.map(|n| n.id.clone()),
        hooks_label: hooks
            .map(|n| {
                format!(
                    "hooks {} {}",
                    n.day.as_deref().and_then(|d| d.get(5..)).unwrap_or("?"),
                    n.source.as_deref().unwrap_or("?")
                )
            })
            .unwrap_or_default(),
        gauges: hooks.map(|n| gauges(board, n)).unwrap_or_default(),
        seats,
    }
}

/// What a row's status says: a request's status, else the details'.
fn note_status(board: &Board, n: &Note) -> Option<String> {
    if n.is_request() {
        return board.status(n).status;
    }
    match &n.details {
        Err(_) => Some("unreadable".into()),
        Ok(d) => d["status"].as_str().map(str::to_string),
    }
}

pub(crate) fn days(board: &Board, topic: &str) -> Vec<ControlDay> {
    board
        .days(topic)
        .into_iter()
        .map(|n| ControlDay {
            id: n.id.clone(),
            day: n.day.clone().unwrap_or_default(),
            source: n.source.clone().unwrap_or_default(),
            status: note_status(board, n),
            health: control::note_health(board, n).into(),
            line: control::one_liner(&n.summary),
        })
        .collect()
}

fn table(title: &str, head: &[&str], rows: Vec<ControlRow>) -> ControlTable {
    ControlTable {
        title: title.into(),
        head: head.iter().map(|s| s.to_string()).collect(),
        rows,
    }
}

/// The hooks/1 tables, as the terminal's note page has them.
fn hooks_tables(d: &Value) -> Vec<ControlTable> {
    let rows = |k: &str| d[k].as_array().cloned().unwrap_or_default();
    let seats = rows("seats")
        .iter()
        .map(|s| {
            let st = text(&s["status"]);
            ControlRow {
                hot: (st == "dead").then_some(ControlHealth::Page),
                cells: vec![
                    text(&s["seat"]),
                    num(&s["sessions"]),
                    num(&s["first_edits"]),
                    num(&s["ramp_lines"]),
                    format!("{} / {}", num(&s["mains"]), num(&s["standups"])),
                    num(&s["pre_hooks"]),
                    st,
                    text(&s["problem"]),
                ],
            }
        })
        .collect();
    let types = rows("agent_types")
        .iter()
        .map(|a| {
            let flagged = a["flagged"].as_bool() == Some(true);
            let delta = a["delta_pct"]
                .as_f64()
                .map(|x| format!("{x:+.0}%"))
                .unwrap_or_else(|| "-".into());
            ControlRow {
                hot: flagged.then_some(ControlHealth::Warn),
                cells: vec![
                    text(&a["agent_type"]),
                    text(&a["repo"]),
                    num(&a["n"]),
                    num(&a["recommended"]),
                    text(&a["threshold_label"]),
                    if flagged {
                        format!("{delta} ⚑")
                    } else {
                        delta
                    },
                ],
            }
        })
        .collect();
    let repos = rows("ramp_by_repo")
        .iter()
        .map(|r| ControlRow {
            hot: None,
            cells: vec![
                text(&r["repo"]),
                num(&r["running_n"]),
                num(&r["running_ramp_median_tokens"]),
                num(&r["running_calls_median"]),
                format!(
                    "{} / {}",
                    num(&r["ideating_n"]),
                    num(&r["ideating_ramp_median_tokens"])
                ),
                format!(
                    "{} / {}",
                    num(&r["quick_n"]),
                    num(&r["quick_ramp_median_tokens"])
                ),
            ],
        })
        .collect();
    vec![
        table(
            "seats",
            &[
                "seat",
                "sessions",
                "first edits",
                "ramp lines",
                "mains / stand-ups",
                "pre-hooks",
                "hooks",
                "problem",
            ],
            seats,
        ),
        table(
            "agent types (⚑ = reset more than 20% off the threshold)",
            &[
                "agent type",
                "repo",
                "n",
                "recommended",
                "threshold",
                "delta",
            ],
            types,
        ),
        table(
            "ramp by repo (context at first edit)",
            &[
                "repo",
                "running n",
                "ramp",
                "calls",
                "ideating n / ramp",
                "quick n / ramp",
            ],
            repos,
        ),
    ]
    .into_iter()
    .filter(|t| !t.rows.is_empty())
    .collect()
}

/// The flow/1 items table, as the terminal's note page has it.
fn flow_tables(d: &Value) -> Vec<ControlTable> {
    let rows: Vec<ControlRow> = control::flow_items(d)
        .into_iter()
        .map(|i| ControlRow {
            hot: None,
            cells: vec![
                i.text,
                i.size,
                i.value,
                i.tokens,
                i.value_per_size,
                i.size_per_mtok,
            ],
        })
        .collect();
    let (head, cells): (Vec<&str>, Vec<String>) = control::flow_totals(d).into_iter().unzip();
    vec![
        table(
            "items, newest first (value: the bet in brackets when it differs)",
            &["item", "size", "value", "tokens", "value/size", "size/Mtok"],
            rows,
        ),
        table("totals", &head, vec![ControlRow { hot: None, cells }]),
    ]
    .into_iter()
    .filter(|t| !t.rows.is_empty())
    .collect()
}

/// A note's details as pretty JSON, for any schema the page doesn't draw
/// itself (hooks/1 and flow/1 have their charts and tables).
fn details_pretty(n: &Note) -> Option<String> {
    let drawn = matches!(n.schema.as_deref(), Some("hooks/1" | "flow/1"));
    match &n.details {
        Ok(d) if !drawn => serde_json::to_string_pretty(d).ok(),
        _ => None,
    }
}

pub(crate) fn note(
    board: &Board,
    n: &Note,
    me: &str,
    name: &dyn Fn(&str) -> String,
    label: &dyn Fn(&str) -> String,
    now: u64,
) -> ControlNote {
    let hooks = n.schema.as_deref() == Some("hooks/1") && n.details.is_ok();
    let flow = n.schema.as_deref() == Some("flow/1") && n.details.is_ok();
    let source = n.source.clone().unwrap_or_default();
    let (chart_days, charts) = if hooks {
        control::hooks_charts(board, &source, n)
    } else if flow {
        control::flow_charts(board, &source, n)
    } else {
        (vec![], vec![])
    };
    let (details_json, details_shortened) =
        match details_pretty(n).map(|j| crate::clip_code(&j, crate::MESSAGE_CHARS)) {
            Some((shown, cut)) => (Some(shown), cut),
            None => (None, false),
        };
    ControlNote {
        id: n.id.clone(),
        topic: n.topic.clone(),
        day: n.day.clone(),
        source: n.source.clone(),
        schema: n.schema.clone(),
        author: name(&n.author),
        at: n.created_at,
        summary: n.summary.clone(),
        health: control::note_health(board, n).into(),
        reactions: board
            .reaction_counts(n)
            .into_iter()
            .map(|(emoji, c)| ControlReaction {
                emoji,
                count: c as u32,
            })
            .collect(),
        replies: board.reply_count(n) as u32,
        request: n
            .is_request()
            .then(|| request(board, n, me, name, label, now)),
        strip: if hooks {
            control::hooks_status_strip(board, &source, n)
                .into_iter()
                .map(|(day, status)| ControlStatusDay {
                    health: status_health(status.as_deref()),
                    day,
                    status,
                })
                .collect()
        } else {
            vec![]
        },
        gauges: if hooks { gauges(board, n) } else { vec![] },
        chart_days,
        charts: charts
            .into_iter()
            .map(|c| ControlChart {
                title: c.title,
                unit: c.unit.into(),
                series: c
                    .series
                    .into_iter()
                    .map(|s| ControlSeries {
                        label: s.label,
                        points: s.points,
                        baseline: s.baseline,
                    })
                    .collect(),
            })
            .collect(),
        tables: match &n.details {
            Ok(d) if hooks => hooks_tables(d),
            Ok(d) if flow => flow_tables(d),
            _ => vec![],
        },
        details_json,
        details_shortened,
        details_error: n.details.as_ref().err().cloned(),
        files: n
            .media
            .iter()
            .map(|m| {
                m.name
                    .clone()
                    .unwrap_or_else(|| m.url.rsplit('/').next().unwrap_or("file").to_string())
            })
            .collect(),
        link: n.source_link().map_or_else(
            || format!("buzz://message?channel={}&id={}", board.channel, n.id),
            str::to_string,
        ),
        link_label: if n.source_link().is_some() {
            "open thread"
        } else {
            "open in #control"
        }
        .into(),
    }
}

/// No vote for this long after a vote or a move of the vote buttons.
const VOTE_HOLD: Duration = Duration::from_secs(1);

/// Keeps a tap off the wrong request: a vote closes an ask, so its row goes
/// and the next one's buttons slide under the thumb.
#[derive(Default)]
pub(crate) struct VoteHold {
    /// What places the strip's buttons, as last drawn: the loading and error
    /// lines above it, and the rows, those on ice after the others.
    above: (bool, Option<String>),
    rows: Vec<HeldRow>,
    until: Option<Instant>,
}

/// A row's id, its buttons' vote counts, its line over them, and its ice.
type HeldRow = (String, Vec<u32>, Option<String>, Option<String>);

/// A vote or an ice mark the relay gave no answer to.
pub(crate) struct UnsureVote {
    event: Event,
    label: String,
    why: String,
}

fn voted(label: &str, ev: &Event) -> String {
    match is_ice(ev) {
        true => label.into(),
        false => format!("voted {} {label}", ev.content),
    }
}

fn not_voted(label: &str, ev: &Event, why: &str) -> String {
    let what = if is_ice(ev) { "" } else { "vote " };
    format!("{what}not sent ({label}): {why}")
}

/// An ice mark is a reply; a vote is a reaction.
fn is_ice(ev: &Event) -> bool {
    ev.kind.as_u16() == 9
}

impl Engine {
    /// The first screen, as the phone draws it at `at`: when its buttons
    /// moved, votes wait ([`VoteHold`]).
    fn control_screen(&mut self, at: Instant) -> ControlOverview {
        let o = overview(
            &self.control,
            &self.me(),
            &|p| self.store.name_of(p),
            &|c| self.store.label(c),
            &today(),
            now(),
        );
        let row = |r: &ControlRequest, ice| {
            let votes = r.actions.iter().map(|a| a.votes).collect();
            (r.id.clone(), votes, r.also.clone(), ice)
        };
        let iced = o.iced.iter();
        let rows: Vec<HeldRow> = (o.requests.iter().map(|r| row(r, None)))
            .chain(iced.map(|i| row(&i.request, Some(i.line.clone()))))
            .collect();
        let above = (o.loaded, o.error.clone());
        if (&above, &rows) != (&self.vote_hold.above, &self.vote_hold.rows) {
            self.vote_hold = VoteHold {
                above,
                rows,
                until: Some(at + VOTE_HOLD),
            };
        }
        o
    }

    fn open_request_count(&self) -> Option<u32> {
        (self.conn == crate::Conn::Online && self.control_fresh)
            .then(|| self.control.card_requests(now()).len() as u32)
    }

    /// The control channel's history and its live tail.
    pub(crate) fn load_control(&mut self) {
        self.control_open = true;
        self.control_fresh = false;
        // Reactions stay followed while the read runs, or if it fails.
        self.control_tail(&self.control.reaction_targets());
        if self.control_loading {
            self.control_again = true;
            return;
        }
        self.control_loading = true;
        let channel = self.control.channel.clone();
        let r = self.relay.clone();
        let at = now();
        self.spawn(async move {
            let ch = channel.clone();
            // Its own task: a panic still ends the load (`control_loading`).
            let result = crate::RT
                .spawn(async move { control::fetch(&r, &ch, at).await })
                .await
                .unwrap_or_else(|e| Err(e.into()));
            Msg::Control { channel, result }
        });
    }

    fn control_tail(&self, notes: &[String]) {
        self.sub(
            "control",
            control::tail_filters(&self.control.channel, notes),
        );
    }

    /// The history answered: fold it into the board we have, so live
    /// events and votes that landed while it loaded are kept.
    pub(crate) fn on_control(
        &mut self,
        channel: String,
        result: anyhow::Result<(Vec<Event>, Vec<String>)>,
    ) {
        if channel != self.control.channel {
            return;
        }
        self.control_loading = false;
        self.control_fresh = result.is_ok();
        // Whether this read began after the last vote in doubt (which asks
        // for another when one is running).
        let settles = !self.control_again;
        match result {
            Ok((evs, _)) => {
                if settles {
                    self.settle_votes(&evs);
                }
                let mut want = vec![];
                for ev in &evs {
                    if self.control.apply(ev) {
                        want.push(ev.pubkey.to_hex());
                    }
                }
                for id in self.control.note_ids() {
                    if let Some(n) = self.control.note(&id) {
                        want.extend(n.approvers.iter().cloned());
                    }
                }
                self.control.loaded = true;
                self.control.error = None;
                self.control_tail(&self.control.reaction_targets());
                self.read_reach(true);
                self.want_profiles(want);
            }
            Err(e) => {
                if settles && let Some(v) = self.votes_unsure.last() {
                    let what = if is_ice(&v.event) { "" } else { "your vote " };
                    self.notices.push(format!(
                        "can't tell if {what}{} was sent: {}",
                        v.label, v.why
                    ));
                }
                self.control.loaded = true;
                self.control.error = Some(e.to_string());
            }
        }
        if std::mem::take(&mut self.control_again) {
            self.load_control();
        }
    }

    /// A live event on the control tail.
    pub(crate) fn on_control_live(&mut self, ev: &Event) {
        if let Some(i) = self.votes_unsure.iter().position(|v| v.event.id == ev.id) {
            let v = self.votes_unsure.remove(i);
            self.notices.push(voted(&v.label, ev));
        }
        if !self.control.apply(ev) {
            return;
        }
        if control::follows_reactions(ev) {
            // A new note or ask ping: follow its reactions too.
            self.control_tail(&self.control.reaction_targets());
            self.read_reach(false);
        }
        self.want_profiles([ev.pubkey.to_hex()]);
    }

    /// What else the open asks' 👍 reach (`every`: also those read before).
    fn read_reach(&self, every: bool) {
        let asks = self.control.reaching(every);
        if asks.is_empty() {
            return;
        }
        let (r, trust) = (self.relay.clone(), self.checklists.trust.clone());
        self.spawn(async move { Msg::Reach(reach::read(&r, &asks, &trust, now()).await) });
    }

    /// Within a second of a vote, an ice mark or a move of the buttons.
    fn held(&self, at: Instant) -> Result<(), BuzzError> {
        if self.vote_hold.until.is_some_and(|t| at < t) {
            return Err(BuzzError::Failed(
                "tap ignored: too soon after a vote or a change".into(),
            ));
        }
        Ok(())
    }

    /// `shown`: the row's [`ControlRequest::also`] as it was on screen. The
    /// tap sends what that says, or nothing.
    pub(crate) fn vote(
        &mut self,
        note: &str,
        action: u32,
        shown: Option<&str>,
        at: Instant,
    ) -> Result<(), BuzzError> {
        let me = self.me();
        let n = self
            .control
            .note(note)
            .ok_or_else(|| BuzzError::Failed("that note isn't loaded".into()))?;
        let i = action as usize;
        self.control
            .can_vote(n, i, &me)
            .map_err(BuzzError::Failed)?;
        self.held(at)?;
        if self.control.reach_line(n).as_deref() != shown {
            return Err(BuzzError::Failed(
                "tap ignored: what it approves changed, look again".into(),
            ));
        }
        let also = self.control.also(n, i).map(|a| (n.clone(), a.clone()));
        if let Some((n, a)) = also.clone().filter(|(_, a)| a.kind == Kind::MergeCard) {
            self.approve(n, a);
            self.vote_hold.until = Some(at + VOTE_HOLD);
            return Ok(());
        }
        let emoji = n.actions[i].emoji.clone();
        let label = self.control.vote_label(n, i);
        let id = EventId::from_hex(note).map_err(|e| BuzzError::Failed(e.to_string()))?;
        let ev = buzz_sdk::build_reaction(id, &emoji)
            .map_err(anyhow::Error::from)
            .and_then(|b| self.relay.sign(b))?;
        // Counted at once, so a second tap is refused (one vote per
        // request) and the buttons dim; taken back if the relay refuses
        // or turns out not to have it ([`Engine::on_voted`]).
        self.control.apply(&ev);
        self.vote_hold.until = Some(at + VOTE_HOLD);
        if let Some((n, a)) = &also {
            let sending = Reach::Sending(a.clone());
            self.control.reach.insert(n.id.clone(), sending);
        }
        self.send_vote(ev, label, also);
        Ok(())
    }

    /// The 👍 on the merge card an ask is about; the ask stays as it is.
    fn approve(&mut self, ask: Note, also: Also) {
        let sending = Reach::Sending(also.clone());
        self.control.reach.insert(ask.id.clone(), sending);
        let (r, trust) = (self.relay.clone(), self.checklists.trust.clone());
        self.spawn(async move {
            let (reach, said) = reach::approve(&r, &ask, &also, &trust, now()).await;
            Msg::Approved {
                ask: ask.id,
                reach,
                said,
            }
        });
    }

    /// Take an ask off ice, unless the tap came too soon ([`VoteHold`]).
    fn unice(&mut self, note: &str, at: Instant) -> Result<String, BuzzError> {
        self.held(at)?;
        let off = Ice {
            until: 0,
            reason: String::new(),
        };
        let said = self.ice(note, &off)?;
        self.vote_hold.until = Some(at + VOTE_HOLD);
        Ok(said)
    }

    /// Put an ask on ice or take it off (`ice.until` 0). On the board at
    /// once, as a vote. What it did, in words.
    pub(crate) fn ice(&mut self, note: &str, ice: &Ice) -> Result<String, BuzzError> {
        let at = now();
        let b = self
            .control
            .ice_reply(note, ice, &self.me(), at)
            .map_err(BuzzError::Failed)?;
        let ev = self.relay.sign(b)?;
        self.control.apply(&ev);
        let label = ice.label(at);
        self.send_vote(ev, label.clone(), None);
        Ok(label)
    }

    /// Publish a vote or an ice mark, and the 👍 on the big item the vote
    /// also approves; [`Engine::on_voted`] gets the answer.
    fn send_vote(&self, ev: Event, label: String, also: Option<(Note, Also)>) {
        let (r, trust) = (self.relay.clone(), self.checklists.trust.clone());
        self.spawn(async move {
            let (result, label, reach) = reach::vote(&r, &ev, label, also, &trust, now()).await;
            Msg::Voted {
                event: Box::new(ev),
                label,
                result,
                reach,
            }
        });
    }

    pub(crate) fn on_voted(&mut self, ev: &Event, label: String, result: anyhow::Result<()>) {
        match result {
            Ok(()) => {
                self.control.apply(ev);
                self.notices.push(voted(&label, ev));
            }
            Err(e) if refused(&e) => {
                self.control.forget(ev);
                self.notices.push(not_voted(&label, ev, &e.to_string()))
            }
            // No answer: the relay may have it. It stays counted until
            // #control, read again, says.
            Err(e) => {
                self.votes_unsure.push(UnsureVote {
                    event: ev.clone(),
                    label,
                    why: e.to_string(),
                });
                self.load_control();
            }
        }
    }

    /// What the relay has decides the votes in doubt. Before `evs` are
    /// folded in: they bring back the ones it stored.
    fn settle_votes(&mut self, evs: &[Event]) {
        for v in std::mem::take(&mut self.votes_unsure) {
            self.control.forget(&v.event);
            self.notices.push(if control::has_sent(evs, &v.event) {
                voted(&v.label, &v.event)
            } else {
                not_voted(&v.label, &v.event, &v.why)
            });
        }
    }
}

#[uniffi::export]
impl Client {
    /// The Control page is on screen: read the channel (again) and follow
    /// it live. The first call loads; later ones reload.
    pub fn open_control(&self) {
        self.engine.lock().unwrap().load_control();
    }

    pub fn control_overview(&self) -> ControlOverview {
        self.engine.lock().unwrap().control_screen(Instant::now())
    }

    /// How many open requests there are (OPEN REQUESTS), for the icon's
    /// badge; None while offline or still reading #control, when ask-push's
    /// pushed count is the one to show.
    pub fn open_request_count(&self) -> Option<u32> {
        self.engine.lock().unwrap().open_request_count()
    }

    /// Another Control page came up, its buttons where others were: votes
    /// wait a second ([`VoteHold`]).
    pub fn hold_votes(&self) {
        self.engine.lock().unwrap().vote_hold.until = Some(Instant::now() + VOTE_HOLD);
    }

    /// A topic's notes, newest day first, then by source.
    pub fn control_days(&self, topic: String) -> Vec<ControlDay> {
        days(&self.engine.lock().unwrap().control, &topic)
    }

    /// A note, or None when it isn't (or is no longer) loaded.
    pub fn control_note(&self, id: String) -> Option<ControlNote> {
        let e = self.engine.lock().unwrap();
        let me = e.me();
        let n = e.control.note(&id)?;
        Some(note(
            &e.control,
            n,
            &me,
            &|p| e.store.name_of(p),
            &|c| e.store.label(c),
            now(),
        ))
    }

    /// A note's whole details JSON ([`ControlNote::details_shortened`]),
    /// for the "show all" view: fetched on the tap, not on every redraw.
    pub fn control_details_full(&self, id: String) -> Option<String> {
        details_pretty(self.engine.lock().unwrap().control.note(&id)?)
    }

    /// Vote for a request's action: its declared emoji as a reaction. Errs
    /// at once when you can't (closed, not an approver, voted already, or
    /// within a second of a vote or a move of the buttons, or the row no
    /// longer says what it did: `also`, [`ControlRequest::also`] as shown);
    /// how the send went comes as a notice.
    pub fn control_vote(
        &self,
        note: String,
        action: u32,
        also: Option<String>,
    ) -> Result<(), BuzzError> {
        let mut e = self.engine.lock().unwrap();
        e.vote(&note, action, also.as_deref(), Instant::now())
    }

    /// Put an ask on ice, for the reason typed ("waiting on legal until
    /// Friday"; no day: 7 days). Returns what it did, in words; errs at once
    /// without a reason, or when you can't. How the send went comes as a
    /// notice, as a vote's.
    pub fn control_ice(&self, note: String, text: String) -> Result<String, BuzzError> {
        let ice = ice::parse(&text, now()).map_err(BuzzError::Failed)?;
        self.engine.lock().unwrap().ice(&note, &ice)
    }

    /// Take an ask off ice. Errs within a second of a vote, of the last one
    /// taken off or of a move of the buttons.
    pub fn control_unice(&self, note: String) -> Result<String, BuzzError> {
        let mut e = self.engine.lock().unwrap();
        e.unice(&note, Instant::now())
    }

    /// The ice sheet's line while `text` is typed: when the ask comes back,
    /// or what is missing.
    pub fn control_ice_hint(&self, text: String) -> String {
        let at = now();
        match ice::parse(&text, at) {
            Ok(i) => format!("comes back {}", ice::day(i.until, at)),
            Err(_) if text.trim().is_empty() => {
                format!(
                    "comes back in {} days, or end with \"until Friday\"",
                    ice::DAYS
                )
            }
            Err(why) => why,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Channel ids by name in tests: "#" and the id.
    fn chan(c: &str) -> String {
        format!("#{c}")
    }

    /// The note page carries only the cut block and a flag; the whole
    /// details come from `control_details_full`'s lookup, on the tap.
    #[test]
    fn a_cut_note_carries_a_flag_and_the_whole_json_is_fetched() {
        let bot = Keys::generate();
        let mut b = Board::new(CH);
        let rows: Vec<Value> = (0..300)
            .map(|i| json!({ "i": i, "k": "x".repeat(1400) }))
            .collect();
        let d = Value::Array(rows);
        let e = note_ev(&bot, "big", "big/1", TODAY, "taskbot", NOW - 10, &d, &[]);
        b.apply(&e);
        b.loaded = true;
        let n = b.note(&e.id.to_hex()).unwrap();
        let page = note(&b, n, "me", &|p: &str| p.to_string(), &chan, NOW);
        assert!(page.details_shortened);
        assert!(page.details_json.as_ref().unwrap().len() < 20_000);
        assert_eq!(
            details_pretty(n).as_deref(),
            Some(serde_json::to_string_pretty(&d).unwrap().as_str())
        );
        // hooks/1 and flow/1 draw their own: no JSON, nothing to fetch.
        let h = note_ev(
            &bot,
            "hooks",
            "hooks/1",
            TODAY,
            "taskbot",
            NOW - 5,
            &hooks(1),
            &[],
        );
        b.apply(&h);
        assert_eq!(details_pretty(b.note(&h.id.to_hex()).unwrap()), None);
    }
    use buzz_vim_core::control::{
        DETAILS_FENCE, TAG_ACTION, TAG_APPROVER, TAG_DAY, TAG_SCHEMA, TAG_SOURCE, TAG_STATUS,
        TAG_TOPIC,
    };
    use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
    use serde_json::json;

    const CH: &str = ctl_channel();
    const fn ctl_channel() -> &'static str {
        control::DEFAULT_CHANNEL
    }
    const NOW: u64 = 1_792_540_800; // 2026-10-21T00:00:00Z
    const TODAY: &str = "2026-10-21";

    fn ev(keys: &Keys, kind: u16, content: &str, tags: &[Vec<&str>], at: u64) -> Event {
        EventBuilder::new(Kind::Custom(kind), content)
            .tags(tags.iter().map(|t| Tag::parse(t.iter().copied()).unwrap()))
            .custom_created_at(Timestamp::from(at))
            .sign_with_keys(keys)
            .unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn note_ev(
        keys: &Keys,
        topic: &str,
        schema: &str,
        day: &str,
        source: &str,
        at: u64,
        d: &Value,
        extra: &[Vec<&str>],
    ) -> Event {
        let content = format!("**{topic}** for {day}.\n\n{DETAILS_FENCE}\n{d:#}\n```");
        let mut tags = vec![
            vec!["h", CH],
            vec![TAG_TOPIC, topic],
            vec![TAG_SCHEMA, schema],
            vec![TAG_DAY, day],
            vec![TAG_SOURCE, source],
        ];
        tags.extend(extra.iter().cloned());
        ev(keys, 9, &content, &tags, at)
    }

    fn react(keys: &Keys, target: &Event, emoji: &str, at: u64) -> Event {
        let id = target.id.to_hex();
        ev(keys, 7, emoji, &[vec!["e", id.as_str()]], at)
    }

    fn hooks(peak: u64) -> Value {
        json!({
            "status": "ok",
            "peak_context_subagent_tokens": peak,
            "peak_context_main_tokens": 604000,
            "share_spend_above_300k_pct": 42,
            "ramp_after_handoff_median_tokens": 108000,
            "ramp_after_handoff_n": 12,
            "cost_per_useful_call_tokens": 55100,
            "baseline": {"peak_context_subagent_tokens": 612000, "peak_context_main_tokens": 432000,
                "share_spend_above_300k_pct": 41, "ramp_after_handoff_median_tokens": 79000,
                "cost_per_useful_call_tokens": 75200},
            "agent_types": [
                {"agent_type": "builder", "repo": null, "n": 9, "recommended": 161000,
                 "threshold": 250000, "threshold_label": "250k", "delta_pct": -36, "flagged": true},
                {"agent_type": "builder", "repo": "aei", "n": 4, "recommended": 183000,
                 "threshold": 250000, "flagged": true}
            ],
            "seats": [
                {"seat": "chip", "status": "ok"},
                {"seat": "taskbot", "status": "dead", "problem": "no hooks"}
            ],
            "ramp_by_repo": [{"repo": "aei", "running_n": 3}]
        })
    }

    /// A board like the live one: hooks on two days, a converge request
    /// with one approver, a fleet-audit note, and a topic nobody knows.
    fn board(approver: &Keys, other: &Keys) -> (Board, Event) {
        let bot = Keys::generate();
        let mut b = Board::new(CH);
        b.apply(&note_ev(
            &bot,
            "hooks",
            "hooks/1",
            "2026-10-20",
            "taskbot",
            NOW - 90_000,
            &hooks(700_000),
            &[],
        ));
        b.apply(&note_ev(
            &bot,
            "hooks",
            "hooks/1",
            TODAY,
            "taskbot",
            NOW - 3_600,
            &hooks(767_000),
            &[],
        ));
        let ap = approver.public_key().to_hex();
        let req = note_ev(
            &bot,
            "converge",
            "converge/1",
            TODAY,
            "relay-box",
            NOW - 7_200,
            &json!({"status": "held", "held_n": 1}),
            &[
                vec![TAG_ACTION, "approve", "👍"],
                vec![TAG_ACTION, "hold", "⏳"],
                vec![TAG_APPROVER, ap.as_str()],
                vec![TAG_STATUS, "open"],
            ],
        );
        b.apply(&req);
        // The approver's vote counts; someone else's 👍 doesn't.
        b.apply(&react(approver, &req, "👍", NOW - 600));
        b.apply(&react(other, &req, "👍", NOW - 500));
        b.apply(&note_ev(
            &bot,
            "fleet-audit",
            "fleet-audit/1",
            TODAY,
            "taskbot",
            NOW - 100,
            &json!({"status": "ok", "problems_n": 4}),
            &[],
        ));
        b.apply(&note_ev(
            &bot,
            "routing",
            "routing/1",
            TODAY,
            "taskbot",
            NOW - 50,
            &json!({"status": "ok"}),
            &[],
        ));
        b.loaded = true;
        (b, req)
    }

    /// title, value, baseline, delta, tone, threshold.
    type GaugeRow<'a> = (
        &'a str,
        &'a str,
        Option<&'a str>,
        Option<&'a str>,
        DeltaTone,
        bool,
    );

    fn name(p: &str) -> String {
        format!("n:{}", &p[..4])
    }

    #[test]
    fn overview_has_requests_tiles_gauges_and_seats() {
        let (approver, other) = (Keys::generate(), Keys::generate());
        let (b, req) = board(&approver, &other);
        let me = approver.public_key().to_hex();
        let o = overview(&b, &me, &name, &chan, TODAY, NOW);
        assert!(o.loaded);

        // The strip: the converge request, approve 1 (mine), hold 0.
        assert_eq!(o.requests.len(), 1);
        let r = &o.requests[0];
        assert_eq!(
            (r.id.as_str(), r.topic.as_str(), r.status.as_str()),
            (req.id.to_hex().as_str(), "converge", "open")
        );
        assert_eq!(r.line, "converge for 2026-10-21.");
        assert_eq!(r.age, "2h");
        assert_eq!(r.approvers, vec![name(&me)]);
        let a: Vec<(&str, &str, u32, bool)> = r
            .actions
            .iter()
            .map(|a| (a.name.as_str(), a.emoji.as_str(), a.votes, a.mine))
            .collect();
        assert_eq!(
            a,
            vec![("approve", "👍", 1, true), ("hold", "⏳", 0, false)]
        );
        assert_eq!(
            r.actions[0].blocked.as_deref(),
            Some("you already voted approve")
        );
        // One vote per request: the other button is off too.
        assert_eq!(
            r.actions[1].blocked.as_deref(),
            Some("you already voted approve")
        );

        // Someone who isn't an approver sees why the buttons won't vote.
        let theirs = overview(&b, &other.public_key().to_hex(), &name, &chan, TODAY, NOW);
        assert_eq!(
            theirs.requests[0].actions[1].blocked.as_deref(),
            Some("only the note's approvers can vote on it")
        );

        // Tiles: the four known topics in order, then the others.
        let t: Vec<(&str, ControlHealth, &str)> = o
            .tiles
            .iter()
            .map(|t| (t.topic.as_str(), t.health, t.glyph.as_str()))
            .collect();
        assert_eq!(
            t,
            vec![
                ("hooks", ControlHealth::Ok, "✓"),
                ("upgrade", ControlHealth::NoNote, "·"),
                ("converge", ControlHealth::Warn, "▲"),
                ("fleet-audit", ControlHealth::Ok, "✓"),
                ("routing", ControlHealth::Ok, "✓"),
            ]
        );
        let hooks_tile = &o.tiles[0];
        assert_eq!(hooks_tile.days.len(), control::SPARK_DAYS);
        assert_eq!(hooks_tile.days.last().map(String::as_str), Some(TODAY));
        assert_eq!(hooks_tile.spark.len(), control::SPARK_DAYS);
        assert_eq!(hooks_tile.spark[control::SPARK_DAYS - 2], Some(55_100.0));
        assert_eq!(hooks_tile.spark[0], None);
        assert_eq!(hooks_tile.latest.as_deref(), Some("55k"));
        assert_eq!(o.tiles[2].open, 1);
        assert_eq!(o.tiles[1].line, "no note");
        assert_eq!(o.tiles[1].latest, None);

        // Gauges from the newest hooks note, with labels and tones.
        assert_eq!(o.hooks_label, "hooks 10-21 taskbot");
        let g: Vec<GaugeRow> = o
            .gauges
            .iter()
            .map(|g| {
                (
                    g.title.as_str(),
                    g.value_label.as_str(),
                    g.baseline_label.as_deref(),
                    g.delta.as_deref(),
                    g.tone,
                    g.threshold,
                )
            })
            .collect();
        assert_eq!(
            g,
            vec![
                (
                    "peak subagent",
                    "767k",
                    Some("612k"),
                    Some("+25%"),
                    DeltaTone::Flag,
                    false
                ),
                (
                    "peak main",
                    "604k",
                    Some("432k"),
                    Some("+40%"),
                    DeltaTone::Flag,
                    false
                ),
                (
                    "spend >300k",
                    "42%",
                    Some("41%"),
                    Some("+1pt"),
                    DeltaTone::Plain,
                    false
                ),
                (
                    "ramp after handoff",
                    "108k",
                    Some("79k"),
                    Some("+37%"),
                    DeltaTone::Flag,
                    false
                ),
                (
                    "cost / useful call",
                    "55k",
                    Some("75k"),
                    Some("-27%"),
                    DeltaTone::Better,
                    false
                ),
                // Flagged by the report: amber although it is lower.
                (
                    "builder reset",
                    "161k",
                    Some("250k"),
                    Some("-36%"),
                    DeltaTone::Flag,
                    true
                ),
            ]
        );
        assert_eq!(o.gauges[3].aside.as_deref(), Some("n=12"));
        assert_eq!(o.gauges[0].spark[control::SPARK_DAYS - 2], Some(700_000.0));
        let seats: Vec<(&str, ControlHealth)> = o
            .seats
            .iter()
            .map(|s| (s.name.as_str(), s.health))
            .collect();
        assert_eq!(
            seats,
            vec![
                ("chip", ControlHealth::Ok),
                ("taskbot", ControlHealth::Page)
            ]
        );
    }

    #[test]
    fn days_and_notes_drill_down() {
        let (approver, other) = (Keys::generate(), Keys::generate());
        let (b, req) = board(&approver, &other);
        let me = approver.public_key().to_hex();

        let d = days(&b, "hooks");
        let rows: Vec<(&str, &str, Option<&str>)> = d
            .iter()
            .map(|r| (r.day.as_str(), r.source.as_str(), r.status.as_deref()))
            .collect();
        assert_eq!(
            rows,
            vec![
                (TODAY, "taskbot", Some("ok")),
                ("2026-10-20", "taskbot", Some("ok"))
            ]
        );
        assert_eq!(days(&b, "converge")[0].status.as_deref(), Some("open"));
        assert!(days(&b, "upgrade").is_empty());

        // A hooks note: strip, gauges, charts over its days, tables.
        let n = note(&b, b.note(&d[0].id).unwrap(), &me, &name, &chan, NOW);
        assert_eq!(n.request, None);
        assert_eq!(n.strip.len(), 2);
        assert_eq!(n.strip[1].health, ControlHealth::Ok);
        assert_eq!(n.gauges.len(), 6);
        assert_eq!(
            n.chart_days,
            vec!["2026-10-20".to_string(), TODAY.to_string()]
        );
        let titles: Vec<&str> = n.charts.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles[0], "Peak context");
        assert_eq!(titles.last().copied(), Some("Reset vs threshold"));
        assert_eq!(
            n.charts[0].series[0].points,
            vec![Some(700_000.0), Some(767_000.0)]
        );
        assert_eq!(n.charts[0].series[0].baseline, Some(612_000.0));
        let tables: Vec<&str> = n.tables.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(tables.len(), 3);
        assert_eq!(n.tables[0].rows[1].hot, Some(ControlHealth::Page));
        assert_eq!(n.tables[1].rows[0].cells[5], "-36% ⚑");
        assert_eq!(n.details_json, None);

        // A request note: its buttons, the raw reactions, JSON details.
        let r = note(
            &b,
            b.note(&req.id.to_hex()).unwrap(),
            &me,
            &name,
            &chan,
            NOW,
        );
        assert_eq!(r.request.as_ref().map(|q| q.actions.len()), Some(2));
        assert_eq!(
            r.reactions,
            vec![ControlReaction {
                emoji: "👍".into(),
                count: 2
            }]
        );
        assert!(r.details_json.as_deref().unwrap().contains("\"held_n\": 1"));
        // Uncut, the page draws the pretty JSON byte for byte.
        assert_eq!(
            r.details_json,
            details_pretty(b.note(&req.id.to_hex()).unwrap())
        );
        assert!(!r.details_shortened);
        assert!(r.charts.is_empty() && r.gauges.is_empty() && r.tables.is_empty());
        assert_eq!(
            r.link,
            format!("buzz://message?channel={CH}&id={}", req.id.to_hex())
        );
    }

    #[test]
    fn a_flow_note_gets_its_rate_charts_and_items() {
        let bot = Keys::generate();
        let mut b = Board::new(CH);
        let d = |vpm: Value| {
            json!({
                "window_days": 14, "points": 4, "value": 11, "tokens": 2_450_000,
                "value_per_mtok": vpm, "value_per_size": 2.75, "size_per_mtok": 1.6,
                "items": [
                    {"text": "Flow charts", "size": 3, "value": 10, "value_bet": 3,
                     "tokens": 2_000_000, "done_day": TODAY},
                    {"text": "Unscored", "size": 1, "value": null, "value_bet": 1, "tokens": 450_000}
                ]
            })
        };
        b.apply(&note_ev(
            &bot,
            "flow",
            "flow/1",
            "2026-10-19",
            "taskbot",
            NOW - 1,
            &d(json!(2.5)),
            &[],
        ));
        b.apply(&note_ev(
            &bot,
            "flow",
            "flow/1",
            TODAY,
            "taskbot",
            NOW,
            &d(Value::Null),
            &[],
        ));
        b.apply(&note_ev(
            &bot,
            "flow",
            "flow/1",
            "2026-10-20",
            "mac",
            NOW,
            &d(json!(9)),
            &[],
        ));
        let row = days(&b, "flow")
            .into_iter()
            .find(|r| r.day == TODAY)
            .unwrap();
        let n = note(&b, b.note(&row.id).unwrap(), "", &name, &chan, NOW);
        assert_eq!(n.chart_days, vec!["2026-10-19", "2026-10-20", TODAY]);
        let titles: Vec<&str> = n.charts.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Value per M tokens",
                "Value per size point",
                "Size per M tokens"
            ]
        );
        assert_eq!(n.charts[0].unit, ControlUnit::Ratio);
        // 10-20 is the other source's; today's value is null: gaps.
        assert_eq!(n.charts[0].series[0].points, vec![Some(2.5), None, None]);
        assert_eq!(
            n.charts[1].series[0].points,
            vec![Some(2.75), None, Some(2.75)]
        );
        assert!(n.strip.is_empty() && n.gauges.is_empty());
        assert_eq!(n.details_json, None);
        assert_eq!(n.tables.len(), 2);
        assert_eq!(n.tables[1].title, "totals");
        assert_eq!(
            n.tables[1].rows[0].cells,
            ["14", "4", "11", "2.5M", "-", "2.8", "1.6"].map(String::from)
        );
        let cells: Vec<Vec<&str>> = n.tables[0]
            .rows
            .iter()
            .map(|r| r.cells.iter().map(String::as_str).collect())
            .collect();
        assert_eq!(
            cells,
            vec![
                vec!["Flow charts", "3", "10 (bet 3)", "2.0M", "3.3", "1.5"],
                vec!["Unscored", "1", "- (bet 1)", "450k", "-", "2.2"],
            ]
        );
    }

    #[test]
    fn votes_go_live_and_only_where_allowed() {
        let mut e = crate::tests::engine();
        let me = e.me();
        let bot = Keys::generate();
        let mine = note_ev(
            &bot,
            "upgrade",
            "upgrade/1",
            TODAY,
            "relay",
            NOW,
            &json!({"status": "offered"}),
            &[
                vec![TAG_ACTION, "stage", "🚀"],
                vec![TAG_APPROVER, me.as_str()],
                vec![TAG_STATUS, "open"],
            ],
        );
        let theirs = note_ev(
            &bot,
            "upgrade",
            "upgrade/1",
            TODAY,
            "other",
            NOW,
            &json!({"status": "offered"}),
            &[
                vec![TAG_ACTION, "stage", "🚀"],
                vec![TAG_APPROVER, &"ab".repeat(32)],
                vec![TAG_STATUS, "open"],
            ],
        );
        // Live notes land on the board.
        e.on_control_live(&mine);
        e.on_control_live(&theirs);
        assert_eq!(e.control.open_requests().len(), 2);

        let id = mine.id.to_hex();
        assert!(e.vote(&id, 0, None, Instant::now()).is_ok());
        assert!(
            matches!(e.vote(&id, 3, None, Instant::now()), Err(BuzzError::Failed(m)) if m == "this request has 1 actions")
        );
        assert!(
            matches!(e.vote(&theirs.id.to_hex(), 0, None, Instant::now()),
            Err(BuzzError::Failed(m)) if m == "only the note's approvers can vote on it")
        );
        assert!(
            matches!(e.vote(&"cd".repeat(32), 0, None, Instant::now()), Err(BuzzError::Failed(m)) if m == "that note isn't loaded")
        );

        // The relay took it: the vote counts and a second one is refused.
        let v = e
            .relay
            .sign(buzz_sdk::build_reaction(mine.id, "🚀").unwrap())
            .unwrap();
        e.on_voted(&v, "stage".into(), Ok(()));
        let o = overview(&e.control, &me, &name, &chan, TODAY, NOW);
        let r = o.requests.iter().find(|r| r.id == id).unwrap();
        assert_eq!((r.actions[0].votes, r.actions[0].mine), (1, true));
        assert!(e.vote(&id, 0, None, Instant::now()).is_err());
        assert_eq!(e.notices.last().map(String::as_str), Some("voted 🚀 stage"));
        // A refused one says so and counts nothing.
        e.on_voted(
            &v,
            "stage".into(),
            Err(buzz_vim_core::relay::Refused("relay rejected: no".into()).into()),
        );
        assert_eq!(
            e.notices.last().map(String::as_str),
            Some("vote not sent (stage): relay rejected: no")
        );
    }

    #[test]
    fn a_second_tap_sends_nothing_and_a_refusal_frees_the_buttons() {
        let mut e = crate::tests::engine();
        let me = e.me();
        let bot = Keys::generate();
        let req = note_ev(
            &bot,
            "upgrade",
            "upgrade/1",
            TODAY,
            "build-box",
            NOW,
            &json!({"status": "offered"}),
            &[
                vec![TAG_ACTION, "approve", "👍"],
                vec![TAG_ACTION, "decline", "👎"],
                vec![TAG_APPROVER, me.as_str()],
                vec![TAG_STATUS, "open"],
            ],
        );
        e.on_control_live(&req);
        let id = req.id.to_hex();
        assert!(e.vote(&id, 0, None, Instant::now()).is_ok());
        // Before the relay answers: a double tap, or the decline beside it,
        // is refused, and both buttons say so.
        assert!(
            matches!(e.vote(&id, 0, None, Instant::now()), Err(BuzzError::Failed(m)) if m == "you already voted approve")
        );
        assert!(
            matches!(e.vote(&id, 1, None, Instant::now()), Err(BuzzError::Failed(m)) if m == "you already voted approve")
        );
        let o = overview(&e.control, &me, &name, &chan, TODAY, NOW);
        let r = o.requests.iter().find(|r| r.id == id).unwrap();
        assert!(r.actions.iter().all(|a| a.blocked.is_some()));
        assert_eq!((r.actions[0].votes, r.actions[0].mine), (1, true));
        // The relay refused it: the count and the buttons come back.
        let v = e
            .relay
            .sign(buzz_sdk::build_reaction(req.id, "👍").unwrap())
            .unwrap();
        e.on_voted(
            &v,
            "approve".into(),
            Err(buzz_vim_core::relay::Refused("relay rejected: no".into()).into()),
        );
        let o = overview(&e.control, &me, &name, &chan, TODAY, NOW);
        let r = o.requests.iter().find(|r| r.id == id).unwrap();
        assert_eq!(r.actions[0].votes, 0);
        assert!(r.actions.iter().all(|a| a.blocked.is_none()));
    }

    /// What the relay of [`voted_on`] does with a vote.
    #[derive(Clone, Copy, PartialEq)]
    enum Vote {
        /// It has his reaction from before.
        Duplicate,
        /// Stored, then no answer: the connection ends.
        Lost,
        /// Stored, but a 502 comes back.
        BadGateway,
        /// No answer, and not stored.
        Dropped,
        /// As `Dropped`, and #control can't be read either.
        Offline,
        Refused,
    }

    /// An open ask (and another beside it), its 👍 tapped, and all that
    /// follows with a relay that does `how`. The ask, and the engine.
    fn voted_on(how: Vote) -> (String, Engine) {
        use std::io::{Read, Write};
        let mut e = crate::tests::engine();
        let me = e.relay.keys.clone();
        let bot = Keys::generate();
        let d = json!({"level": "waiting", "what": "w", "do": "d", "cost": "c",
            "channel": "2130646b-d6c8-4ec3-93e3-36f77bee1a37", "link": "l"});
        let op = me.public_key().to_hex();
        let tags = [
            vec![TAG_ACTION, "yes", "👍"],
            vec![TAG_APPROVER, &op],
            vec![TAG_STATUS, "open"],
        ];
        let at = now() - 100;
        let asks = [0, 1].map(|i| note_ev(&bot, "ask", "ask/1", TODAY, "t", at + i, &d, &tags));
        let id = asks[0].id.to_hex();
        let before = ev(&me, 7, "👍", &[vec!["e", &id]], at + 10);

        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", server.local_addr().unwrap());
        let notes = json!(asks);
        std::thread::spawn(move || {
            let mut stored = vec![];
            for mut c in server.incoming().flatten() {
                let (mut req, mut buf) = (vec![], [0u8; 1 << 14]);
                let body = loop {
                    let n = c.read(&mut buf).unwrap_or(0);
                    req.extend_from_slice(&buf[..n]);
                    let s = String::from_utf8_lossy(&req);
                    if let Some((_, b)) = s.split_once("\r\n\r\n")
                        && let Ok(v) = serde_json::from_str::<Value>(b)
                    {
                        break v;
                    }
                    if n == 0 {
                        break Value::Null;
                    }
                };
                let (code, answer) = if req.starts_with(b"POST /events") {
                    match how {
                        Vote::Duplicate => {
                            stored.push(json!(before));
                            let m = "duplicate: reaction already exists";
                            (200, json!({"accepted": false, "message": m}))
                        }
                        Vote::Refused => (200, json!({"accepted": false, "message": "blocked"})),
                        Vote::BadGateway => {
                            stored.push(body);
                            (502, json!("bad gateway"))
                        }
                        Vote::Lost => {
                            stored.push(body);
                            continue;
                        }
                        Vote::Dropped | Vote::Offline => continue,
                    }
                } else {
                    match body[0]["kinds"][0].as_u64() {
                        Some(9) if how == Vote::Offline => (400, json!("no")),
                        Some(9) => (200, notes.clone()),
                        Some(7) => (200, json!(stored)),
                        _ => (200, json!([])),
                    }
                };
                let answer = answer.to_string();
                let n = answer.len();
                let _ = write!(
                    c,
                    "HTTP/1.1 {code} x\r\ncontent-length: {n}\r\nconnection: close\r\n\r\n{answer}"
                );
            }
        });
        let _g = crate::RT.enter();
        e.relay = buzz_vim_core::relay::Relay::new(&url, me, None).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        e.tx = tx;
        e.conn = crate::Conn::Online;
        e.on_control(CH.into(), Ok((asks.to_vec(), vec![])));
        assert_eq!(e.open_request_count(), Some(2));
        assert!(e.vote(&id, 0, None, Instant::now()).is_ok());
        assert_eq!(e.open_request_count(), Some(1), "gone at the tap");
        // Until the app has said how it went.
        while e.notices.is_empty() || e.control_loading {
            let m = async { tokio::time::timeout(Duration::from_secs(60), rx.recv()).await };
            e.handle(crate::RT.block_on(m).unwrap().unwrap());
        }
        (id, e)
    }

    /// The open asks in the list, and the badge.
    fn open_now(e: &mut Engine) -> (Vec<String>, Option<u32>) {
        let o = e.control_screen(Instant::now());
        let ids = o.requests.into_iter().map(|r| r.id).collect();
        (ids, e.open_request_count())
    }

    /// lucian 8c2c086f: asks he had answered came back as open, and a tap
    /// said "reaction already exists".
    #[test]
    fn a_vote_the_relay_already_has_counts_as_sent() {
        let (id, mut e) = voted_on(Vote::Duplicate);
        let (open, badge) = open_now(&mut e);
        assert!(!open.contains(&id) && open.len() == 1 && badge == Some(1));
        assert_eq!(e.notices, ["voted 👍 yes"]);
    }

    #[test]
    fn a_vote_with_no_answer_stays_when_the_relay_stored_it() {
        for how in [Vote::Lost, Vote::BadGateway] {
            let (id, mut e) = voted_on(how);
            let (open, badge) = open_now(&mut e);
            assert!(!open.contains(&id) && open.len() == 1 && badge == Some(1));
            assert_eq!(e.notices, ["voted 👍 yes"]);
        }
    }

    #[test]
    fn a_vote_with_no_answer_comes_back_when_the_relay_lacks_it() {
        let (id, mut e) = voted_on(Vote::Dropped);
        // Decided by a read of #control, not by the error alone.
        assert!(e.control_open);
        let (open, badge) = open_now(&mut e);
        assert!(open.contains(&id) && open.len() == 2 && badge == Some(2));
        assert_eq!(e.notices.len(), 1);
        assert!(e.notices[0].starts_with("vote not sent (yes): "));
    }

    #[test]
    fn a_vote_in_doubt_waits_for_a_read_that_can_tell() {
        let (id, mut e) = voted_on(Vote::Offline);
        let (open, badge) = open_now(&mut e);
        assert!(!open.contains(&id) && badge.is_none(), "not known");
        assert!(e.notices[0].starts_with("can't tell if your vote yes was sent: "));
        let v = e.votes_unsure[0].event.clone();
        // A read from before the vote failed says nothing about it.
        (e.control_loading, e.control_again) = (true, true);
        e.on_control(CH.into(), Ok((vec![], vec![])));
        assert_eq!(e.votes_unsure.len(), 1);
        // The live tail brings it: it was stored.
        e.on_control_live(&v);
        assert!(e.votes_unsure.is_empty());
        assert_eq!(e.notices.last().unwrap(), "voted 👍 yes");
        assert!(!open_now(&mut e).0.contains(&id));
    }

    #[test]
    fn a_refused_vote_is_taken_back_at_once() {
        let (id, mut e) = voted_on(Vote::Refused);
        assert!(!e.control_open, "no read needed");
        let (open, badge) = open_now(&mut e);
        assert!(open.contains(&id) && open.len() == 2 && badge == Some(2));
        assert_eq!(
            e.notices,
            ["vote not sent (yes): relay rejected event: blocked"]
        );
    }

    /// Ice as the terminal's: off the list and the badge at the tap, in the
    /// iced group with its reason, off it again; back if the relay refuses.
    #[test]
    fn ice_takes_an_ask_off_the_list_and_the_badge() {
        let _g = crate::RT.enter();
        let (mut e, me) = (crate::tests::engine(), Keys::generate());
        // No relay there: the answers are given below.
        e.relay = buzz_vim_core::relay::Relay::new("ws://127.0.0.1:1", me.clone(), None).unwrap();
        e.store.me = me.public_key().to_hex();
        e.conn = crate::Conn::Online;
        let op = e.me();
        let d = json!({"level": "waiting", "what": "AWS", "do": "d", "cost": "c",
            "channel": "2130646b-d6c8-4ec3-93e3-36f77bee1a37", "link": "l"});
        let tags = [vec![TAG_ACTION, "yes", "👍"], vec![TAG_APPROVER, &op]];
        let bot = Keys::generate();
        let ask = note_ev(&bot, "ask", "ask/1", TODAY, "t", now() - 100, &d, &tags);
        let id = ask.id.to_hex();
        let note = note_ev(&bot, "x", "x/1", TODAY, "t", now(), &json!({}), &[]);
        e.on_control(CH.into(), Ok((vec![ask, note.clone()], vec![])));
        let seen = |e: &mut Engine| {
            let o = e.control_screen(Instant::now());
            let iced: Vec<String> = o.iced.into_iter().map(|i| i.line).collect();
            (o.requests.len(), iced, e.open_request_count())
        };
        assert_eq!(seen(&mut e), (1, vec![], Some(1)));
        let ice = ice::parse("legal", now()).unwrap();
        assert!(e.ice(&note.id.to_hex(), &ice).is_err(), "not an ask");
        let said = e.ice(&id, &ice).unwrap();
        let day = ice::day(ice.until, now());
        assert_eq!(said, format!("on ice until {day}: legal"));
        let line = vec![format!("until {day} · legal")];
        assert_eq!(seen(&mut e), (0, line.clone(), Some(0)));
        // Off again; refused: back on ice, and it says why.
        let off = Ice {
            until: 0,
            reason: String::new(),
        };
        let b = e.control.ice_reply(&id, &off, &op, now()).unwrap();
        let ev = e.relay.sign(b).unwrap();
        e.control.apply(&ev);
        assert_eq!(seen(&mut e), (1, vec![], Some(1)));
        let no = buzz_vim_core::relay::Refused("blocked".into());
        e.on_voted(&ev, "off ice".into(), Err(no.into()));
        assert_eq!(seen(&mut e), (0, line, Some(0)));
        assert_eq!(e.notices, ["not sent (off ice): blocked"]);
        e.on_voted(&ev, "off ice".into(), Ok(()));
        assert_eq!(seen(&mut e).0, 1);
        assert_eq!(e.notices[1], "off ice");
    }

    /// A vote closes an ask and the next one's buttons slide under the
    /// thumb: for a second no request takes a vote, nor after they
    /// moved on their own.
    #[test]
    fn a_double_tap_cannot_answer_the_next_ask() {
        let mut e = crate::tests::engine();
        let me = e.me();
        let bot = Keys::generate();
        let src = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let ask = |approver: &str, at: u64| {
            let d = json!({"level": "waiting", "what": "w", "do": "d", "cost": "c",
                "channel": src, "link": "l"});
            let tags = [
                vec![TAG_ACTION, "no", "👎"],
                vec![TAG_APPROVER, approver],
                vec![TAG_STATUS, "open"],
            ];
            note_ev(&bot, "ask", "ask/1", TODAY, "taskbot", at, &d, &tags)
        };
        let theirs = ask(&"ab".repeat(32), NOW);
        let asks = [ask(&me, NOW + 1), ask(&me, NOW + 2), ask(&me, NOW + 3)];
        for a in asks.iter().chain([&theirs]) {
            e.on_control_live(a);
        }
        let id = |i: usize| asks[i].id.to_hex();
        let held = |r: Result<(), BuzzError>| {
            assert!(
                matches!(r, Err(BuzzError::Failed(m)) if m == "tap ignored: too soon after a vote or a change")
            )
        };
        let ms = Duration::from_millis;
        let t = Instant::now();
        assert_eq!(e.control_screen(t).requests.len(), 4);
        // The rows have only just appeared.
        held(e.vote(&id(2), 0, None, t + ms(999)));
        // Refused for its own reason: that starts no wait.
        let t = t + ms(1000);
        assert!(e.vote(&theirs.id.to_hex(), 0, None, t).is_err());
        assert!(e.vote(&id(2), 0, None, t).is_ok());
        // The second tap, before and after the redraw that moves the rows.
        held(e.vote(&id(1), 0, None, t + ms(20)));
        assert_eq!(e.control_screen(t + ms(50)).requests.len(), 3);
        held(e.vote(&id(1), 0, None, t + ms(1049)));
        // A redraw of the same rows doesn't make the wait longer.
        e.control_screen(t + ms(1000));
        assert!(e.vote(&id(1), 0, None, t + ms(1050)).is_ok());
        // An ask that arrives moves the rows too.
        let t = t + ms(5000);
        e.control_screen(t);
        let last = ask(&me, NOW + 4);
        e.on_control_live(&last);
        e.control_screen(t + ms(2000));
        held(e.vote(&id(0), 0, None, t + ms(2300)));
        // So does an error drawn above them, or the loading line going.
        e.control.error = Some("no".into());
        e.control_screen(t + ms(4000));
        held(e.vote(&id(0), 0, None, t + ms(4999)));
        assert!(e.vote(&id(0), 0, None, t + ms(5000)).is_ok());
        e.control_screen(t + ms(5010));
        e.control.loaded = true;
        e.control_screen(t + ms(7000));
        held(e.vote(&last.id.to_hex(), 0, None, t + ms(7999)));
    }

    /// An engine whose relay is never there, with `n` open asks, the newest
    /// first, and who it is.
    fn asks_offline(
        n: u64,
        source: &str,
        d: &Value,
        actions: &[[&str; 2]],
    ) -> (Engine, Vec<String>) {
        let me = Keys::generate();
        let mut e = crate::tests::engine();
        e.relay = buzz_vim_core::relay::Relay::new("ws://127.0.0.1:1", me.clone(), None).unwrap();
        e.store.me = me.public_key().to_hex();
        let op = e.me();
        let mut tags = vec![vec![TAG_APPROVER, &op]];
        tags.extend(actions.iter().map(|[n, e]| vec![TAG_ACTION, n, e]));
        let bot = Keys::generate();
        let mut ids = vec![];
        for i in 0..n {
            let a = note_ev(
                &bot,
                "ask",
                "ask/1",
                TODAY,
                source,
                now() - 100 - i,
                d,
                &tags,
            );
            e.on_control_live(&a);
            ids.push(a.id.to_hex());
        }
        (e, ids)
    }

    const TOO_SOON: &str = "tap ignored: too soon after a vote or a change";

    fn why<T>(r: Result<T, BuzzError>) -> String {
        match r {
            Err(BuzzError::Failed(m)) => m,
            _ => "sent".into(),
        }
    }

    /// The On ice group's buttons move too: a change in it holds votes, and
    /// "Take off ice", for a second, as does taking one off.
    #[test]
    fn a_change_in_the_on_ice_group_holds_votes_and_take_off_ice() {
        let _g = crate::RT.enter();
        let d = json!({"level": "waiting", "what": "w", "do": "d", "cost": "c",
            "channel": "2130646b-d6c8-4ec3-93e3-36f77bee1a37", "link": "l"});
        let (mut e, ids) = asks_offline(3, "t", &d, &[["no", "👎"]]);
        let on = |e: &mut Engine, i: usize, why: &str| {
            let ice = ice::parse(why, now()).unwrap();
            e.ice(&ids[i], &ice).unwrap();
        };
        let ms = Duration::from_millis;
        let t = Instant::now();
        let seen = |e: &mut Engine, at| {
            let o = e.control_screen(at);
            (o.requests.len(), o.iced.len())
        };
        assert_eq!(seen(&mut e, t), (3, 0));
        // The last row goes on ice: the rows keep their order, and still
        // its buttons move into the group.
        on(&mut e, 2, "legal");
        assert_eq!(seen(&mut e, t + ms(2000)), (2, 1));
        assert_eq!(why(e.vote(&ids[0], 0, None, t + ms(2999))), TOO_SOON);
        assert_eq!(why(e.unice(&ids[2], t + ms(2999))), TOO_SOON);
        // Another reason for it: its line may wrap otherwise.
        on(&mut e, 2, "legal, who are away");
        seen(&mut e, t + ms(4000));
        assert_eq!(why(e.vote(&ids[0], 0, None, t + ms(4999))), TOO_SOON);
        on(&mut e, 1, "ops");
        assert_eq!(seen(&mut e, t + ms(6000)), (1, 2));
        assert_eq!(seen(&mut e, t + ms(6900)), (1, 2));
        // One off ice, and the quick second tap on what slid under it,
        // before and after the redraw. Nor does it answer an ask.
        let t = t + ms(7000);
        assert_eq!(why(e.unice(&ids[1], t)), "sent");
        assert_eq!(why(e.unice(&ids[2], t + ms(200))), TOO_SOON);
        assert_eq!(seen(&mut e, t + ms(300)), (2, 1));
        assert_eq!(why(e.unice(&ids[2], t + ms(1299))), TOO_SOON);
        assert_eq!(why(e.vote(&ids[0], 0, None, t + ms(1299))), TOO_SOON);
        assert_eq!(why(e.unice(&ids[2], t + ms(1300))), "sent");
        assert_eq!(seen(&mut e, t + ms(1400)), (3, 0));
    }

    fn also(kind: reach::Kind) -> Also {
        Also {
            kind,
            target: "ab".repeat(32),
            title: "The **Pencil**".into(),
        }
    }

    /// Until the app has said how it went.
    fn until_said(e: &mut Engine, rx: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>) -> String {
        while e.notices.is_empty() {
            let m = async { tokio::time::timeout(Duration::from_secs(60), rx.recv()).await };
            e.handle(crate::RT.block_on(m).unwrap().unwrap());
        }
        e.notices.remove(0)
    }

    /// The row says what its 👍 also approves; a tap sends that, or nothing
    /// when the row on screen said something else.
    #[test]
    fn a_big_item_s_row_says_so_and_a_tap_on_an_older_row_sends_nothing() {
        let _g = crate::RT.enter();
        let ch = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let link = format!("buzz://message?channel={ch}&id={}", "ab".repeat(32));
        let d = json!({"level": "waiting", "what": "Start it?", "do": "d", "cost": "c",
            "channel": ch, "link": link});
        let (mut e, ids) = asks_offline(2, "t", &d, &[["ok", "👍"]]);
        e.checklists.trust.owner = e.me();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        e.tx = tx;
        let ms = Duration::from_millis;
        let t = Instant::now();
        assert_eq!(e.control_screen(t).requests[0].also, None);
        let id = ids[0].clone();
        let a = also(reach::Kind::BigItem);
        let read = HashMap::from([(id.clone(), Reach::Also(a.clone()))]);
        e.handle(Msg::Reach(read));
        // Tapped before the row was drawn again, long after the last change.
        let t = t + ms(5000);
        let changed = "tap ignored: what it approves changed, look again";
        assert_eq!(why(e.vote(&id, 0, None, t)), changed);
        let r = e.control_screen(t).requests.remove(0);
        let line = "👍 also approves the big item: The **Pencil**";
        assert_eq!(r.also.as_deref(), Some(line));
        assert_eq!(r.actions.len(), 1);
        // The line moved the buttons.
        assert_eq!(
            why(e.vote(&id, 0, r.also.as_deref(), t + ms(999))),
            TOO_SOON
        );
        assert_eq!(why(e.vote(&id, 0, r.also.as_deref(), t + ms(1000))), "sent");
        assert_eq!(e.control.reach[&id], Reach::Sending(a));
        // The ask's vote may have landed; the big item's 👍 was never sent,
        // and both are said.
        e.notices.clear();
        while e.votes_unsure.is_empty() {
            let m = crate::RT.block_on(rx.recv()).unwrap();
            e.handle(m);
        }
        let label = &e.votes_unsure[0].label;
        let want = "ok; the big item is NOT approved: couldn't check it first: ";
        assert!(label.starts_with(want), "{label}");
        assert!(matches!(e.control.reach[&id], Reach::Unread(..)));
    }

    #[test]
    fn a_merge_card_s_row_has_its_own_approve_button() {
        let _g = crate::RT.enter();
        let d = json!({"level": "waiting", "what": "On the merge card, not on this row: x",
            "do": "d", "cost": "c", "channel": "2130646b-d6c8-4ec3-93e3-36f77bee1a37", "link": "l"});
        let (mut e, ids) = asks_offline(1, "conversation", &d, &[["dismiss", "✖️"]]);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        e.tx = tx;
        let id = ids[0].clone();
        let t = Instant::now();
        assert_eq!(e.control_screen(t).requests[0].actions.len(), 1);
        assert_eq!(why(e.vote(&id, 1, None, t)), "this request has 1 actions");
        let a = also(reach::Kind::MergeCard);
        e.control.reach.insert(id.clone(), Reach::Also(a));
        let r = e.control_screen(t).requests.remove(0);
        let b = &r.actions[1];
        assert_eq!(
            (b.index, b.name.as_str(), b.emoji.as_str()),
            (1, "approve merge", "👍")
        );
        let (name, line) = (b.blocked.clone(), "👍 approve merge: The **Pencil**");
        assert_eq!((name, r.also.as_deref()), (None, Some(line)));
        let t = t + VOTE_HOLD;
        assert_eq!(why(e.vote(&id, 1, Some(line), t)), "sent");
        // Nothing on the ask: it stays open, its button gone meanwhile.
        let r = e.control_screen(t).requests.remove(0);
        assert_eq!((r.status.as_str(), r.actions.len()), ("open", 1));
        assert_eq!(
            r.also.as_deref(),
            Some("sending your 👍 to the merge card…")
        );
        assert!(e.vote(&id, 1, r.also.as_deref(), t + VOTE_HOLD).is_err());
        let said = until_said(&mut e, &mut rx);
        assert!(
            said.starts_with("the merge card is NOT approved: "),
            "{said}"
        );
    }

    /// The badge is the strip's own count, and nothing until it is known.
    #[test]
    fn the_badge_counts_what_the_strip_lists() {
        let k = Keys::generate();
        let mut e = crate::tests::engine();
        e.control = Board::new(CH);
        let open = [vec![TAG_ACTION, "go", "👍"], vec![TAG_STATUS, "open"]];
        for (i, level) in ["hurting", "waiting", "fyi"].into_iter().enumerate() {
            let d = json!({"level": level, "what": "w", "do": "d", "cost": "c", "channel": CH, "link": "l"});
            e.control.apply(&note_ev(
                &k,
                "ask",
                "ask/1",
                TODAY,
                "t",
                NOW + i as u64,
                &d,
                &open,
            ));
        }
        let read = |e: &mut Engine| e.on_control(CH.into(), Ok(Default::default()));
        e.conn = crate::Conn::Online;
        assert_eq!(e.open_request_count(), None, "not read yet");
        read(&mut e);
        assert_eq!(e.open_request_count(), Some(3));
        assert_eq!(e.control_screen(Instant::now()).requests.len(), 3);
        e.conn = crate::Conn::Offline;
        assert_eq!(e.open_request_count(), None);
        e.conn = crate::Conn::Online;

        // Back in front, or online again: not the old count, however long
        // the reload takes, nor what a read from before then answers.
        e.load_control();
        assert_eq!(e.open_request_count(), None, "reading");
        e.load_control();
        read(&mut e);
        assert_eq!(e.open_request_count(), None, "a read from before");
        read(&mut e);
        assert_eq!(e.open_request_count(), Some(3));
        e.on_control(CH.into(), Err(anyhow::anyhow!("no")));
        assert_eq!(e.open_request_count(), None, "couldn't read it");
    }

    #[test]
    fn value_labels_match_the_terminal() {
        assert_eq!(control_value_label(767_000.0, ControlUnit::Tokens), "767k");
        assert_eq!(
            control_value_label(1_250_000.0, ControlUnit::Tokens),
            "1.2M"
        );
        assert_eq!(control_value_label(42.0, ControlUnit::Pct), "42%");
        assert_eq!(control_value_label(3.0, ControlUnit::Count), "3");
        assert_eq!(control_value_label(0.03449, ControlUnit::Ratio), "0.034");
        assert_eq!(control_value_label(12.4, ControlUnit::Ratio), "12");
        assert_eq!(age(NOW - 59, NOW), "0m");
        assert_eq!(age(NOW - 3 * 86_400, NOW), "3d");
    }

    /// The strip heads an ask with its channel's name (lucian 12-14: "ask"
    /// told him nothing); any other request keeps its topic.
    #[test]
    fn the_strip_names_an_asks_channel() {
        let k = Keys::generate();
        let src = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let mut b = Board::new(CH);
        let d = json!({"level": "waiting", "what": "w", "do": "d", "cost": "c",
            "channel": src, "link": format!("buzz://message?channel={src}&id=m1")});
        let open = [vec![TAG_ACTION, "go", "👍"], vec![TAG_STATUS, "open"]];
        let ask = note_ev(&k, "ask", "ask/1", TODAY, "taskbot", NOW - 20, &d, &open);
        let deploy = note_ev(
            &k,
            "deploy",
            "deploy/1",
            TODAY,
            "opsbot",
            NOW - 10,
            &json!({"channel": src}),
            &open,
        );
        b.apply(&ask);
        b.apply(&deploy);
        let o = overview(&b, "", &|s| s.into(), &chan, TODAY, NOW);
        let heads: Vec<(&str, Option<&str>)> = o
            .requests
            .iter()
            .map(|r| (r.topic.as_str(), r.channel.as_deref()))
            .collect();
        let named = format!("#{src}");
        assert_eq!(heads, vec![("deploy", None), ("ask", Some(named.as_str()))]);
    }

    /// Every open request is on the strip, in the queue's order: hurting
    /// asks, then the rest newest first, fyi asks last.
    #[test]
    fn the_strip_lists_every_open_request_hurting_first() {
        let k = Keys::generate();
        let src = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let mut b = Board::new(CH);
        let open = [vec![TAG_ACTION, "go", "👍"], vec![TAG_STATUS, "open"]];
        // The oldest is hurting, the newest an fyi.
        for i in 0..12u64 {
            let level = ["hurting", "waiting", "fyi"][usize::from(i > 0) + usize::from(i == 11)];
            let d = json!({"level": level, "what": format!("ask {i}"), "do": "d", "cost": "c",
                "channel": src, "link": format!("buzz://message?channel={src}&id=m1")});
            b.apply(&note_ev(
                &k,
                "ask",
                "ask/1",
                TODAY,
                "taskbot",
                NOW - 100 + i,
                &d,
                &open,
            ));
        }
        // No ask, so no level: by its age among the waiting ones.
        b.apply(&note_ev(
            &k,
            "deploy",
            "deploy/1",
            TODAY,
            "opsbot",
            NOW - 50,
            &json!({}),
            &open,
        ));
        let o = overview(&b, "", &|s| s.into(), &chan, TODAY, NOW);
        let lines: Vec<&str> = o.requests.iter().map(|r| r.line.as_str()).collect();
        let mut want = vec!["ask 0".to_string(), "deploy for 2026-10-21.".into()];
        want.extend((1..11).rev().map(|i| format!("ask {i}")));
        want.push("ask 11".into());
        assert_eq!(lines, want);
        assert!(o.requests.iter().all(|r| r.actions.len() == 1));
    }

    /// A strip row says what an ask asks and how to answer it, without the
    /// raw link its tap opens.
    #[test]
    fn a_strip_row_says_what_and_how_and_links_the_thread() {
        let k = Keys::generate();
        let src = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let thread = format!("buzz://message?channel={src}&id=m1&thread=r1");
        let mut b = Board::new(CH);
        let open = [vec![TAG_ACTION, "ok", "👍"], vec![TAG_STATUS, "open"]];
        let row = |b: &mut Board, how: &str, link: &str, at: u64| {
            let d = json!({"level": "waiting", "what": "OK to move it?", "do": how, "cost": "c",
                "channel": src, "link": link});
            b.apply(&note_ev(
                &k, "ask", "ask/1", TODAY, "taskbot", at, &d, &open,
            ));
            let o = overview(b, "", &|s| s.into(), &chan, TODAY, NOW);
            let r = &o.requests[0];
            (r.line.clone(), r.how.clone(), r.link.clone())
        };
        let how = format!("Answer taskbot in #fixes: {thread}");
        assert_eq!(
            row(&mut b, &how, &thread, NOW - 20),
            (
                "OK to move it?".into(),
                Some("Answer taskbot in #fixes".into()),
                Some(thread.clone())
            )
        );
        // Nothing but the link: no line, the tap is the way.
        assert_eq!(row(&mut b, &thread, &thread, NOW - 15).1, None);
        // A link that opens nothing: the text as it is, the tap opens the note.
        assert_eq!(
            row(&mut b, "see l", "l", NOW - 10),
            ("OK to move it?".into(), Some("see l".into()), None)
        );
    }

    /// An ask's page opens its source thread (`details.link`), not
    /// #control; without a usable link, the note in #control.
    #[test]
    fn an_ask_page_opens_its_source_thread() {
        let k = Keys::generate();
        let src = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let mut b = Board::new(CH);
        let ask = |link: &str, at: u64| {
            let d = json!({"level": "waiting", "what": "w", "do": "d", "cost": "c",
                "channel": src, "link": link});
            note_ev(
                &k,
                "ask",
                "ask/1",
                TODAY,
                "taskbot",
                at,
                &d,
                &[vec![TAG_ACTION, "go", "👍"], vec![TAG_STATUS, "open"]],
            )
        };
        let thread = format!("buzz://message?channel={src}&id=m1&thread=r1");
        let good = ask(&thread, NOW - 20);
        let bad = ask("l", NOW - 10);
        b.apply(&good);
        b.apply(&bad);
        let page = |e: &Event| {
            note(
                &b,
                b.note(&e.id.to_hex()).unwrap(),
                "",
                &|s| s.into(),
                &chan,
                NOW,
            )
        };
        let p = page(&good);
        assert_eq!(
            (p.link.as_str(), p.link_label.as_str()),
            (thread.as_str(), "open thread")
        );
        let p = page(&bad);
        assert_eq!(
            (p.link, p.link_label.as_str()),
            (
                format!("buzz://message?channel={CH}&id={}", bad.id.to_hex()),
                "open in #control"
            )
        );
    }
}
