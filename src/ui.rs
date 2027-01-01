//! Drawing. Immediate mode: everything is recomputed from `App` each frame,
//! and ratatui diffs cells so only changes reach the terminal.

use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui_image::Image;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Hit, Pane, SubTab};
use crate::art;
use crate::garden;
use crate::keys::{Mode, legend};
use crate::live::ConnState;
use crate::media::Slot;
use crate::model::{Channel, Message};
use crate::theme;
use buzz_vim_core::pq::{self, Piece};

mod control;

const THUMB_COLS: u16 = 36;
const THUMB_MAX_ROWS: u16 = 12;

pub fn draw(f: &mut Frame, app: &mut App) {
    app.needs = app.needs_rows();
    app.iced = app.iced_rows();
    app.hits.clear();
    app.links.clear();
    app.texts.clear();
    app.empty_prev = app.empty.take();
    let area = f.area();
    f.render_widget(Block::new().style(Style::new().bg(theme::gray(0))), area);
    let compose_h = compose_height(app, area.width);
    let [top, body, compose, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(compose_h),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_tabs(f, app, top);

    // Threads and the agents view take over the main pane; h, ← or Esc
    // goes back up.
    let main = slider(f, app, body);
    let mut images = vec![];
    if app.routing_view {
        draw_routing(f, app, main);
    } else if app.control_view {
        control::draw_control(f, app, main, &mut images);
    } else if app.agents_view {
        draw_agents(f, app, main);
    } else if app.checklist_view {
        draw_checklist(f, app, main);
    } else if app.thread.is_some() {
        draw_thread(f, app, main, &mut images);
    } else {
        draw_timeline(f, app, main, &mut images);
    }
    // A mouse drag's selection, lit over the message text.
    for t in &app.texts {
        if let Some((a, b)) = app.selected_cols(t) {
            for x in a..b {
                if let Some(c) = f.buffer_mut().cell_mut((t.x + x, t.y)) {
                    c.set_style(theme::selection());
                }
            }
        }
    }
    draw_compose(f, app, compose);
    draw_footer(f, app, foot);
    // Images last, so nothing paints over them. Overlays hide them: terminal
    // graphics sit on top of text, and a popup can't cover them otherwise.
    let overlay = matches!(
        app.mode,
        Mode::Sections
            | Mode::Order
            | Mode::Archive
            | Mode::Confirm
            | Mode::Help
            | Mode::Viewer
            | Mode::Quick
            | Mode::Ice
            | Mode::Vote
            | Mode::Subscription
            | Mode::Switch
            | Mode::Pq
    ) || (app.mode == Mode::Insert && !app.mention_candidates().is_empty());
    for (rect, key) in images.into_iter().filter(|_| !overlay) {
        if let Some(p) = app.media.encoded.get(&key) {
            f.render_widget(Image::new(p), rect);
        }
    }
    match app.mode {
        Mode::Sections => draw_sections(f, app, area),
        Mode::Order | Mode::Archive => draw_order(f, app, area),
        Mode::Confirm => draw_confirm(f, app, area),
        Mode::Help => draw_help(f, area),
        Mode::Viewer => draw_viewer(f, app, area),
        Mode::Hint => draw_hints(f, app),
        Mode::Quick => draw_quick(f, app, area),
        Mode::Ice => control::draw_ice(f, app, area),
        Mode::Vote => draw_vote(f, app, area),
        Mode::Subscription => draw_subscription(f, app, area),
        Mode::Switch => draw_chanmode(f, app, area),
        Mode::Pq => draw_pq(f, app, area),
        _ => {}
    }
}

/// `M`: the channel's mode. With no list, running asks a bot for one.
fn draw_chanmode(f: &mut Frame, app: &mut App, area: Rect) {
    use crate::chanmode::ChanMode;
    let Some(channel) = app.current().map(str::to_string) else {
        return;
    };
    let now = app.chan_tab(&app.needs, &channel).mode;
    let has_list = app.checklists.header(&channel).is_some();
    let bot =
        crate::chanmode::last_bot(&app.store, &channel, &app.checklists.trust.watchers, |pk| {
            crate::needs::is_bot(&app.store, &app.agents, &app.checklists, pk)
        });
    let legend = crate::keys::legend(Mode::Switch);
    let r = centered(area, 64, 8);
    clear(f, r);
    let block = Block::bordered()
        .border_style(theme::text())
        .title(Span::styled(" channel mode ", theme::bright()));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let mut lines = vec![Line::raw("")];
    for (i, m) in ChanMode::ALL.into_iter().enumerate() {
        let text = match (m, has_list, &bot) {
            (ChanMode::Running, false, Some(b)) => {
                format!("running: ask {} to make a list", app.store.name_of(b))
            }
            (ChanMode::Running, false, None) => "running: no list here".to_string(),
            _ => m.label().to_string(),
        };
        let st = if i == app.mode_cursor {
            theme::tab_active()
        } else {
            theme::text()
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {} ", if m == now { "●" } else { " " }),
                theme::bright(),
            ),
            Span::styled(format!("{} {text} ", m.icon().unwrap_or("  ")), st),
        ]));
    }
    let mut keys = vec![Span::raw(" ")];
    for (i, (k, what, _)) in legend.iter().enumerate() {
        keys.push(Span::styled(format!(" {k} "), theme::chip(theme::nth(i))));
        keys.push(Span::styled(format!(" {what} "), theme::muted()));
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(keys));
    f.render_widget(Paragraph::new(lines), inner);
}

/// `B`: whose Claude subscription this channel's agents spend. Two
/// scopes (this channel / the default for all), one list: follow the
/// default (or each agent's owner), then the people the box offers. A
/// third tab picks this channel's Claude model.
fn draw_subscription(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(channel) = app.current().map(str::to_string) else {
        return;
    };
    let name = app
        .store
        .channels
        .get(&channel)
        .map_or_else(|| channel.chars().take(8).collect(), channel_label);
    let subs = &app.subscriptions;
    let map = subs.map();
    let tab_on = app.sub_tab;
    // Each tab: its row labels and its hint; the values and what's set now
    // come from the app, so the cursor and the drawn rows can't drift.
    let people = app.sub_people();
    let (labels, hint): (Vec<String>, &[&str]) = match tab_on {
        SubTab::Model => (
            std::iter::once("each agent's default".to_string())
                .chain(
                    crate::subscription::MODELS
                        .iter()
                        .map(|m| format!("{}  {}", m.1, m.2)),
                )
                .collect(),
            [
                " Claude agents only; applies from this channel's next session",
                " (rotate or restart)",
            ]
            .as_slice(),
        ),
        SubTab::Channel | SubTab::Default => {
            let first = if tab_on == SubTab::Default {
                "each agent's owner".to_string()
            } else {
                let who = map
                    .and_then(|m| m.default.as_deref())
                    .map_or_else(|| "each agent's owner".to_string(), |p| subs.label(p));
                format!("follow the default ({who})")
            };
            (
                std::iter::once(first)
                    .chain(people.iter().map(|p| format!("{}  {}", p.label, p.id)))
                    .collect(),
                [" takes effect at each session's next start"].as_slice(),
            )
        }
    };
    let rows: Vec<(String, Option<String>)> = labels.into_iter().zip(app.sub_values()).collect();
    let now = app.sub_now();
    let legend = crate::keys::legend(Mode::Subscription);
    let h = (rows.len() as u16 + legend.len() as u16 + 9).clamp(14, area.height.max(14));
    let r = centered(area, 64, h);
    clear(f, r);
    let block = Block::bordered()
        .border_style(theme::text())
        .title(Span::styled(" Claude subscription ", theme::bright()));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let tab = |on: SubTab, s: String| {
        Span::styled(
            format!(" {s} "),
            if on == tab_on {
                theme::tab_active()
            } else {
                theme::tab_idle()
            },
        )
    };
    let mut lines = vec![
        Line::from(vec![
            Span::raw(" "),
            tab(SubTab::Channel, name),
            Span::raw(" "),
            tab(SubTab::Default, "default for all".into()),
            Span::raw(" "),
            tab(SubTab::Model, "model".into()),
        ]),
        Line::raw(""),
    ];
    for (i, (text, v)) in rows.iter().enumerate() {
        let mark = if *v == now { "●" } else { " " };
        let st = if i == app.sub_cursor {
            theme::tab_active()
        } else {
            theme::text()
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {mark} "), theme::bright()),
            Span::styled(format!("{text} "), st),
        ]));
    }
    if tab_on != SubTab::Model && people.is_empty() {
        lines.push(Line::styled(
            "   no people published yet (the box lists them each minute)",
            theme::faint(),
        ));
    }
    lines.push(Line::raw(""));
    if !subs.is_operator(&app.store.me) {
        lines.push(Line::styled(
            " you are not an operator: your pick would not count",
            theme::faint(),
        ));
    } else if map.is_none() {
        // C5: the first relay record replaces the dashboard's whole map.
        lines.push(Line::styled(
            " the first pick here replaces the dashboard's whole map:",
            theme::bright(),
        ));
        lines.push(Line::styled(
            if app.sub_confirm {
                " every dashboard pick goes. ⏎ again to publish, Esc not"
            } else {
                " every dashboard pick goes (⏎ asks once more)"
            },
            theme::bright(),
        ));
    } else {
        lines.extend(hint.iter().map(|l| Line::styled(*l, theme::faint())));
    }
    for (i, (k, what, _)) in legend.iter().enumerate() {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(format!(" {k} "), theme::chip(theme::nth(i))),
            Span::styled(format!("  {what}"), theme::muted()),
        ]));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// The y/n box before a vote goes out.
fn draw_vote(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(n) = app.control_vote_note() else {
        return;
    };
    let Some(i) = app.control_vote else {
        return;
    };
    let also = app.control_vote_also.as_ref();
    let (name, emoji) = match (n.actions.get(i), also) {
        (Some(a), _) => (a.name.as_str(), a.emoji.as_str()),
        (None, Some(_)) => (crate::reach::MERGE, crate::model::THUMBS_UP),
        (None, None) => return,
    };
    let card = n.actions.get(i).is_none();
    // An ask says what it asks: a new one may have slid in under the cursor.
    let what = n.details.as_ref().ok().and_then(|d| d["what"].as_str());
    let mut lines = vec![
        Line::styled(
            match card {
                true => "Approve this merge?".into(),
                false => format!("Vote {name} {emoji} on this request?"),
            },
            theme::bright(),
        ),
        Line::styled(
            clip(&crate::needs::one_line(what.unwrap_or_default()), 58),
            theme::text(),
        ),
        Line::styled(
            format!(
                "{} › {} {}",
                n.topic,
                n.day.as_deref().unwrap_or("?"),
                n.source.as_deref().unwrap_or("?")
            ),
            theme::muted(),
        ),
        Line::styled(
            match card {
                true => "sends a 👍 to the merge card, signed by you: it merges".into(),
                false => format!("sends a {emoji} reaction to the note, signed by you"),
            },
            theme::faint(),
        ),
        Line::raw(""),
        Line::from(vec![
            Span::styled(" y ", theme::key()),
            Span::styled(" vote   ", theme::text()),
            Span::styled(" n ", theme::key()),
            Span::styled(" cancel", theme::text()),
        ]),
    ];
    // All of what it approves besides, never cut.
    if let Some(line) = also.and_then(|a| crate::reach::Reach::Also(a.clone()).line()) {
        let rows = wrap_plain(&line, 58).into_iter();
        lines.splice(2..2, rows.map(|l| Line::styled(l, theme::bright())));
    }
    let r = centered(area, 60, lines.len() as u16 + 2);
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(theme::rule())
                .style(Style::new().bg(theme::gray(1))),
        ),
        r,
    );
}

/// `f`: a letter chip over the start of every link on screen.
fn draw_hints(f: &mut Frame, app: &App) {
    let starts = app.link_starts();
    for ((rect, _), label) in starts.iter().zip(crate::links::hint_labels(starts.len())) {
        if !label.starts_with(&app.hint_typed) {
            continue;
        }
        let w = (label.width() as u16).min(f.area().right().saturating_sub(rect.x));
        f.render_widget(
            Paragraph::new(Span::styled(label, theme::key())),
            Rect { width: w, ..*rect },
        );
    }
}

/// The reading-width slider: the body's last column is a handle, and the
/// panes lay out in the width to its left.
fn slider(f: &mut Frame, app: &mut App, body: Rect) -> Rect {
    let max = body.width.saturating_sub(1);
    app.body_max = max;
    app.body_x = body.x;
    let w = app.read_width.map_or(max, |w| w.min(max));
    let handle = Rect {
        x: body.x + w,
        width: 1.min(body.width),
        ..body
    };
    let mid = handle.height / 2;
    let rows: Vec<Line> = (0..handle.height)
        .map(|r| {
            if r + 1 >= mid && r <= mid + 1 {
                let st = if app.dragging {
                    theme::bright()
                } else {
                    theme::muted()
                };
                Line::styled("┃", st)
            } else {
                Line::styled("│", theme::rule())
            }
        })
        .collect();
    f.render_widget(Paragraph::new(rows), handle);
    app.hits.push((handle, Hit::Handle));
    Rect { width: w, ..body }
}

// ---------- top bar ----------

fn draw_tabs(f: &mut Frame, app: &mut App, area: Rect) {
    let mut x = area.x;
    // The dot breathes while anything animates and rests bright otherwise.
    let level = if app.animating() {
        art::breath(app.tick)
    } else {
        23
    };
    let logo = Line::from(vec![
        Span::raw(" "),
        Span::styled("●", Style::new().fg(theme::gray(level))),
        Span::styled(" buzz ", theme::bright()),
    ]);
    let logo_w = logo.width() as u16;
    f.render_widget(
        Paragraph::new(logo),
        Rect {
            width: logo_w,
            ..area
        },
    );
    x += logo_w + 1;
    let msgs = app
        .current()
        .and_then(|c| app.store.channels.get(c))
        .map_or(0, |c| c.messages.len());
    let right = match app.conn {
        ConnState::Online => format!("{msgs} msgs  ● live "),
        ConnState::Connecting => format!(" {} connecting ", art::flight(app.tick, 3).trim()),
        ConnState::Offline => " ○ offline, retrying ".to_string(),
    };
    // Tabs get the whole row up to the count.
    let limit = area.x + area.width.saturating_sub(right.width() as u16 + 1);
    // Flags flash on a 600 ms beat.
    let on = (app.tick / 4).is_multiple_of(2);
    let states: Vec<crate::chanmode::Tab> = app
        .tabs
        .iter()
        .map(|c| app.chan_tab(&app.needs, c))
        .collect();
    app.flashing = states.iter().any(|t| t.flashes());
    let labels: Vec<(String, usize)> = app
        .tabs
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let ch = app.store.channels.get(id);
            let name = ch.map(channel_label).unwrap_or_else(|| "…".into());
            let state = states[i];
            // A running tab shows no unread count: its flag says enough.
            let running = state.mode == crate::chanmode::ChanMode::Running;
            let ch = ch.filter(|_| !running);
            let unread = ch.map_or(0, |c| c.unread.len());
            let mentions = ch.map_or(0, |c| {
                c.person_mentions(|pk| {
                    crate::needs::is_bot(&app.store, &app.agents, &app.checklists, pk)
                })
            });
            // Two fixed cells after the name, unread dot then spinner, so
            // tabs never change width as these come and go; a mention
            // count replaces the dot.
            let dot = if mentions > 0 {
                format!("@{mentions}")
            } else if unread > 0 {
                "•".into()
            } else {
                " ".into()
            };
            let spin = if app.agents.working(&app.store, id, None).is_empty() {
                " "
            } else {
                SPIN[app.tick as usize % SPIN.len()]
            };
            // Two columns always, so tabs keep their width as it flashes.
            let icon = state.icon(on).unwrap_or("  ");
            let label = if i < 9 {
                format!(" {} {icon} {name} {dot}{spin}", i + 1)
            } else {
                format!(" {icon} {name} {dot}{spin}")
            };
            (label, unread)
        })
        .collect();
    // Scroll the tab strip so the active tab is always on screen.
    let room = limit.saturating_sub(x) as usize;
    let mut start = 0;
    while start < app.active
        && labels[start..=app.active.min(labels.len().saturating_sub(1))]
            .iter()
            .map(|(l, _)| l.width() + 1)
            .sum::<usize>()
            + 2
            > room
    {
        start += 1;
    }
    if start > 0 {
        f.render_widget(
            Paragraph::new(Span::styled("…", theme::muted())),
            Rect {
                x,
                width: 1,
                ..area
            },
        );
        x += 2;
    }
    for (i, (label, unread)) in labels.into_iter().enumerate().skip(start) {
        let w = label.width() as u16;
        if x + w > limit {
            f.render_widget(
                Paragraph::new(Span::styled("…", theme::muted())),
                Rect {
                    x,
                    y: area.y,
                    width: 1,
                    height: 1,
                },
            );
            break;
        }
        let hue = theme::hue(&app.tabs[i]);
        let style = if i == app.active {
            theme::chip(hue)
        } else if unread > 0 {
            theme::tab_idle()
                .add_modifier(Modifier::BOLD)
                .fg(theme::ink(hue, 23))
        } else {
            theme::tab_idle()
        };
        let r = Rect {
            x,
            y: area.y,
            width: w,
            height: 1,
        };
        f.render_widget(Paragraph::new(Span::styled(label, style)), r);
        app.hits.push((r, Hit::Tab(i)));
        x += w + 1;
    }
    let style = if app.conn == ConnState::Online {
        theme::muted()
    } else {
        theme::bright()
    };
    f.render_widget(
        Paragraph::new(Span::styled(right, style)).right_aligned(),
        Rect {
            x: limit,
            width: area.width.saturating_sub(limit - area.x),
            ..area
        },
    );
}

/// One-cell braille spinner.
const SPIN: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

pub fn channel_label(c: &Channel) -> String {
    let n = if c.name.is_empty() {
        c.id.chars().take(8).collect()
    } else {
        c.name.clone()
    };
    if c.is_dm {
        format!("@{n}")
    } else {
        format!("#{n}")
    }
}

// ---------- message panes ----------

struct BlockOut {
    id: String,
    lines: Vec<Line<'static>>,
    /// (row offset inside block, rows, url, cols)
    image: Option<(u16, u16, String, u16)>,
    /// (row, column inside the block, width, link number, url): each piece
    /// of each link.
    links: Vec<(u16, u16, u16, usize, String)>,
    /// (row, continues the row above, its text's first and end column):
    /// the message text's rows, for drag-to-copy.
    text: Vec<(u16, bool, usize, usize)>,
}

fn time_label(at: u64) -> String {
    use chrono::{Local, TimeZone};
    let Some(t) = Local.timestamp_opt(at as i64, 0).single() else {
        return String::new();
    };
    relative_time(t, Local::now())
}

/// "just now", "4m ago", "2h 15m ago" for the last 12 hours, then a date.
fn relative_time<Tz: chrono::TimeZone>(t: chrono::DateTime<Tz>, now: chrono::DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    use chrono::Datelike;
    let mins = (now.clone() - t.clone()).num_minutes();
    match mins {
        m if m < 1 => "just now".into(),
        m if m < 60 => format!("{m}m ago"),
        m if m < 12 * 60 && m % 60 == 0 => format!("{}h ago", m / 60),
        m if m < 12 * 60 => format!("{}h {}m ago", m / 60, m % 60),
        _ if t.date_naive().year() == now.date_naive().year() => {
            t.format("%b %e %H:%M").to_string()
        }
        _ => t.format("%b %e %Y %H:%M").to_string(),
    }
}

/// "taskbot thinking ( ·.·)" for whoever is mid-turn, or None.
fn thinking_label(app: &App, names: &[String]) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    let face = art::THINK[(app.tick as usize / 2) % art::THINK.len()];
    Some(format!("{} thinking {face}", names.join(", ")))
}

fn message_block(
    app: &App,
    ch: &Channel,
    m: &Message,
    width: u16,
    selected: bool,
    show_replies: bool,
    latest: bool,
) -> BlockOut {
    let mut lines = vec![];
    let mut links = vec![];
    let mut text = vec![];
    let bar = if selected {
        Span::styled("▌", theme::bright())
    } else {
        Span::styled("▎", theme::rule())
    };
    let author = app.store.name_of(&m.author);
    let is_agent = app
        .store
        .profiles
        .get(&m.author)
        .is_some_and(|p| p.is_agent);
    let who = theme::name(&author);
    let mut head = vec![bar.clone(), Span::styled(author, who)];
    if is_agent {
        head.push(Span::styled(" ⚙", theme::faint()));
    }
    // Only beside agents: anyone can put a model tag on a message.
    if let Some(model) = m.model.as_deref().filter(|_| is_agent) {
        head.push(Span::styled(
            format!(" · {}", crate::model::short_model(model)),
            theme::muted(),
        ));
    }
    head.push(Span::styled(
        format!("  {}", time_label(m.created_at)),
        theme::faint(),
    ));
    // Agents answering this message: on the replies line when it has one,
    // else here, so a reply arriving doesn't shift anything twice.
    let working = if show_replies {
        thinking_label(app, &app.agents.working(&app.store, &ch.id, Some(&m.id)))
    } else {
        None
    };
    if ch.reply_count(&m.id) == 0 {
        if let Some(w) = &working {
            head.push(Span::styled(format!("  · {w}"), theme::bright()));
        }
    }
    if m.edited {
        head.push(Span::styled("  (edited)", theme::faint()));
    }
    if latest {
        head.push(Span::styled("  ◆ latest", theme::bright()));
    }
    lines.push(Line::from(head));
    let inner = width.saturating_sub(FRAME + 2).max(10) as usize;
    if m.deleted {
        lines.push(Line::from(vec![
            bar.clone(),
            Span::styled(
                "  message deleted",
                theme::faint().add_modifier(Modifier::ITALIC),
            ),
        ]));
    } else {
        let mention_names: Vec<String> = m
            .mentions
            .iter()
            .map(|pk| format!("@{}", app.store.name_of(pk)))
            .collect();
        // Attachments are drawn below, so drop their `![image](url)` lines.
        let body: String = m
            .content
            .split('\n')
            .filter(|l| {
                !m.media.iter().any(|x| {
                    l.trim().starts_with("![") && l.trim().ends_with(&format!("({})", x.url))
                })
            })
            .collect::<Vec<_>>()
            .join("\n");
        let body = if m.system { system_text(&body) } else { body };
        let name = |c: &str| {
            app.store
                .channels
                .get(c)
                .filter(|c| !c.name.is_empty())
                .map(|c| c.name.clone())
        };
        let signer = app.store.name_of(&m.author);
        let unasked = |rid: &str| app.store.pq_unasked_names(ch, &m.author, rid);
        let r = render_body(
            body.trim_end(),
            inner,
            &mention_names,
            &name,
            &signer,
            &unasked,
        );
        let top = lines.len();
        for (row, col, w, k) in r.at {
            links.push((
                (top + row) as u16,
                FRAME + col as u16,
                w as u16,
                k,
                r.urls[k].clone(),
            ));
        }
        for (i, (soft, lead, end)) in r.copy.into_iter().enumerate() {
            text.push(((top + i) as u16, soft, lead, end));
        }
        for l in r.lines {
            let mut spans = vec![bar.clone(), Span::raw("  ")];
            spans.extend(l.spans);
            lines.push(Line::from(spans));
        }
    }
    let mut image = None;
    if !m.deleted {
        for media in &m.media {
            if media.mime.starts_with("image/") && image.is_none() && app.picker.is_some() {
                let cols = THUMB_COLS.min(width.saturating_sub(FRAME + 2));
                let rows = crate::media::thumb_rows(media.dim, cols, THUMB_MAX_ROWS);
                image = Some((lines.len() as u16, rows, media.url.clone(), cols));
                let label = match app.media.images.get(&media.url) {
                    Some(Slot::Failed(e)) => format!("▒ image unavailable: {e}"),
                    Some(Slot::Ready(_)) => String::new(),
                    _ => format!("▒ loading image {}", art::flight(app.tick, 6).trim_start()),
                };
                for r in 0..rows {
                    let txt = if r == rows / 2 {
                        label.clone()
                    } else {
                        String::new()
                    };
                    lines.push(Line::from(vec![
                        bar.clone(),
                        Span::raw("  "),
                        Span::styled(txt, theme::faint()),
                    ]));
                }
            } else {
                let name = media.url.rsplit('/').next().unwrap_or("file");
                lines.push(Line::from(vec![
                    bar.clone(),
                    Span::styled(format!("  ▣ {} {name}", media.mime), theme::muted()),
                ]));
            }
        }
    }
    if let Some(rs) = app.store.reactions.get(&m.id) {
        if !rs.is_empty() {
            let mut spans = vec![bar.clone(), Span::raw("  ")];
            for r in rs {
                let mine = r.by.contains_key(&app.store.me);
                let style = if mine {
                    theme::badge()
                } else {
                    theme::tab_idle()
                };
                spans.push(Span::styled(format!(" {} {} ", r.emoji, r.by.len()), style));
                spans.push(Span::raw(" "));
            }
            lines.push(Line::from(spans));
        }
    }
    if show_replies {
        let n = ch.reply_count(&m.id);
        if n > 0 {
            let last = ch
                .replies
                .get(&m.id)
                .and_then(|r| r.last())
                .and_then(|id| ch.messages.get(id));
            let last_at = last
                .map(|l| l.created_at)
                .max(ch.summary_replies.get(&m.id).map(|s| s.1));
            let who = last
                .filter(|l| Some(l.created_at) == last_at)
                .map(|l| format!("{} ", app.store.name_of(&l.author)))
                .unwrap_or_default();
            let when = last_at
                .filter(|t| *t > 0)
                .map(|t| format!("  last {who}{}", time_label(t)))
                .unwrap_or_default();
            let fresh =
                crate::unread::new_replies(ch, &m.id, &app.store.me, &app.read, crate::sync::now())
                    .len();
            lines.push(Line::from(vec![
                bar.clone(),
                Span::styled(
                    format!("↳ {n} {}", if n == 1 { "reply" } else { "replies" }),
                    theme::text().add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if fresh > 0 {
                        format!(" ({fresh} new)")
                    } else {
                        String::new()
                    },
                    theme::bright().add_modifier(Modifier::BOLD),
                ),
                Span::styled(when, theme::faint()),
                Span::styled(
                    working.map(|w| format!("  · {w}")).unwrap_or_default(),
                    theme::bright(),
                ),
            ]));
        }
    }
    let name = app.store.name_of(&m.author);
    let mut out = frame(&name, lines, width, selected);
    out.push(Line::raw(""));
    BlockOut {
        id: m.id.clone(),
        lines: out,
        image,
        links,
        text,
    }
}

/// Header-rule layout: a bold initial, the first line (name, time, …),
/// then a dotted rule to the edge; the rest indented below. No fill. Each
/// line arrives as `[edge, maybe "  ", content…]`; the indent is dropped.
fn frame(name: &str, lines: Vec<Line<'static>>, width: u16, lit: bool) -> Vec<Line<'static>> {
    let hue = theme::hue(name);
    let edge = if lit {
        Span::styled("▌", Style::new().fg(theme::ink(hue, 23)))
    } else {
        Span::raw(" ")
    };
    let rest = |l: Line<'static>| {
        let mut s: Vec<Span> = l.spans.into_iter().skip(1).collect();
        if s.first()
            .is_some_and(|sp| sp.content == "  " || sp.content == " ")
        {
            s.remove(0);
        }
        s
    };
    let mut it = lines.into_iter();
    let initial: String = name.chars().next().unwrap_or('?').to_uppercase().collect();
    let mut top = vec![
        edge.clone(),
        Span::raw(" "),
        Span::styled(initial, theme::name(name)),
        Span::raw("  "),
    ];
    top.extend(rest(it.next().unwrap_or_default()));
    top.push(Span::raw(" "));
    let used: usize = top.iter().map(|sp| sp.content.width()).sum();
    top.push(Span::styled(
        "╌".repeat((width as usize).saturating_sub(used + 1)),
        Style::new().fg(theme::ink(hue, 6)),
    ));
    let mut out = vec![Line::from(top)];
    for l in it {
        let mut row = vec![edge.clone(), Span::raw("    ")];
        row.extend(rest(l));
        out.push(Line::from(row));
    }
    out
}

/// Columns before a message's content: edge, initial and spacing.
const FRAME: u16 = 5;

/// Blank an area for a popup. `Clear` alone leaves the terminal's own
/// background showing (e.g. a cream iTerm profile), so repaint ours.
fn clear(f: &mut Frame, area: Rect) {
    f.render_widget(Clear, area);
    f.render_widget(Block::new().style(Style::new().bg(theme::gray(0))), area);
}

/// Lays blocks out bottom-up and keeps the cursor block visible.
fn draw_blocks(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    pane: Pane,
    blocks: Vec<BlockOut>,
    cursor: Option<&str>,
    images: &mut Vec<(Rect, (String, u16, u16))>,
) {
    let heights: Vec<usize> = blocks.iter().map(|b| b.lines.len()).collect();
    let total: usize = heights.iter().sum();
    let h = area.height as usize;
    app.page = (h / 3).max(1);
    if pane == app.focus {
        app.blocks = blocks
            .iter()
            .map(|b| (b.id.clone(), b.lines.len()))
            .collect();
        app.pane_h = h;
    }
    let cur_idx = cursor.and_then(|c| blocks.iter().position(|b| b.id == c));
    // Default: newest at the bottom. With a cursor, scroll just enough.
    let mut top = total.saturating_sub(h);
    // The cursor has moved off the bell's landing: stop pinning it.
    if app
        .anchor
        .as_ref()
        .is_some_and(|(p, id)| *p == pane && Some(id.as_str()) != cursor)
    {
        app.anchor = None;
    }
    let anchored = |i: usize| {
        app.anchor
            .as_ref()
            .is_some_and(|(p, id)| *p == pane && *id == blocks[i].id)
    };
    if let Some(i) = cur_idx {
        let a: usize = heights[..i].iter().sum();
        let b = a + heights[i];
        if anchored(i) {
            // The bell's landing: this message at the top.
            top = a.min(top);
        }
        if b > top + h {
            top = b.saturating_sub(h);
        }
        if a < top {
            top = a;
        }
    }
    // The message under the cursor (the newest when following) is taller
    // than the pane: show the slice the pager offset asks for.
    let focus_idx =
        cur_idx.or_else(|| (cursor.is_none() && !blocks.is_empty()).then(|| blocks.len() - 1));
    let mut more = None;
    if pane == app.focus {
        app.tall = None;
    }
    if let Some(i) = focus_idx.filter(|&i| heights[i] > h) {
        let a: usize = heights[..i].iter().sum();
        let end = heights[i] - h;
        let id = &blocks[i].id;
        let off = match &app.peek {
            Some((p, o)) if p == id => (*o).min(end),
            // Following the newest shows its end; a picked one its start.
            _ if cur_idx.is_none() => end,
            _ => 0,
        };
        top = a + off;
        if pane == app.focus {
            app.tall = Some((id.clone(), heights[i], h, off));
        }
        more = Some((off, end - off));
    }
    if pane == app.focus {
        app.view_top = top;
    }
    let mut y = 0usize;
    for b in blocks {
        let bh = b.lines.len();
        let (start, end) = (y, y + bh);
        y = end;
        if end <= top || start >= top + h {
            continue;
        }
        let skip = top.saturating_sub(start);
        let row = area.y + (start + skip - top) as u16;
        let visible = (bh - skip).min(top + h - start - skip);
        let rect = Rect {
            x: area.x,
            y: row,
            width: area.width,
            height: visible as u16,
        };
        let lines: Vec<Line> = b.lines.into_iter().skip(skip).take(visible).collect();
        for (r, soft, lead, end) in b.text {
            let r = r as usize;
            if r < skip || r >= skip + visible {
                continue;
            }
            // Rows are [edge, indent, text…].
            let text = lines[r - skip]
                .spans
                .iter()
                .skip(2)
                .map(|s| s.content.as_ref())
                .collect();
            app.texts.push(crate::app::TextRow {
                x: area.x + FRAME,
                y: row + (r - skip) as u16,
                text,
                soft,
                lead,
                end,
                msg: b.id.clone(),
            });
        }
        f.render_widget(Paragraph::new(lines), rect);
        app.hits.push((rect, Hit::Message(pane, b.id.clone())));
        for (r, c, w, k, url) in b.links {
            let r = r as usize;
            if r < skip || r >= skip + visible || c >= area.width {
                continue;
            }
            app.links.push(crate::app::LinkHit {
                rect: Rect {
                    x: area.x + c,
                    y: row + (r - skip) as u16,
                    width: w.min(area.width - c),
                    height: 1,
                },
                url,
                key: (b.id.clone(), k),
            });
        }
        if let Some((off, rows, url, cols)) = b.image {
            let off = off as usize;
            // Only draw a picture when it is fully on screen.
            if off >= skip && off + rows as usize <= skip + visible {
                let r = Rect {
                    x: area.x + FRAME,
                    y: row + (off - skip) as u16,
                    width: cols,
                    height: rows,
                };
                let key = (url.clone(), cols, rows);
                if !app.media.encoded.contains_key(&key) {
                    app.actions
                        .push(crate::app::Action::EncodeImage(key.clone()));
                }
                images.push((r, key));
            }
        }
    }
    // On a tall message the left edge becomes a scroll bar: a dim track the
    // pane's height, lit for the slice on screen.
    if let Some((above, below)) = more {
        let bh = h + above + below;
        let thumb = (h * h / bh).max(1);
        let at = h.saturating_sub(thumb) * above / (above + below);
        let rows: Vec<Line> = (0..h)
            .map(|r| {
                let lit = r >= at && r < at + thumb;
                Line::styled("▌", if lit { theme::bright() } else { theme::rule() })
            })
            .collect();
        f.render_widget(
            Paragraph::new(rows),
            Rect {
                width: 1.min(area.width),
                ..area
            },
        );
    }
    // How much of a tall message is off screen, on the pane's edges.
    if let Some((above, below)) = more {
        for (n, arrow, y) in [
            (above, "↑", area.y),
            (below, "↓", area.y + area.height.saturating_sub(1)),
        ] {
            if n == 0 {
                continue;
            }
            let tag = format!(
                " {arrow} {n} more {} ",
                if n == 1 { "line" } else { "lines" }
            );
            let w = (tag.width() as u16).min(area.width);
            f.render_widget(
                Paragraph::new(Span::styled(tag, theme::badge())),
                Rect {
                    x: area.x + area.width - w,
                    y,
                    width: w,
                    height: 1,
                },
            );
        }
    }
}

fn draw_timeline(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    images: &mut Vec<(Rect, (String, u16, u16))>,
) {
    let Some(id) = app.current().map(str::to_string) else {
        draw_empty(f, app, area, "no channels yet. press s to pick sections.");
        return;
    };
    let focused = app.focus == Pane::Timeline;
    // No title row: the tab says which channel. The row above the
    // messages is the operator loop's status line, when there is one.
    draw_status(f, app, Rect { height: 1, ..area }, &id, true);
    let area = Rect {
        y: area.y + 1,
        height: area.height.saturating_sub(1),
        ..area
    };
    let Some(ch) = app.store.channels.get(&id) else {
        return;
    };
    if ch.timeline.is_empty() {
        let msg = if ch.loaded {
            art::EMPTY_LINES[(id.len() + ch.name.len()) % art::EMPTY_LINES.len()]
        } else {
            "loading…"
        };
        draw_empty(f, app, area, msg);
        return;
    }
    let cursor = app.selected.get(&id).cloned();
    let cursor_id = cursor.clone().or_else(|| ch.timeline.last().cloned());
    let latest = crate::unread::latest(ch);
    let start = ch.timeline.len().saturating_sub(400);
    let blocks: Vec<BlockOut> = ch.timeline[start..]
        .iter()
        .filter_map(|mid| ch.messages.get(mid))
        .map(|m| {
            let sel = focused
                && cursor_id.as_deref() == Some(m.id.as_str())
                && (cursor.is_some() || app.thread.is_none());
            let lit = latest.as_deref() == Some(m.id.as_str());
            message_block(app, ch, m, area.width, sel, true, lit)
        })
        .collect();
    draw_blocks(
        f,
        app,
        area,
        Pane::Timeline,
        blocks,
        cursor.as_deref(),
        images,
    );
}

fn draw_thread(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    images: &mut Vec<(Rect, (String, u16, u16))>,
) {
    let Some((ch_id, root)) = app.thread.clone() else {
        return;
    };
    let focused = app.focus == Pane::Thread;
    let Some(label) = app.store.channels.get(&ch_id).map(channel_label) else {
        return;
    };
    let working = app.thread.as_ref().and_then(|(ch, root)| {
        thinking_label(app, &app.agents.working(&app.store, ch, Some(root)))
    });
    let area = breadcrumb(f, app, area, &label, "thread", working);
    let Some(ch) = app.store.channels.get(&ch_id) else {
        return;
    };
    let mut ids = vec![root.clone()];
    ids.extend(ch.replies.get(&root).cloned().unwrap_or_default());
    let cursor = app.thread_selected.clone();
    let cursor_id = cursor.clone().or_else(|| ids.last().cloned());
    let blocks: Vec<BlockOut> = ids
        .iter()
        .filter_map(|mid| ch.messages.get(mid))
        .map(|m| {
            message_block(
                app,
                ch,
                m,
                area.width,
                focused && cursor_id.as_deref() == Some(m.id.as_str()),
                false,
                ids.last() == Some(&m.id),
            )
        })
        .collect();
    if blocks.is_empty() {
        draw_empty(f, app, area, "loading thread…");
        return;
    }
    draw_blocks(
        f,
        app,
        area,
        Pane::Thread,
        blocks,
        cursor.as_deref(),
        images,
    );
}

/// Breadcrumb for a view that has taken over the main pane:
/// `‹ #channel › thread`, the back arrow clickable, and a rule under it.
fn breadcrumb(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    channel: &str,
    leaf: &str,
    extra: Option<String>,
) -> Rect {
    let [t, rule, rest] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);
    let mut line = Line::from(vec![
        Span::styled(" ‹ ", theme::key()),
        Span::styled(format!(" {channel}"), theme::muted()),
        Span::styled("  ›  ", theme::faint()),
        Span::styled(leaf.to_string(), theme::bright()),
        Span::styled("    h ← esc back", theme::faint()),
    ]);
    if let Some(w) = extra {
        line.push_span(Span::styled(format!("    {w}"), theme::bright()));
    }
    f.render_widget(Paragraph::new(line), t);
    let back = Rect {
        width: (4 + channel.chars().count() as u16).min(t.width),
        ..t
    };
    app.hits.push((back, Hit::CloseThread));
    f.render_widget(
        Block::new()
            .borders(Borders::TOP)
            .border_style(theme::rule()),
        rule,
    );
    rest
}

/// The garden in the middle of an empty or loading screen. While loading
/// it grows; an empty screen shows it grown and still.
fn draw_empty(f: &mut Frame, app: &mut App, area: Rect, msg: &str) {
    let grow = msg.starts_with("loading");
    let since = match app.empty_prev.take() {
        Some((m, t)) if m == msg => t,
        _ => app.tick,
    };
    app.empty = Some((msg.to_string(), since));
    let grid = garden::frame(app.tick - since, grow);
    let mut lines: Vec<Line> = vec![];
    let pad = area.height.saturating_sub(garden::HEIGHT as u16 + 2) / 2;
    for _ in 0..pad {
        lines.push(Line::raw(""));
    }
    for row in grid {
        let spans: Vec<Span> = row
            .into_iter()
            .enumerate()
            .map(|(x, (c, part))| {
                let style = match part {
                    garden::Part::Bloom => theme::bright().fg(theme::ink(theme::nth(x / 5), 22)),
                    garden::Part::Bee => theme::bright(),
                    garden::Part::Bud => theme::text(),
                    garden::Part::Stem | garden::Part::Leaf => theme::muted(),
                    garden::Part::Ground => theme::rule(),
                    garden::Part::Empty => Style::new(),
                };
                Span::styled(c.to_string(), style)
            })
            .collect();
        lines.push(Line::from(spans).centered());
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(msg.to_string(), theme::faint()).centered());
    f.render_widget(Paragraph::new(lines), area);
}

// ---------- agents ----------

/// Full-screen agents view (`a`): one card per online agent. Working
/// agents are bright with a chip and spinner; idle ones fade back.
fn draw_agents(f: &mut Frame, app: &mut App, area: Rect) {
    let label = app
        .current()
        .and_then(|c| app.store.channels.get(c))
        .map(channel_label)
        .unwrap_or_default();
    let area = breadcrumb(f, app, area, &label, "agents", None);
    let area = draw_usage(f, app, area);
    let here = app.current().map(str::to_string);
    let rows = app.agents.rows(&app.store, here.as_deref());
    if rows.is_empty() {
        draw_empty(f, app, area, "none of your agents are online");
        return;
    }
    app.agents_cursor = app.agents_cursor.min(rows.len() - 1);
    let picked = app.agents_cursor;
    // Tool calls go in a right-hand column when there is room.
    let split = area.width >= 90;
    let right_w = if split { area.width / 3 } else { 0 };
    let left_w = area.width.saturating_sub(right_w + 2 + FRAME) as usize;
    let mut y = area.y + 1;
    for (i, r) in rows.into_iter().enumerate() {
        let edge = if r.busy {
            Span::styled("▌", theme::bright())
        } else {
            Span::styled("▎", theme::rule())
        };
        let name_style = if r.busy {
            theme::name(&r.name)
        } else {
            theme::muted().add_modifier(Modifier::BOLD)
        };
        let mut head = vec![
            edge.clone(),
            Span::raw(" "),
            Span::styled(r.name.clone(), name_style),
            Span::raw("  "),
        ];
        if r.busy {
            head.push(Span::styled(" WORKING ", theme::badge()));
            head.push(Span::styled(
                format!(" {}", SPIN[app.tick as usize % SPIN.len()]),
                theme::bright(),
            ));
        } else {
            head.push(Span::styled("[ IDLE ]", theme::faint()));
        }
        if i == picked {
            head.push(Span::styled("  r reset", theme::muted()));
        }
        let mut left = vec![Line::from(head)];
        let mut place = vec![];
        if let Some(s) = r.secs {
            place.push(format!("{s}s"));
        }
        if let Some(ch) = r.channel.as_ref().and_then(|c| app.store.channels.get(c)) {
            let mut p = channel_label(ch);
            if let Some(m) = r
                .thread
                .as_ref()
                .and_then(|t| app.store.find_message(t))
                .map(|(_, m)| m)
            {
                let first = m.content.lines().next().unwrap_or("");
                p.push_str(&format!(" › thread: {first}"));
            }
            place.push(p);
        }
        if let Some(c) = &r.elsewhere {
            let label = app
                .store
                .channels
                .get(c)
                .map(channel_label)
                .unwrap_or_else(|| "another channel".into());
            place.push(format!("working in {label}"));
        }
        if place.is_empty() {
            place.push("idle".into());
        }
        left.push(Line::from(vec![
            edge.clone(),
            Span::raw(" "),
            Span::styled(
                clip(&place.join(" · "), left_w),
                if r.busy {
                    theme::text()
                } else {
                    theme::faint()
                },
            ),
        ]));
        if !r.thought.is_empty() {
            left.push(Line::from(vec![
                edge.clone(),
                Span::raw(" "),
                Span::styled(clip(&r.thought, left_w), theme::muted()),
            ]));
        }
        let mut right: Vec<Line> = r
            .recent
            .iter()
            .take(3)
            .map(|a| {
                Line::styled(
                    format!(
                        "▸ {}",
                        clip(a, (right_w as usize).max(left_w).saturating_sub(4))
                    ),
                    if r.busy {
                        theme::text()
                    } else {
                        theme::faint()
                    },
                )
            })
            .collect();
        if let Some(c) = &r.context {
            right.push(Line::styled(format!("ctx {c}"), theme::muted()));
        }
        if let Some(t) = &r.last_turn {
            right.push(Line::styled(t.clone(), theme::faint()));
        }
        if !split {
            for l in right.drain(..) {
                let mut spans = vec![edge.clone(), Span::raw(" ")];
                spans.extend(l.spans);
                left.push(Line::from(spans));
            }
        }
        while left.len() < right.len() + 1 {
            left.push(Line::from(edge.clone()));
        }
        // The header row holds the head; keep the columns level.
        right.insert(0, Line::raw(""));
        let left = frame(&r.name, left, area.width, r.busy || i == picked);
        let h = left.len() as u16;
        if y + h > area.bottom() {
            break;
        }
        let card = Rect {
            x: area.x,
            y,
            width: area.width,
            height: h,
        };
        f.render_widget(Paragraph::new(left), card);
        if split {
            f.render_widget(
                Paragraph::new(right),
                Rect {
                    x: area.right().saturating_sub(right_w),
                    width: right_w.saturating_sub(1),
                    ..card
                },
            );
        }
        y += h + 1;
    }
}

/// The Claude usage block on top of the agents screen: one row per
/// subscription with how old the reading is (red `stale` past 20 minutes),
/// then its 5-hour and weekly bars (green, amber from 80%, red at the limit)
/// and when each resets, and a second row when the last check failed. It
/// takes at most half the area; rows that don't fit are counted. Returns
/// the area left below it; nothing is drawn until a record exists.
fn draw_usage(f: &mut Frame, app: &App, area: Rect) -> Rect {
    use crate::usage::{WARN_PERCENT, duration, is_stale, view};
    use buzz_vim_core::control::Health;
    let records = app.usage.records();
    // The heading and one row, out of half the area (the gap below is extra).
    let room = (area.height / 2).saturating_sub(1) as usize;
    if records.is_empty() || room < 2 {
        return area;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let color = |h| Style::new().fg(control::health_color(h));
    let label_w = records
        .iter()
        .map(|r| r.label.width())
        .max()
        .unwrap_or(0)
        .clamp(6, 18);
    // "stale 23h" / "59m ago"
    const AGE_W: usize = 9;
    // The age sits right after the label, so a narrow screen cuts the
    // weekly reset, never the stale mark. Each window: name 5, bar,
    // " limit" 6, " in 23h 59m  " 13.
    let fixed = 2 + label_w + 2 + AGE_W + 2;
    let bar_w = ((area.width as usize).saturating_sub(fixed + 2 * 24) / 2).clamp(3, 20);
    let window = |name: &str, w: &crate::usage::Window| -> Vec<Span<'static>> {
        let v = view(w, now);
        let tone = if v.at_limit {
            Health::Page
        } else if v.percent.is_some_and(|p| p >= WARN_PERCENT) {
            Health::Warn
        } else {
            Health::Ok
        };
        let fill = v
            .percent
            .map_or(0, |p| (p as usize * bar_w).div_ceil(100).min(bar_w));
        let pct = match (v.at_limit, v.percent) {
            (true, _) => "limit".to_string(),
            (false, Some(p)) => format!("{p}%"),
            (false, None) => "–".to_string(),
        };
        let reset = v
            .resets_in
            .map_or(String::new(), |s| format!("in {}", duration(s)));
        vec![
            Span::styled(format!("{name:<5}"), theme::muted()),
            Span::styled("█".repeat(fill), color(tone)),
            Span::styled("░".repeat(bar_w - fill), theme::faint()),
            Span::styled(
                format!(" {pct:>5}"),
                if v.at_limit {
                    color(Health::Page).add_modifier(Modifier::BOLD)
                } else {
                    theme::text()
                },
            ),
            Span::styled(format!(" {reset:<10}  "), theme::faint()),
        ]
    };
    let mut lines = vec![Line::from(vec![
        Span::raw("  "),
        Span::styled("Claude usage", theme::bright()),
    ])];
    let total = records.len();
    for (i, r) in records.into_iter().enumerate() {
        // While more records follow this one, keep a line for "+N more".
        let left = total - i;
        let need = if left > 1 { 2 } else { 1 };
        if lines.len() + need > room {
            lines.push(Line::styled(format!("  +{left} more"), theme::faint()));
            break;
        }
        let label = if r.label.width() <= label_w {
            r.label.clone()
        } else {
            clip(&r.label, label_w)
        };
        let age = duration(now.saturating_sub(r.checked_at));
        let mut spans = vec![
            Span::raw("  "),
            Span::styled(pad_to(&label, label_w), theme::text()),
            Span::raw("  "),
            if is_stale(r, now) {
                Span::styled(pad_to(&format!("stale {age}"), AGE_W), color(Health::Page))
            } else {
                Span::styled(pad_to(&format!("{age} ago"), AGE_W), theme::faint())
            },
            Span::raw("  "),
        ];
        spans.extend(window("5h", &r.five_hour));
        spans.extend(window("week", &r.seven_day));
        lines.push(Line::from(spans));
        // The failure line only when it leaves room for what follows.
        if let Some(e) = &r.error {
            if lines.len() + need <= room {
                let indent = 4 + label_w;
                lines.push(Line::from(vec![
                    Span::raw(" ".repeat(indent)),
                    Span::styled(
                        clip(
                            &format!("last check failed: {e}"),
                            (area.width as usize).saturating_sub(indent),
                        ),
                        color(Health::Page),
                    ),
                ]));
            }
        }
    }
    let h = lines.len() as u16;
    f.render_widget(Paragraph::new(lines), Rect { height: h, ..area });
    Rect {
        y: area.y + h + 1,
        height: area.height - h - 1,
        ..area
    }
}

// ---------- operator loop ----------

fn ago(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h{:02}m", secs / 3600, secs % 3600 / 60),
        _ => format!("{}d", secs / 86_400),
    }
}

/// The creators of a contested channel's lists, by name.
fn contested_names(app: &App, creators: &[String]) -> String {
    creators
        .iter()
        .map(|c| app.store.name_of(c))
        .collect::<Vec<_>>()
        .join(", ")
}

/// One channel's status line: mode, the watcher's state (and the ping it
/// sent, as a link), item counts, crashes today. Nothing when the channel
/// has no list, no watcher and no crashes.
fn draw_status(f: &mut Frame, app: &mut App, row: Rect, channel: &str, hint: bool) {
    let now = crate::sync::now();
    let sum = app
        .checklists
        .summary(channel, crate::checklist::local_midnight(now));
    let flags = app.flagged_tabs(&app.needs).len();
    // The channel's Claude subscription (`B`), at the right end; the
    // summary gets the rest of the row so it never writes over it.
    let mut row = row;
    if row.height > 0 {
        if let Some(s) = app.subscriptions.status(channel) {
            let label = format!("  {s}{} ", if hint { "  B" } else { "" });
            let w = (label.width() as u16).min(row.width);
            f.render_widget(
                Paragraph::new(Line::styled(label, theme::muted())),
                Rect {
                    x: row.right() - w,
                    width: w,
                    ..row
                },
            );
            row.width -= w;
        }
    }
    // The highest open ask in #control, colored by its level.
    let ask = crate::needs::top_ask(&app.needs);
    if row.height == 0 || (sum.is_empty() && flags == 0 && ask.is_none()) {
        return;
    }
    let sep = || Span::styled("  ·  ", theme::faint());
    // ⚑ N: the flagged tabs; `!` goes through them.
    let flag = |spans: &mut Vec<Span<'static>>| {
        if flags > 0 {
            spans.push(Span::styled(format!("⚑ {flags}"), theme::bright()));
        }
        if let Some(l) = ask {
            use crate::control::{AskLevel, Health};
            let style = match l {
                AskLevel::Hurting => Style::new().fg(control::health_color(Health::Page)),
                AskLevel::Waiting => Style::new().fg(control::health_color(Health::Warn)),
                AskLevel::Fyi => theme::muted(),
            };
            let gap = if flags > 0 { "  " } else { "" };
            spans.push(Span::styled(format!("{gap}ask: {}", l.label()), style));
        }
    };
    if sum.is_empty() {
        let mut spans = vec![Span::raw(" ")];
        flag(&mut spans);
        if hint && flags > 0 {
            spans.push(Span::styled("  need you · ! next", theme::faint()));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), row);
        return;
    }
    let mut spans = vec![Span::raw(" ")];
    if !sum.contested.is_empty() {
        // No list shows until the owner picks a driver.
        spans.push(Span::styled(
            format!("contested: {}", contested_names(app, &sum.contested)),
            theme::bright(),
        ));
    }
    match sum.mode {
        Some(crate::checklist::Mode::Running) => {
            spans.push(Span::styled(" RUNNING ", theme::badge()))
        }
        Some(m) => spans.push(Span::styled(format!("[ {} ]", m.label()), theme::muted())),
        None if !sum.contested.is_empty() => {}
        None => spans.push(Span::styled("no list", theme::faint())),
    }
    let mut link = None;
    if let Some(w) = &sum.watch {
        use crate::checklist::WatchState;
        spans.push(sep());
        let (glyph, style) = match w.state {
            WatchState::Working => (SPIN[app.tick as usize % SPIN.len()], theme::bright()),
            WatchState::Stalled => ("⚠", theme::bright()),
            WatchState::WaitingOnLucian | WatchState::WaitingOnRelease => ("⚑", theme::bright()),
            _ => ("○", theme::muted()),
        };
        let since = w
            .since
            .map(|t| format!(" {}", ago(now.saturating_sub(t))))
            .unwrap_or_default();
        spans.push(Span::styled(
            format!("{glyph} {}{since}", w.state.label()),
            style,
        ));
        if let Some(url) = &sum.ping_link {
            spans.push(Span::raw("  "));
            let x = row.x + Line::from(spans.clone()).width() as u16;
            let label = "ping ↗";
            link = Some((x, label.width() as u16, url.clone()));
            spans.push(Span::styled(label, theme::key()));
        }
    }
    let total = sum.open + sum.done;
    if total > 0 {
        spans.push(sep());
        spans.push(Span::styled(format!("{} open", sum.open), theme::text()));
        spans.push(Span::styled(
            format!(" · {} done", sum.done),
            theme::muted(),
        ));
    }
    if sum.crashes_today > 0 {
        spans.push(sep());
        let n = sum.crashes_today;
        spans.push(Span::styled(
            format!("✖ {n} crash{} today", if n == 1 { "" } else { "es" }),
            theme::bright(),
        ));
    }
    if flags > 0 || ask.is_some() {
        spans.push(Span::raw("   "));
        flag(&mut spans);
    }
    if hint && total > 0 {
        spans.push(Span::styled("    c checklist", theme::faint()));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), row);
    if let Some((x, w, url)) = link {
        if x + w <= row.right() {
            app.links.push(crate::app::LinkHit {
                rect: Rect { x, width: w, ..row },
                url,
                key: ("status".into(), 0),
            });
        }
    }
}

/// The checklist pane (`c`): the channel's items in order, the picked
/// one's details and evidence beside or under them.
fn draw_checklist(f: &mut Frame, app: &mut App, area: Rect) {
    use crate::checklist::{BigState, Status};
    let Some(channel) = app.current().map(str::to_string) else {
        return;
    };
    let label = app
        .store
        .channels
        .get(&channel)
        .map(channel_label)
        .unwrap_or_default();
    let area = breadcrumb(f, app, area, &label, "checklist", None);
    draw_status(f, app, Rect { height: 1, ..area }, &channel, false);
    let area = Rect {
        y: area.y + 2,
        height: area.height.saturating_sub(2),
        ..area
    };
    let header = app.checklists.header(&channel);
    let items = app.checklists.items(&channel);
    if items.is_empty() && header.is_none() {
        draw_empty(
            f,
            app,
            area,
            "no checklist in this channel. agents start one with buzz checklist init",
        );
        return;
    }
    let mut top: Vec<Line> = vec![];
    if let Some(h) = &header {
        let mut l = vec![Span::styled(format!(" {}", h.title), theme::bright())];
        let r = &h.resume;
        let resume: Vec<&str> = [r.branch.as_str(), r.worktree.as_str(), r.worklog.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        if !resume.is_empty() {
            l.push(Span::styled(
                format!("   {}", resume.join(" · ")),
                theme::faint(),
            ));
        }
        top.push(Line::from(l));
        top.push(Line::raw(""));
    }
    let top_h = top.len() as u16;
    f.render_widget(
        Paragraph::new(top),
        Rect {
            height: top_h,
            ..area
        },
    );
    let area = Rect {
        y: area.y + top_h,
        height: area.height.saturating_sub(top_h),
        ..area
    };
    if items.is_empty() {
        draw_empty(f, app, area, "no items yet");
        return;
    }
    app.checklist_cursor = app.checklist_cursor.min(items.len() - 1);
    let cur = app.checklist_cursor;
    // Details beside the list when there's room, under it otherwise.
    let wide = area.width >= 100;
    let (list, detail) = if wide {
        let [l, _, d] = Layout::horizontal([
            Constraint::Percentage(48),
            Constraint::Length(2),
            Constraint::Min(0),
        ])
        .areas(area);
        (l, d)
    } else {
        let rows = (items.len() as u16 + 1).min(area.height / 2).max(3);
        let [l, d] = Layout::vertical([Constraint::Length(rows), Constraint::Min(0)]).areas(area);
        (l, d)
    };
    let rows = list.height as usize;
    app.checklist_rows = rows;
    let first = cur.saturating_sub(rows.saturating_sub(1));
    let now = crate::sync::now();
    let done_label = |it: &crate::checklist::Item| {
        it.done_at
            .map(|t| crate::checklist::done_label(t, now))
            .unwrap_or_default()
    };
    let mut lines = vec![];
    for (i, it) in items.iter().enumerate().skip(first).take(rows) {
        let (mark, st) = match it.status {
            // No parking (lucian 2026-10-20): a legacy parked item is open.
            Status::Open | Status::Parked => ("○", theme::text()),
            Status::Done => ("✓", theme::muted()),
        };
        // The release marker leads the line (lucian 2026-10-21).
        let lead = if it.release { "release " } else { "" };
        // Sub-items sit indented under their big item.
        let indent = if it.parent.is_some() { "   " } else { "" };
        let mut tail = String::new();
        if it.missing_evidence() {
            tail.push_str("  ⚠ no evidence");
        }
        if let Some(st) = it
            .state
            .filter(|s| !matches!(s, BigState::Open | BigState::Done))
        {
            tail.push_str(&format!("  {}", st.label()));
        }
        if it.trip {
            tail.push_str("  re-plan due");
        }
        let started = it.started_label(now);
        if !started.is_empty() {
            tail.push_str(&format!("  {started}"));
        }
        // Done items sink below the open ones, newest tick first; each
        // shows when it was ticked (lucian 2026-10-21).
        let done_at = done_label(it);
        if !done_at.is_empty() {
            tail.push_str(&format!("  {done_at}"));
        }
        let room =
            (list.width as usize).saturating_sub(tail.width() + lead.width() + indent.len() + 5);
        let row_style = if i == cur { theme::tab_active() } else { st };
        lines.push(Line::from(vec![
            Span::styled(format!(" {indent}{mark} "), row_style),
            Span::styled(
                lead,
                match (i == cur, it.status) {
                    (true, _) => row_style,
                    (false, Status::Done) => theme::faint(),
                    _ => theme::bright(),
                },
            ),
            Span::styled(clip(&it.text, room), row_style),
            Span::styled(tail, if i == cur { row_style } else { theme::faint() }),
        ]));
        app.hits.push((
            Rect {
                y: list.y + (i - first) as u16,
                height: 1,
                ..list
            },
            Hit::ChecklistItem(i),
        ));
    }
    f.render_widget(Paragraph::new(lines), list);
    // The picked item.
    let it = &items[cur];
    let w = detail.width.saturating_sub(2) as usize;
    let mut d: Vec<Line> = vec![];
    if !wide {
        d.push(Line::styled(
            "─".repeat(detail.width as usize),
            theme::rule(),
        ));
    }
    for l in wrap_plain(&it.text, w) {
        d.push(Line::styled(format!(" {l}"), theme::bright()));
    }
    let mut meta = vec![match (it.state, it.status) {
        (Some(st), _) if st != BigState::Done => st.label().to_string(),
        (_, Status::Done) => format!("done {}", done_label(it)),
        _ => "open".to_string(),
    }];
    let started = it.started_label(now);
    if !started.is_empty() {
        meta.push(started);
    }
    if it.trip {
        meta.push("re-plan due".into());
    }
    if let Some(n) = it.size {
        meta.push(format!("size {n}"));
    }
    if it.release {
        meta.push("release: needs lucian".into());
    }
    if let Some(s) = &it.standing {
        meta.push(format!("standing ({s})"));
    }
    meta.push(format!("by {}", app.store.name_of(&it.creator)));
    if it.signer != it.creator {
        meta.push(format!("edited by {}", app.store.name_of(&it.signer)));
    }
    meta.push(format!(
        "{} ago",
        ago(crate::sync::now().saturating_sub(it.updated_at))
    ));
    d.push(Line::styled(
        format!(" {}", meta.join(" · ")),
        theme::muted(),
    ));
    // Evidence: msg and url entries are links (click, or f).
    let mut ev_links = vec![];
    if !it.evidence.is_empty() {
        d.push(Line::raw(""));
        d.push(Line::styled(" evidence", theme::faint()));
        for e in &it.evidence {
            let link = crate::checklist::evidence_link(&channel, e);
            let text = clip(e, w.saturating_sub(2));
            if let Some(url) = link {
                ev_links.push((d.len() as u16, text.width() as u16, url));
            }
            d.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(text, theme::text()),
            ]));
        }
    } else if it.missing_evidence() {
        d.push(Line::styled(" ⚠ ticked without evidence", theme::bright()));
    }
    if !it.details.trim().is_empty() {
        d.push(Line::raw(""));
        for l in render_markdown_links(&it.details, w, &[], &|_| None).lines {
            let mut spans = vec![Span::raw(" ")];
            spans.extend(l.spans);
            d.push(Line::from(spans));
        }
    }
    // A sub-item's notes (handoffs), oldest first.
    for n in &it.notes {
        d.push(Line::raw(""));
        d.push(Line::styled(
            format!(
                " note · {} · {}",
                app.store.name_of(&n.author),
                crate::checklist::done_label(n.at, now)
            ),
            theme::faint(),
        ));
        for l in render_markdown_links(&n.content, w, &[], &|_| None).lines {
            let mut spans = vec![Span::raw(" ")];
            spans.extend(l.spans);
            d.push(Line::from(spans));
        }
    }
    let h = detail.height;
    for (row, width, url) in ev_links.into_iter().filter(|(r, _, _)| *r < h) {
        app.links.push(crate::app::LinkHit {
            rect: Rect {
                x: detail.x + 3,
                y: detail.y + row,
                width: width.min(detail.width.saturating_sub(3)),
                height: 1,
            },
            url,
            key: (format!("ev:{}", it.id), row as usize),
        });
    }
    f.render_widget(Paragraph::new(d), detail);
}

/// The Q box: a question for the agent in #quick, over everything.
fn draw_quick(f: &mut Frame, app: &mut App, area: Rect) {
    let l = &app.loop_;
    let title = format!(" Q · ask {} in #{} ", l.quick_agent, l.quick_channel);
    let here = app
        .quick_here()
        .and_then(|c| app.store.channels.get(c))
        .map(channel_label)
        .unwrap_or_default();
    let head = if app.quick_include {
        Line::from(vec![
            Span::styled(" + ", theme::badge()),
            Span::styled(
                format!(
                    " {here}: its id, link and latest {} messages",
                    crate::quick::RECENT
                ),
                theme::bright(),
            ),
        ])
    } else {
        let add = if here.is_empty() {
            String::new()
        } else {
            format!("  ^q again: + {here}")
        };
        Line::styled(
            format!(" a new thread in #{}.{add}", l.quick_channel),
            theme::faint(),
        )
    };
    let short = [
        ("⏎", "send"),
        (
            "^q",
            if app.quick_include {
                "drop channel"
            } else {
                "+ channel"
            },
        ),
        ("⇧⏎", "new line"),
        ("esc", "close"),
    ];
    draw_box(
        f,
        area,
        title,
        head,
        &app.quick_draft,
        "type your question",
        &short,
    );
}

/// The pq box: the label prompt, the secret (masked), the last look before
/// sealing, and what an opened message held.
fn draw_pq(f: &mut Frame, app: &mut App, area: Rect) {
    use crate::pqbox::PqBox;
    let Some(b) = &app.pq else { return };
    let (title, lines) = match b {
        PqBox::Ask(d) => {
            let head = Line::styled(
                " posts a pq REQUEST here; the key stays in pq's inbox",
                theme::faint(),
            );
            let short = [("⏎", "ask"), ("esc", "close")];
            return draw_box(
                f,
                area,
                " ask for a secret ".into(),
                head,
                d,
                "what is it for?",
                &short,
            );
        }
        PqBox::Answer { to, input, file } => {
            let label = to.req.shown_label();
            let who = app.store.name_of(&to.asker);
            let head = Line::styled(format!(" {who} asks for: {label}"), theme::bright());
            let short = [
                ("⏎", "next"),
                (
                    "⇥",
                    if *file {
                        "type it instead"
                    } else {
                        "send a file"
                    },
                ),
                ("esc", "close"),
            ];
            if *file {
                return draw_box(
                    f,
                    area,
                    " send a file ".into(),
                    head,
                    input,
                    "path to the file",
                    &short,
                );
            }
            // Never on screen: one * per character, lines kept.
            let masked = crate::draft::Draft {
                text: input
                    .text
                    .chars()
                    .map(|c| if c == '\n' { c } else { '*' })
                    .collect(),
                cursor: input.text[..input.cursor].chars().count(),
                ..Default::default()
            };
            return draw_box(
                f,
                area,
                " send a secret ".into(),
                head,
                &masked,
                "type or paste it",
                &short,
            );
        }
        PqBox::Confirm { to, data, name } => {
            let who = app.store.name_of(&to.asker);
            (
                " seal and send this? ".to_string(),
                vec![
                    Line::styled(
                        format!(" for    {who}: {}", to.req.shown_label()),
                        theme::text(),
                    ),
                    Line::styled(
                        format!(
                            " file   {} · {}",
                            pq::display_text(name),
                            crate::clip::human_size(data.len())
                        ),
                        theme::bright(),
                    ),
                    Line::styled(
                        " goes to the request's thread, sealed to its key",
                        theme::faint(),
                    ),
                    Line::raw(""),
                    Line::styled(" y ⏎  seal and send     n esc  cancel", theme::tab_active()),
                ],
            )
        }
        PqBox::Opened { name, data, .. } => {
            let mut lines = vec![Line::styled(
                format!(
                    " {name} · {} · the key burns on close",
                    crate::clip::human_size(data.len())
                ),
                theme::bright(),
            )];
            lines.push(Line::raw(""));
            match std::str::from_utf8(data) {
                Ok(t) => {
                    let rows: Vec<String> = t
                        .lines()
                        .flat_map(|l| wrap_cols(&l.replace('\t', "    "), 70))
                        .collect();
                    for l in rows.iter().take(12) {
                        lines.push(Line::styled(format!(" {l}"), theme::text()));
                    }
                    if rows.len() > 12 {
                        let more = format!(" … {} more lines (y copies all)", rows.len() - 12);
                        lines.push(Line::styled(more, theme::faint()));
                    }
                }
                Err(_) => lines.push(Line::styled(" not text; s saves it", theme::faint())),
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                " y copy   s save   esc close (burns the key)",
                theme::tab_active(),
            ));
            (" opened ".to_string(), lines)
        }
    };
    let r = centered(area, 76, lines.len() as u16 + 2);
    clear(f, r);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::bright())
        .title(Span::styled(title, theme::bright()));
    let inner = block.inner(r);
    f.render_widget(block, r);
    f.render_widget(Paragraph::new(lines), inner);
}

/// A box over everything for a short text: a line saying where it goes,
/// the text, and its keys.
fn draw_box(
    f: &mut Frame,
    area: Rect,
    title: String,
    head: Line<'static>,
    d: &crate::draft::Draft,
    placeholder: &str,
    short: &[(&str, &str)],
) {
    let w = 76.min(area.width.saturating_sub(2));
    let cols = (w as usize).saturating_sub(4).max(4);
    let text_rows = d
        .text
        .split('\n')
        .map(|l| wrap_cols(&crate::draft::expand_tabs(l), cols).len())
        .sum::<usize>()
        .clamp(1, 8) as u16;
    let r = centered(area, w, text_rows + 6);
    clear(f, r);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::bright())
        .title(Span::styled(title, theme::bright()));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let mut lines = vec![head];
    lines.push(Line::raw(""));
    let text_top = inner.y + lines.len() as u16;
    if d.text.is_empty() {
        lines.push(Line::styled(format!(" {placeholder}"), theme::faint()));
    } else {
        for l in d.text.split('\n') {
            for l in wrap_cols(&crate::draft::expand_tabs(l), cols) {
                lines.push(Line::styled(format!(" {l}"), theme::text()));
            }
        }
    }
    let (cl, cc) = d.cursor_line_col();
    let cl = d
        .text
        .split('\n')
        .take(cl)
        .map(|l| wrap_cols(&crate::draft::expand_tabs(l), cols).len())
        .sum::<usize>()
        + cc / cols;
    let cc = cc % cols;
    let skip = (cl + 1).saturating_sub(text_rows as usize);
    let head: Vec<Line> = lines.drain(..2).collect();
    let body: Vec<Line> = lines
        .into_iter()
        .skip(skip)
        .take(text_rows as usize)
        .collect();
    let mut all = [head, body].concat();
    while all.len() < 2 + text_rows as usize + 1 {
        all.push(Line::raw(""));
    }
    // The footer has the long forms; here, what fits in the box.
    let mut legend = vec![Span::raw(" ")];
    for (i, (k, what)) in short.iter().enumerate() {
        legend.push(Span::styled(format!(" {k} "), theme::chip(theme::nth(i))));
        legend.push(Span::styled(format!(" {what}  "), theme::muted()));
    }
    all.push(Line::from(legend));
    f.render_widget(Paragraph::new(all), inner);
    f.set_cursor_position((
        (inner.x + 1 + cc as u16).min(inner.right().saturating_sub(1)),
        (text_top + cl.saturating_sub(skip) as u16).min(inner.bottom().saturating_sub(1)),
    ));
}

// ---------- routing ----------

fn channel_name(app: &App, channel: &str) -> String {
    app.store
        .channels
        .get(channel)
        .map(channel_label)
        .unwrap_or_else(|| format!("#{}", channel.chars().take(8).collect::<String>()))
}

/// The stop message's (author, text) when we hold it.
fn stop_message(app: &App, d: &crate::routing::Decision) -> Option<(String, String)> {
    let (_, m) = app.store.find_message(d.stop.as_deref()?)?;
    Some((app.store.name_of(&m.author), m.content.clone()))
}

fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// Word-wrap plain text at `w` columns (a word longer than that gets its
/// own row).
fn wrap_words(s: &str, w: usize) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    for word in s.split_whitespace() {
        if !cur.is_empty() && cur.width() + 1 + word.width() > w {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}

/// Columns per strip on the trunk: width follows the count, at least one
/// each, about `room` in all.
fn strip_widths(counts: &[usize], room: usize) -> Vec<usize> {
    let total: usize = counts.iter().sum::<usize>().max(1);
    counts
        .iter()
        .map(|c| ((c * room + total / 2) / total).max(1))
        .collect()
}

/// The routing view (`w`): the approved pipeline in text. One coloured
/// strip per exit stream runs down the trunk and peels right at its check
/// into its card; the checks are quiet captions with the remainder folded
/// in; the totals bar closes it. Enter on a card or an outcome line
/// samples a real decision from it; Enter again is its Why.
fn draw_routing(f: &mut Frame, app: &mut App, area: Rect) {
    use crate::routing::{self, Lane, Node, Outcome, Pick, Window};
    let now = crate::sync::now();
    let ds = app.routing_decisions();
    let picked = app.routing_picked(&ds);
    if let (Some(_), Some(d)) = (app.routing_why, &picked) {
        return draw_why(f, app, area, d);
    }
    // The sample aged out of the window (or its card emptied): back to the
    // diagram, so the keys act on what's drawn.
    if picked.is_none() {
        app.routing_sample = None;
        app.routing_why = None;
    }
    let win = app.routing_window;
    let p = routing::pipeline(&ds, now, win);
    let [title, rule, body] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);
    let mut t = vec![Span::styled(" ⤳ routing  ", theme::bright())];
    for w in Window::ALL {
        let st = if w == win {
            theme::tab_active()
        } else {
            theme::faint()
        };
        t.push(Span::styled(format!(" {} ", w.label()), st));
    }
    t.push(Span::styled(
        format!("   {} in {}", routing::stops(p.total), win.label()),
        theme::muted(),
    ));
    let keys = if app.routing_sample.is_some() {
        "    ⏎ why  s another  o open thread  t window  esc back"
    } else {
        "    t window  j k ⇥ card  ⏎ sample  esc back"
    };
    t.push(Span::styled(keys, theme::faint()));
    f.render_widget(Paragraph::new(Line::from(t)), title);
    f.render_widget(
        Block::new()
            .borders(Borders::TOP)
            .border_style(theme::rule()),
        rule,
    );
    if ds.is_empty() {
        draw_empty(
            f,
            app,
            body,
            "no routing logs yet. the watcher's stall-judge writes one per channel it judges",
        );
        return;
    }
    let picks = p.picks();
    if !picks.contains(&app.routing_pick) {
        app.routing_pick = picks.first().copied().unwrap_or(Pick {
            lane: Lane::NotRunning,
            outcome: None,
        });
    }
    let width = body.width as usize;

    // The trunk: the last stream to leave sits on the left, so every strip
    // peels right without crossing one still running down.
    let cards: Vec<&routing::Card> = p.cards().collect();
    let widths = strip_widths(
        &cards.iter().map(|c| c.count).collect::<Vec<_>>(),
        (width / 8).clamp(7, 16),
    );
    // Column where each card's strip starts, right to left in exit order.
    let trunk_w: usize = widths.iter().sum();
    let mut starts = vec![0; cards.len()];
    let mut x = 2 + trunk_w;
    for (i, w) in widths.iter().enumerate() {
        x -= w;
        starts[i] = x;
    }
    let card_x = 2 + trunk_w + 9;
    let strip = |i: usize| theme::hex(cards[i].color, None);
    // The trunk on one row: the strips still running from `from` on.
    let trunk = |from: usize| -> Vec<Span<'static>> {
        let mut v = vec![Span::raw("  ")];
        for i in (0..cards.len()).rev() {
            let s = if i >= from { "┃" } else { " " };
            v.push(Span::styled(s.repeat(widths[i]), strip(i)));
        }
        v
    };
    // A row: the trunk, then `rest` from the card column (or right after
    // the trunk when `at_card` is false).
    let row = |from: usize, at_card: bool, rest: Vec<Span<'static>>| -> Line<'static> {
        let mut v = trunk(from);
        v.push(Span::raw(" ".repeat(if at_card {
            card_x - 2 - trunk_w
        } else {
            2
        })));
        v.extend(rest);
        Line::from(v)
    };

    let mut lines: Vec<Line> = vec![
        Line::raw(""),
        Line::from(vec![
            Span::styled(
                format!("  {} ", p.total),
                theme::bright().add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if p.total == 1 {
                    "stop seen"
                } else {
                    "stops seen"
                },
                theme::bright(),
            ),
            Span::styled(" · each time an agent went quiet", theme::faint()),
        ]),
    ];
    let mut hits: Vec<(u16, u16, u16, Pick)> = vec![];
    let mut sel_row = 0u16;
    let mut i = 0;
    for (k, g) in p.gates.iter().enumerate() {
        if k == 0 {
            lines.push(row(i, false, vec![]));
        }
        lines.push(row(
            i,
            false,
            vec![Span::styled(g.caption.clone(), theme::muted())],
        ));
        if let Some(z) = &g.zeros {
            lines.push(row(i, false, vec![Span::styled(z.clone(), theme::faint())]));
        }
        for c in &g.cards {
            let col = theme::hex(c.color, None);
            let ink = theme::hex(c.color, Some(&c.ink));
            let pick = Pick {
                lane: c.lane,
                outcome: None,
            };
            let on = app.routing_pick == pick;
            // The peel: this strip turns right into its card.
            let mut v = vec![Span::raw("  ")];
            for j in (0..cards.len()).rev() {
                let s = if j > i {
                    "┃".repeat(widths[j])
                } else if j == i {
                    format!("┗{}", "━".repeat(widths[j] - 1))
                } else {
                    "━".repeat(widths[j])
                };
                v.push(Span::styled(s, if j > i { strip(j) } else { col }));
            }
            let n = format!(" {} → ", c.count);
            let lead = card_x - 2 - trunk_w;
            v.push(Span::styled(
                "━".repeat(lead.saturating_sub(n.width())),
                col,
            ));
            v.push(Span::styled(
                n,
                Style::new().fg(ink).add_modifier(Modifier::BOLD),
            ));
            let mark = if on { "▶ " } else { "" };
            let tstyle = if on {
                theme::tab_active()
            } else {
                theme::bright().add_modifier(Modifier::BOLD)
            };
            v.push(Span::styled("▌", col));
            v.push(Span::styled(format!("{mark}{}", c.lane.title()), tstyle));
            if on {
                sel_row = lines.len() as u16;
            }
            hits.push((
                lines.len() as u16,
                card_x as u16,
                (c.lane.title().width() + mark.width() + 1) as u16,
                pick,
            ));
            lines.push(Line::from(v));
            let bar = || Span::styled("▌", col);
            lines.push(row(
                i + 1,
                true,
                vec![
                    bar(),
                    Span::styled(c.lane.why().to_string(), theme::faint()),
                ],
            ));
            for l in &c.lines {
                let pick = Pick {
                    lane: c.lane,
                    outcome: Some(l.outcome),
                };
                let on = app.routing_pick == pick;
                let text = format!("{} {} {}", l.outcome.glyph(), l.outcome.word(), l.count);
                if on {
                    sel_row = lines.len() as u16;
                }
                hits.push((
                    lines.len() as u16,
                    card_x as u16,
                    (text.width() + 3 + if on { 2 } else { 0 }) as u16,
                    pick,
                ));
                lines.push(row(
                    i + 1,
                    true,
                    vec![
                        bar(),
                        Span::styled(if on { "▶ " } else { "" }, theme::tab_active()),
                        Span::styled("● ", theme::hex(l.outcome.color(), None)),
                        Span::styled(
                            text,
                            if on {
                                theme::tab_active()
                            } else {
                                theme::text()
                            },
                        ),
                    ],
                ));
                for note in &l.notes {
                    let room = width.saturating_sub(card_x + 5).max(10);
                    for part in wrap_words(note, room) {
                        lines.push(row(
                            i + 1,
                            true,
                            vec![bar(), Span::styled(format!("    {part}"), theme::muted())],
                        ));
                    }
                }
            }
            lines.push(row(i + 1, false, vec![]));
            i += 1;
        }
    }
    // The totals: one bar in the three outcome colours, then the counts.
    let total = p.total.max(1);
    let bar_w = width.saturating_sub(4).min(60);
    lines.push(Line::from(Span::styled(
        format!("  All {} ended as", routing::stops(p.total)),
        theme::bright().add_modifier(Modifier::BOLD),
    )));
    let mut bar = vec![Span::raw("  ")];
    let mut used = 0;
    let shown: Vec<&(Outcome, usize)> = p.outcomes.iter().filter(|o| o.1 > 0).collect();
    for (k, (o, n)) in shown.iter().enumerate() {
        let w = if k + 1 == shown.len() {
            bar_w - used
        } else {
            ((n * bar_w + total / 2) / total).max(1).min(bar_w - used)
        };
        used += w;
        bar.push(Span::styled("━".repeat(w), theme::hex(o.color(), None)));
    }
    if shown.is_empty() {
        bar.push(Span::styled("━".repeat(bar_w), theme::faint()));
    }
    lines.push(Line::from(bar));
    let mut legend = vec![Span::raw("  ")];
    for (o, n) in &p.outcomes {
        legend.push(Span::styled("● ", theme::hex(o.color(), None)));
        legend.push(Span::styled(format!("{} ", o.glyph()), theme::text()));
        legend.push(Span::styled(
            format!("{n} "),
            theme::bright().add_modifier(Modifier::BOLD),
        ));
        legend.push(Span::styled(
            format!("{}   ", o.total_word()),
            theme::muted(),
        ));
    }
    lines.push(Line::from(legend));
    for part in p.not_counted() {
        lines.push(Line::styled(
            format!("  Not counted: {part}."),
            theme::faint(),
        ));
    }

    // A sample keeps its rows on a short screen; the diagram scrolls to
    // keep the pick in view.
    let room = if picked.is_some() {
        body.height.saturating_sub(10)
    } else {
        body.height
    };
    let diagram_h = (lines.len() as u16 + 1).min(room);
    let scroll = (sel_row + 4).saturating_sub(diagram_h);
    let scroll = scroll.min((lines.len() as u16 + 1).saturating_sub(diagram_h));
    for (r, col, w, n) in hits
        .into_iter()
        .filter(|h| h.0 >= scroll && h.0 - scroll < diagram_h)
    {
        app.hits.push((
            Rect {
                x: body.x + col,
                y: body.y + r - scroll,
                width: w.min(body.width.saturating_sub(col)),
                height: 1,
            },
            Hit::RoutingPick(n),
        ));
    }
    f.render_widget(
        Paragraph::new(lines).scroll((scroll, 0)),
        Rect {
            height: diagram_h,
            ..body
        },
    );
    let sheet = Rect {
        y: body.y + diagram_h,
        height: body.height - diagram_h,
        ..body
    };
    let Some(d) = picked else {
        return;
    };
    // The sample: where and who, the message, its route and result.
    let total = p.count(app.routing_pick).max(1);
    let n = app.routing_sample.unwrap_or(0) % total + 1;
    let w = width.saturating_sub(4);
    let head = format!(
        "─ sample {n} of {total} · {} · {} ",
        app.routing_pick.label(),
        win.label()
    );
    let mut s: Vec<Line> = vec![Line::styled(
        format!(
            " {head}{}",
            "─".repeat(width.saturating_sub(head.width() + 2))
        ),
        theme::rule(),
    )];
    let msg = stop_message(app, &d);
    let who = msg.as_ref().map_or("watcher", |m| m.0.as_str());
    s.push(Line::styled(
        format!(
            "  {} · {who} · {}",
            channel_name(app, &d.channel),
            time_label(d.at)
        ),
        theme::muted(),
    ));
    match &msg {
        Some((_, text)) => s.push(Line::styled(
            format!("  “{}”", clip(text.trim(), w.saturating_sub(2))),
            theme::bright(),
        )),
        None => s.push(Line::styled(
            match &d.stop {
                Some(id) => format!("  stop message {} not loaded", short_id(id)),
                None => "  no stop message".to_string(),
            },
            theme::faint(),
        )),
    }
    let mut row = |k: &str, v: String| {
        if !v.is_empty() {
            s.push(Line::from(vec![
                Span::styled(format!("  {k:<8}"), theme::muted()),
                Span::styled(clip(&v, w.saturating_sub(8)), theme::text()),
            ]));
        }
    };
    let path = d.path();
    row("stage", d.stage.replace('_', " "));
    if let Some(Node::Jev(_)) = path.get(2) {
        row(
            "jev",
            format!("{} · {}", path[2].label(), d.jev.as_deref().unwrap_or("?")),
        );
    }
    if let Some(Node::Claude(_)) = path.get(3) {
        row("claude", path[3].label().to_string());
    }
    let last = path.last().copied().unwrap_or(Node::Seen);
    let mut result = vec![last.label().to_string()];
    if !d.posts.is_empty() {
        result.push(format!("{} posted", d.posts.len()));
    }
    result.extend(d.state.as_deref().map(|s| s.replace('_', " ")));
    row("result", result.join(" · "));
    row("reason", d.reason.clone());
    s.push(Line::raw(""));
    s.push(Line::from(vec![
        Span::styled("  ⏎ ", theme::key()),
        Span::styled(" why   ", theme::muted()),
        Span::styled(" s ", theme::key()),
        Span::styled(" sample another   ", theme::muted()),
        Span::styled(" o ", theme::key()),
        Span::styled(" open thread", theme::muted()),
    ]));
    f.render_widget(Paragraph::new(s), sheet);
}

/// Why for one decision: each step of its route with the record behind it
/// (the stop message, the watch record, the routing log, the post).
fn draw_why(f: &mut Frame, app: &mut App, area: Rect, d: &crate::routing::Decision) {
    let steps = crate::routing::why(d);
    let cur = app.routing_why.unwrap_or(0).min(steps.len() - 1);
    app.routing_why = Some(cur);
    let [title, rule, body] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ⤳ routing", theme::muted()),
            Span::styled("  ›  ", theme::faint()),
            Span::styled("why", theme::bright()),
            Span::styled(
                "    j k step  ⏎ open its record  f follow  o open thread  esc back",
                theme::faint(),
            ),
        ])),
        title,
    );
    f.render_widget(
        Block::new()
            .borders(Borders::TOP)
            .border_style(theme::rule()),
        rule,
    );
    let width = body.width as usize;
    let w = width.saturating_sub(4);
    let at = {
        use chrono::{Local, TimeZone};
        Local
            .timestamp_opt(d.at as i64, 0)
            .single()
            .map_or(String::new(), |t| t.format("%H:%M:%S").to_string())
    };
    let msg = stop_message(app, d);
    let who = msg.as_ref().map_or("watcher", |m| m.0.as_str());
    let mut lines: Vec<Line> = vec![
        Line::raw(""),
        Line::from(vec![
            Span::styled(format!("  {who}  "), theme::bright()),
            Span::styled(
                format!(
                    "{} · {at} · {}",
                    channel_name(app, &d.channel),
                    time_label(d.at)
                ),
                theme::muted(),
            ),
        ]),
    ];
    if let Some((_, text)) = &msg {
        lines.push(Line::styled(
            format!("  “{}”", clip(text.trim(), w.saturating_sub(2))),
            theme::text(),
        ));
    }
    lines.push(Line::raw(""));
    let mut links = vec![];
    for (i, st) in steps.iter().enumerate() {
        let sel = i == cur;
        let (dot, ts) = if sel {
            ("▶", theme::tab_active())
        } else {
            ("●", theme::bright())
        };
        let mut head = vec![
            Span::styled(format!("  {dot} "), ts),
            Span::styled(pad_to(st.title, 16), ts),
            Span::styled(
                format!(" {}", st.label),
                if sel { ts } else { theme::text() },
            ),
        ];
        if !st.detail.is_empty() {
            let room = w.saturating_sub(st.label.width() + 22);
            head.push(Span::styled(
                format!("   {}", clip(&st.detail, room)),
                theme::muted(),
            ));
        }
        lines.push(Line::from(head));
        // The record: its kind and id, a link when it's a message.
        let kind = match (i, st.event.as_deref()) {
            (_, None) => "",
            (0, _) => "stop message",
            (_, Some(e)) if e == d.record => "routing log",
            (1, _) => "watch record",
            _ => d.outcome.as_str(),
        };
        let bar = if i + 1 < steps.len() { "│" } else { " " };
        let mut rec = vec![Span::styled(format!("  {bar}   "), theme::rule())];
        match &st.event {
            Some(id) => {
                rec.push(Span::styled(format!("{kind} "), theme::faint()));
                let text = short_id(id);
                if let Some(url) = &st.link {
                    // After "  │   " and the kind.
                    let col = (6 + kind.width() + 1) as u16;
                    links.push((lines.len() as u16, col, text.width() as u16, url.clone(), i));
                    rec.push(Span::styled(text, theme::link()));
                } else {
                    rec.push(Span::styled(text, theme::muted()));
                }
            }
            None => rec.push(Span::styled("no record", theme::faint())),
        }
        lines.push(Line::from(rec));
        if i + 1 < steps.len() {
            lines.push(Line::styled("  │", theme::rule()));
        }
    }
    let h = body.height;
    for (row, col, width, url, i) in links.into_iter().filter(|l| l.0 < h) {
        app.links.push(crate::app::LinkHit {
            rect: Rect {
                x: body.x + col,
                y: body.y + row,
                width: width.min(body.width.saturating_sub(col)),
                height: 1,
            },
            url,
            key: (format!("why:{}", d.record), i),
        });
    }
    f.render_widget(Paragraph::new(lines), body);
}

fn clip(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > w.saturating_sub(1) {
            out.push('…');
            return out;
        }
        if c == '\n' {
            out.push(' ');
        } else {
            out.push(c);
        }
        used += cw;
    }
    out
}

// ---------- compose + footer ----------

fn compose_height(app: &App, width: u16) -> u16 {
    let d = app.draft_ref();
    let w = compose_cols(width);
    let lines = d
        .text
        .split('\n')
        .map(|l| wrap_cols(&crate::draft::expand_tabs(l), w).len())
        .sum::<usize>() as u16;
    let att = if d.attachments.is_empty() { 0 } else { 1 };
    lines.clamp(1, 8) + att + 2
}

/// Text columns in the compose box: one for the left pad, one so the
/// cursor fits at the end of a full row.
fn compose_cols(width: u16) -> usize {
    (width as usize).saturating_sub(4).max(4)
}

/// Hard-wrap one line at `w` columns. A line that exactly fills its last row
/// gets an empty row after it, which is where the cursor goes next.
fn wrap_cols(s: &str, w: usize) -> Vec<String> {
    let mut rows = vec![String::new()];
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > w {
            rows.push(String::new());
            used = 0;
        }
        rows.last_mut().unwrap().push(c);
        used += cw;
    }
    if used == w {
        rows.push(String::new());
    }
    rows
}

fn draw_compose(f: &mut Frame, app: &mut App, area: Rect) {
    app.hits.push((area, Hit::Compose));
    let insert = app.mode == Mode::Insert;
    let target = match (&app.thread, app.focus) {
        (Some(_), Pane::Thread) => "reply in thread".to_string(),
        _ => app
            .current()
            .and_then(|c| app.store.channels.get(c))
            .map(|c| format!("message {}", channel_label(c)))
            .unwrap_or_default(),
    };
    let border = if insert { theme::text() } else { theme::rule() };
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border)
        .title(Span::styled(
            format!(" {target} "),
            if insert {
                theme::bright()
            } else {
                theme::faint()
            },
        ));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let d = app.draft_ref();
    let mut lines: Vec<Line> = vec![];
    if !d.attachments.is_empty() {
        let names: Vec<String> = d
            .attachments
            .iter()
            .map(|a| {
                format!(
                    "▣ {} {}",
                    a.name.as_deref().unwrap_or(&a.mime_type),
                    crate::clip::human_size(a.size as usize)
                )
            })
            .collect();
        lines.push(Line::styled(
            format!(" {}", names.join("  ")),
            theme::muted(),
        ));
    }
    let text_top = inner.y + lines.len() as u16;
    let cols = compose_cols(area.width);
    if d.text.is_empty() && !insert {
        lines.push(Line::styled(
            " press i to write · ^v pastes an image",
            theme::faint(),
        ));
    } else {
        // Shade ``` blocks while typing so the message looks like what
        // everyone else will see.
        let mut fence = false;
        for l in d.text.split('\n') {
            let is_fence = l.trim_start().starts_with("```");
            let shaded = fence || is_fence;
            if is_fence {
                fence = !fence;
            }
            for l in wrap_cols(&crate::draft::expand_tabs(l), cols) {
                lines.push(if shaded {
                    Line::from(Span::styled(
                        pad_to(&format!(" {l}"), inner.width as usize),
                        if is_fence {
                            theme::code_label()
                        } else {
                            theme::code()
                        },
                    ))
                } else {
                    Line::styled(format!(" {l}"), theme::text())
                });
            }
        }
    }
    // Long lines wrap, so turn the cursor's line and column into the row
    // and column it sits at on screen.
    let (cl, cc) = d.cursor_line_col();
    let cl = d
        .text
        .split('\n')
        .take(cl)
        .map(|l| wrap_cols(&crate::draft::expand_tabs(l), cols).len())
        .sum::<usize>()
        + cc / cols;
    let cc = cc % cols;
    let visible = inner.height.saturating_sub(text_top - inner.y) as usize;
    let skip = (cl + 1).saturating_sub(visible);
    let head: Vec<Line> = lines
        .iter()
        .take((text_top - inner.y) as usize)
        .cloned()
        .collect();
    let body: Vec<Line> = lines
        .into_iter()
        .skip((text_top - inner.y) as usize + skip)
        .collect();
    f.render_widget(Paragraph::new([head, body].concat()), inner);
    if let Some((i, at)) = app.sent_flash {
        if at.elapsed() < Duration::from_millis(1400) {
            let s = format!(" {} ", art::SENT[i % art::SENT.len()]);
            let w = s.width() as u16;
            f.render_widget(
                Paragraph::new(Span::styled(s, theme::badge())),
                Rect {
                    x: inner.x + inner.width.saturating_sub(w + 1),
                    y: inner.y,
                    width: w,
                    height: 1,
                },
            );
        }
    }
    if insert {
        let x = inner.x + 1 + cc as u16;
        let y = text_top + cl.saturating_sub(skip) as u16;
        f.set_cursor_position((
            x.min(inner.right().saturating_sub(1)),
            y.min(inner.bottom().saturating_sub(1)),
        ));
        let cands = app.mention_candidates();
        if !cands.is_empty() {
            let h = cands.len() as u16 + 2;
            let w = cands.iter().map(|(n, _)| n.width()).max().unwrap_or(8) as u16 + 6;
            let r = Rect {
                x: x.saturating_sub(1).min(area.right().saturating_sub(w)),
                y: area.y.saturating_sub(h),
                width: w,
                height: h,
            };
            clear(f, r);
            let items: Vec<Line> = cands
                .iter()
                .enumerate()
                .map(|(i, (n, _))| {
                    let st = if i == app.mention_pick.min(cands.len() - 1) {
                        theme::tab_active()
                    } else {
                        theme::text()
                    };
                    Line::styled(format!(" @{n} "), st)
                })
                .collect();
            f.render_widget(
                Paragraph::new(items).block(
                    Block::bordered()
                        .border_style(theme::muted())
                        .title(Span::styled(" ⇥ pick ", theme::faint())),
                ),
                r,
            );
        }
    }
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let mut spans = vec![
        Span::styled(format!(" {} ", app.mode.label()), theme::badge()),
        Span::raw(" "),
    ];
    let status = app
        .status
        .as_ref()
        .filter(|(_, at)| at.elapsed() < Duration::from_secs(6))
        .map(|(s, _)| s.clone());
    if let (Mode::Reset, Some((_, name, _, _))) = (app.mode, &app.reset_ask) {
        spans.push(Span::styled(
            format!("reset {name}'s session here? "),
            theme::bright(),
        ));
    } else if let (Mode::Archive, Some(c)) = (app.mode, &app.archive_ask) {
        let name = app
            .store
            .channels
            .get(c)
            .map_or_else(String::new, channel_label);
        spans.push(Span::styled(
            format!("archive {name} for everyone? "),
            theme::bright(),
        ));
    } else if app.uploading {
        spans.push(Span::styled(
            format!("uploading {}", art::flight(app.tick, 8)),
            theme::bright(),
        ));
    } else if let Some(s) = &status {
        spans.push(Span::styled(s.clone(), theme::bright()));
    }
    // Where Backspace goes: each step back, then where you are now. It
    // outranks the key legend, which drops entries to make room.
    let here = app.here();
    let chain = if app.jumps.is_empty() {
        None
    } else {
        let mut all: Vec<String> = app
            .jumps
            .iter()
            .chain(here.as_ref())
            .map(|j| {
                let name = app
                    .store
                    .channels
                    .get(&j.channel)
                    .map(channel_label)
                    .unwrap_or_else(|| "…".into());
                if j.queue {
                    "queue".into()
                } else if j.thread.is_some() {
                    format!("{name} thread")
                } else {
                    name
                }
            })
            .collect();
        // Keep the newest steps when the line is too narrow.
        let room = (area.width as usize).saturating_sub(Line::from(spans.clone()).width() + 2);
        let mut text = format!("⌫ {} ", all.join(" › "));
        while text.width() > room && all.len() > 1 {
            all.remove(0);
            text = format!("⌫ … › {} ", all.join(" › "));
        }
        (text.width() <= room).then_some(text)
    };
    // Context of the agent working here (or last to), bottom right, when
    // it fits after the chain.
    let usage = app
        .current()
        .and_then(|c| {
            let root = app
                .thread
                .as_ref()
                .filter(|t| t.0 == c)
                .map(|t| t.1.as_str());
            app.agents.context_here(&app.store, c, root)
        })
        .map(|u| format!(" {u} "))
        .filter(|u| {
            Line::from(spans.clone()).width()
                + chain.as_ref().map_or(0, |c| c.width() + 1)
                + u.width()
                <= area.width as usize
        });
    let usage_w = usage.as_ref().map_or(0, |u| u.width() as u16);
    if (!app.uploading && status.is_none()) || matches!(app.mode, Mode::Reset | Mode::Archive) {
        let mut room = (area.width as usize).saturating_sub(
            Line::from(spans.clone()).width()
                + chain.as_ref().map_or(0, |c| c.width() + 1)
                + usage_w as usize,
        );
        for (i, (k, what, _)) in legend(app.mode).iter().filter(|l| l.2.footer()).enumerate() {
            let (key, desc) = (format!(" {k} "), format!(" {what}  "));
            let w = key.width() + desc.width();
            if (chain.is_some() || usage.is_some()) && w > room {
                break;
            }
            room = room.saturating_sub(w);
            spans.push(Span::styled(key, theme::chip(theme::nth(i))));
            spans.push(Span::styled(desc, theme::muted()));
        }
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    if let Some(u) = usage {
        f.render_widget(
            Paragraph::new(Span::styled(u, theme::muted())),
            Rect {
                x: area.right() - usage_w,
                width: usage_w,
                ..area
            },
        );
    }
    if let Some(text) = chain {
        let w = text.width() as u16;
        f.render_widget(
            Paragraph::new(Span::styled(text, theme::muted())),
            Rect {
                x: area.right() - usage_w - w,
                width: w,
                ..area
            },
        );
    }
}

// ---------- overlays ----------

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

fn draw_sections(f: &mut Frame, app: &mut App, area: Rect) {
    let h = (app.sections.len() as u16 + 11).max(14);
    let r = centered(area, 60, h);
    clear(f, r);
    let block = Block::bordered()
        .border_style(theme::text())
        .title(Span::styled(" your sections ", theme::bright()));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let mut lines = vec![
        Line::styled(" pick what you're working on today", theme::faint()),
        Line::raw(""),
    ];
    if app.sections.is_empty() {
        let msg = if app.sections_loaded {
            " no sections found. make some in Buzz Desktop, then R."
        } else {
            " loading sections…"
        };
        lines.push(Line::styled(msg, theme::muted()));
    }
    // Rows left for the list after the heading and the legend. A long list
    // scrolls to keep the cursor in view.
    let rows = (inner.height as usize).saturating_sub(8).max(1);
    let first = app
        .picker_cursor
        .saturating_sub(rows / 2)
        .min(app.sections.len().saturating_sub(rows));
    for (row, (i, s)) in app
        .sections
        .iter()
        .enumerate()
        .skip(first)
        .take(rows)
        .enumerate()
    {
        let mark = if app.picker_marks.contains(&s.id) {
            "[x]"
        } else {
            "[ ]"
        };
        let st = if i == app.picker_cursor {
            theme::tab_active()
        } else {
            theme::text()
        };
        let line = Line::from(vec![
            Span::styled(format!(" {mark} {} ", s.name), st),
            Span::styled(
                format!(
                    "  {} {}",
                    s.channels.len(),
                    if s.channels.len() == 1 {
                        "channel"
                    } else {
                        "channels"
                    }
                ),
                theme::faint(),
            ),
        ]);
        app.hits.push((
            Rect {
                x: inner.x,
                y: inner.y + 2 + row as u16,
                width: inner.width,
                height: 1,
            },
            Hit::Section(i),
        ));
        lines.push(line);
    }
    // Legend: Enter alone switches; marks are only for several at once.
    lines.push(Line::raw(""));
    for (i, (k, what)) in [
        ("j k", "move"),
        ("⏎", "switch to this section"),
        ("space", "mark [x] to show several, then ⏎"),
        ("m", "move this channel into it"),
        ("R", "reload  ·  esc  cancel"),
    ]
    .into_iter()
    .enumerate()
    {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(format!(" {k} "), theme::chip(theme::nth(i))),
            Span::styled(format!("  {what}"), theme::muted()),
        ]));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// T: today's tabs top to bottom, each with its section. The order is
/// synced, so the phone shows it too.
fn draw_order(f: &mut Frame, app: &mut App, area: Rect) {
    let h = (app.tabs.len() as u16 + 9).max(12);
    let r = centered(area, 60, h);
    clear(f, r);
    let block = Block::bordered()
        .border_style(theme::text())
        .title(Span::styled(" tab order ", theme::bright()));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let mut lines = vec![
        Line::styled(" synced with the phone", theme::faint()),
        Line::raw(""),
    ];
    let legend = crate::keys::legend(Mode::Order);
    let rows = (inner.height as usize)
        .saturating_sub(3 + legend.len())
        .max(1);
    let first = app
        .order_cursor
        .saturating_sub(rows / 2)
        .min(app.tabs.len().saturating_sub(rows));
    for (i, id) in app.tabs.iter().enumerate().skip(first).take(rows) {
        let name = app
            .store
            .channels
            .get(id)
            .map_or_else(|| id.chars().take(8).collect(), channel_label);
        let section = app
            .sections
            .iter()
            .filter(|s| app.chosen.is_empty() || app.chosen.contains(&s.id))
            .find(|s| s.channels.contains(id))
            .map_or("", |s| s.name.as_str());
        let st = if i == app.order_cursor {
            theme::tab_active()
        } else {
            theme::text()
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {name} "), st),
            Span::styled(format!("  {section}"), theme::faint()),
        ]));
    }
    lines.push(Line::raw(""));
    for (i, (k, what, _)) in legend.iter().enumerate() {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(format!(" {k} "), theme::chip(theme::nth(i))),
            Span::styled(format!("  {what}"), theme::muted()),
        ]));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_confirm(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(p) = &app.pending else { return };
    let r = centered(area, 72, 12);
    clear(f, r);
    let block = Block::bordered()
        .border_style(theme::bright())
        .title(Span::styled(" upload this? ", theme::bright()));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let dims = p
        .dims
        .map(|(w, h)| format!(" · {w}×{h}"))
        .unwrap_or_default();
    let host = app.relay_host.clone();
    let lines = vec![
        Line::from(vec![
            Span::styled(" from   ", theme::faint()),
            Span::styled(p.source, theme::text()),
        ]),
        Line::from(vec![
            Span::styled(" file   ", theme::faint()),
            Span::styled(p.name.clone(), theme::bright()),
        ]),
        Line::from(vec![
            Span::styled(" type   ", theme::faint()),
            Span::styled(
                format!("{} · {}{dims}", p.mime, p.size_label()),
                theme::text(),
            ),
        ]),
        Line::from(vec![
            Span::styled(" goes to ", theme::faint()),
            Span::styled(format!("{host}/upload (Buzz media)"), theme::text()),
        ]),
        Line::raw(""),
        Line::styled(
            " it attaches to your draft; nothing is sent until you press ⏎",
            theme::faint(),
        ),
        Line::raw(""),
    ];
    f.render_widget(Paragraph::new(lines), inner);
    // Thumbnail on the right, for images.
    let key = (p.preview_key(), 14, 5);
    let thumb = Rect {
        x: inner.right().saturating_sub(16),
        y: inner.y,
        width: 14,
        height: 5,
    };
    if let Some(proto) = app.media.encoded.get(&key) {
        f.render_widget(Image::new(proto), thumb);
    } else if p.mime.starts_with("image/") && app.picker.is_some() {
        app.actions.push(crate::app::Action::EncodeImage(key));
    }
    let y = inner.y + inner.height.saturating_sub(1);
    let yes = Rect {
        x: inner.x + 1,
        y,
        width: 16,
        height: 1,
    };
    let no = Rect {
        x: inner.x + 19,
        y,
        width: 12,
        height: 1,
    };
    f.render_widget(
        Paragraph::new(Span::styled("  y  upload  ", theme::tab_active())),
        yes,
    );
    f.render_widget(
        Paragraph::new(Span::styled("  n  cancel  ", theme::tab_idle())),
        no,
    );
    app.hits.push((yes, Hit::ConfirmYes));
    app.hits.push((no, Hit::ConfirmNo));
}

/// Width of a `?` overlay column; a row that doesn't fit is clipped.
const HELP_COL: u16 = 41;

/// One `?` overlay column: each section's title, then a row per key.
fn help_column(sections: &[crate::keys::Section]) -> Vec<Line<'static>> {
    let mut lines = vec![];
    for (title, keys) in sections {
        lines.push(Line::styled(format!(" {title}"), theme::bright()));
        for (k, what, _) in keys.iter().filter(|k| k.2.help()) {
            lines.push(Line::from(vec![
                Span::styled(format!("   {k:<9} "), theme::text()),
                Span::styled(what.to_string(), theme::muted()),
            ]));
        }
    }
    lines
}

/// Rows the `?` overlay wants: the taller column, the banner, the border.
fn help_height() -> u16 {
    let tall = crate::keys::HELP.iter().map(|c| help_column(c).len());
    (tall.max().unwrap_or(0) + art::BANNER.len() + 3) as u16
}

fn draw_help(f: &mut Frame, area: Rect) {
    // On a short screen the banner is dropped before any row clips.
    let banner = if help_height() <= area.height.saturating_sub(2) {
        art::BANNER.len() as u16 + 1
    } else {
        0
    };
    let r = centered(area, 2 * HELP_COL + 2, help_height());
    clear(f, r);
    let block = Block::bordered()
        .border_style(theme::text())
        .title(Span::styled(" keys ", theme::bright()));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let [top, body] =
        Layout::vertical([Constraint::Length(banner), Constraint::Min(0)]).areas(inner);
    let lines: Vec<Line> = art::BANNER
        .iter()
        .map(|l| Line::styled(format!("  {l}"), theme::bright()))
        .collect();
    f.render_widget(Paragraph::new(lines), top);
    let [left, right] =
        Layout::horizontal([Constraint::Length(HELP_COL), Constraint::Length(HELP_COL)])
            .areas(body);
    for (column, rect) in crate::keys::HELP.iter().zip([left, right]) {
        f.render_widget(Paragraph::new(help_column(column)), rect);
    }
}

fn draw_viewer(f: &mut Frame, app: &mut App, area: Rect) {
    // Takes the whole screen; the image gets every cell but the title row.
    clear(f, area);
    let [title, inner] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
    let n = app.viewer_list.len();
    let at = app
        .viewer
        .as_ref()
        .and_then(|u| app.viewer_list.iter().position(|x| x == u))
        .map_or(0, |i| i + 1);
    // Same key chips as the footer, so the legend reads at a glance.
    let mut spans = vec![Span::styled(format!(" image {at}/{n}  "), theme::bright())];
    let mut keys = vec![];
    if n > 1 {
        keys.push(("← →", "move"));
    }
    keys.push(("esc", "close"));
    for (i, (k, what)) in keys.into_iter().enumerate() {
        spans.push(Span::styled(format!(" {k} "), theme::chip(theme::nth(i))));
        spans.push(Span::styled(format!(" {what}  "), theme::muted()));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), title);
    let Some(url) = app.viewer.clone() else {
        return;
    };
    let key = (url.clone(), inner.width, inner.height);
    if let Some(p) = app.media.encoded.get(&key) {
        // Fit keeps the aspect ratio, so it rarely fills both ways: center it.
        let sz = p.size();
        let (w, h) = (sz.width.min(inner.width), sz.height.min(inner.height));
        let r = Rect {
            x: inner.x + (inner.width - w) / 2,
            y: inner.y + (inner.height - h) / 2,
            width: w,
            height: h,
        };
        f.render_widget(Image::new(p), r);
        return;
    }
    // A failed download or decode used to sit on "loading" forever.
    let msg = match app.media.images.get(&url) {
        Some(Slot::Failed(e)) => {
            Line::styled(format!("couldn't load this image: {e}"), theme::muted())
        }
        _ => {
            app.actions.push(crate::app::Action::EncodeImage(key));
            // Bytes so far, so slow and stuck look different.
            let got = match app.media.progress.get(&url) {
                Some(&(got, total)) => format!(" {}", crate::media::progress_label(got, total)),
                None => String::new(),
            };
            Line::styled(
                format!("loading{got} {}", art::flight(app.tick, 10)),
                theme::muted(),
            )
        }
    };
    let mid = Rect {
        y: inner.y + inner.height / 2,
        height: 1.min(inner.height),
        ..inner
    };
    f.render_widget(Paragraph::new(msg.centered()), mid);
}

// ---------- text ----------

/// Kind 40099 rows carry JSON like `{"type":"member_joined",...}`.
fn system_text(raw: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(raw).unwrap_or_default();
    match v.get("type").and_then(|t| t.as_str()) {
        Some(t) => format!("_{}_", t.replace('_', " ")),
        None => raw.to_string(),
    }
}

/// A span and the link it belongs to, if any.
type Tagged = (Span<'static>, Option<usize>);

/// Rendered message text and where its links landed.
#[derive(Default)]
pub struct Rendered {
    pub lines: Vec<Line<'static>>,
    pub urls: Vec<String>,
    /// (row, column, width, index into `urls`), one per piece of a link, so
    /// a link wrapped over two lines has two.
    pub at: Vec<(usize, usize, usize, usize)>,
    /// Per line, for copying a drag: (continues the line above, first and
    /// end column of its text, leaving out indent and padding).
    pub copy: Vec<(bool, usize, usize)>,
}

#[cfg(test)]
pub fn render_markdown(src: &str, width: usize, mentions: &[String]) -> Vec<Line<'static>> {
    render_markdown_links(src, width, mentions, &|_| None).lines
}

/// The rows of a pq card. `signer` is the message's author; the label and
/// the file name come from the other party and go through pq's
/// `display_text`.
fn pq_card(
    piece: &Piece,
    width: usize,
    signer: &str,
    unasked: &dyn Fn(&str) -> Option<String>,
) -> Vec<Line<'static>> {
    let row = |text: String, style: Style| Line::from(Span::styled(clip(&text, width), style));
    match piece {
        Piece::Request(r) => {
            vec![row(
                format!("🔒 {signer} asks for: {}", r.shown_label()),
                theme::bright(),
            )]
        }
        Piece::Message(msg) => {
            let h = &msg.header;
            let name = h.shown_name();
            let size = crate::clip::human_size(h.size.unwrap_or(0) as usize);
            let mut rows = vec![row(
                format!("🔐 sealed by {signer}, {name}, {size}"),
                theme::bright(),
            )];
            if let Some(asked) = unasked(&h.id) {
                rows.push(row(
                    format!("⚠ {signer} was not asked: the request named {asked}"),
                    theme::badge(),
                ));
            }
            rows
        }
        Piece::Text(_) => vec![],
    }
}

/// A message body: markdown, with each pq block drawn as a card.
fn render_body(
    src: &str,
    width: usize,
    mentions: &[String],
    channel_name: &dyn Fn(&str) -> Option<String>,
    signer: &str,
    unasked: &dyn Fn(&str) -> Option<String>,
) -> Rendered {
    let pieces = pq::parse_blocks(src);
    if pieces.iter().all(|p| matches!(p, Piece::Text(_))) {
        return render_markdown_links(src, width, mentions, channel_name);
    }
    let mut r = Rendered::default();
    for p in &pieces {
        let part = match p {
            Piece::Text(t) if t.trim().is_empty() => continue,
            Piece::Text(t) => {
                render_markdown_links(t.trim_matches('\n'), width, mentions, channel_name)
            }
            card => {
                let lines = pq_card(card, width, signer, unasked);
                Rendered {
                    copy: vec![(false, 0, 0); lines.len()],
                    lines,
                    ..Rendered::default()
                }
            }
        };
        let (rows, urls) = (r.lines.len(), r.urls.len());
        r.at.extend(
            part.at
                .into_iter()
                .map(|(row, col, w, k)| (row + rows, col, w, k + urls)),
        );
        r.lines.extend(part.lines);
        r.urls.extend(part.urls);
        r.copy.extend(part.copy);
    }
    r
}

/// Just enough markdown for chat: code fences, `inline code`, **bold**,
/// _italic_, @mentions and links. Wraps to `width` columns. `channel_name`
/// names the channels bare `buzz://` links point at.
pub fn render_markdown_links(
    src: &str,
    width: usize,
    mentions: &[String],
    channel_name: &dyn Fn(&str) -> Option<String>,
) -> Rendered {
    let mut r = Rendered::default();
    let mut out = vec![];
    let mut in_fence = false;
    // The open block's first row and its raw lines, to copy with `f`.
    let mut block: Option<(usize, Vec<&str>)> = None;
    let copy = |r: &mut Rendered, (row, lines): (usize, Vec<&str>)| {
        r.at.push((row, 0, 1, r.urls.len()));
        r.urls
            .push(format!("{}{}", crate::links::COPY, lines.join("\n")));
    };
    let code_line =
        |out: &mut Vec<Line<'static>>, copy: &mut Vec<(bool, usize, usize)>, raw: &str| {
            let raw = crate::draft::expand_tabs(raw);
            for (i, chunk) in wrap_plain(&raw, width.saturating_sub(2))
                .into_iter()
                .enumerate()
            {
                copy.push((i > 0, 1, 1 + chunk.width()));
                out.push(Line::from(Span::styled(
                    pad_to(&format!(" {chunk}"), width),
                    theme::code(),
                )));
            }
        };
    for raw in src.split('\n') {
        let t = raw.trim();
        if let Some(fence) = t.strip_prefix("```") {
            // ```one-liner``` on a single line.
            if !in_fence && fence.len() > 3 && fence.ends_with("```") {
                let code = fence.trim_end_matches('`');
                copy(&mut r, (out.len(), vec![code]));
                code_line(&mut out, &mut r.copy, code);
                continue;
            }
            in_fence = !in_fence;
            match block.take() {
                Some(b) => copy(&mut r, b),
                None => block = Some((out.len(), vec![])),
            }
            // The language tag, if any, labels the top of the block.
            if in_fence && !fence.trim().is_empty() {
                r.copy.push((false, 1, usize::MAX));
                out.push(Line::from(Span::styled(
                    pad_to(&format!(" {}", fence.trim()), width),
                    theme::code_label(),
                )));
            }
            continue;
        }
        if in_fence {
            if let Some((_, lines)) = &mut block {
                lines.push(raw);
            }
            code_line(&mut out, &mut r.copy, raw);
            continue;
        }
        let (prefix, body) =
            if let Some(rest) = raw.strip_prefix("- ").or_else(|| raw.strip_prefix("* ")) {
                ("• ", rest)
            } else if let Some(rest) = raw.strip_prefix("> ") {
                ("│ ", rest)
            } else if let Some(rest) = raw
                .trim_start_matches('#')
                .strip_prefix(' ')
                .filter(|_| raw.starts_with('#'))
            {
                ("", rest)
            } else {
                ("", raw)
            };
        let heading = raw.starts_with('#');
        let spans = inline(body, mentions, heading, &mut r.urls, channel_name);
        for (i, l) in wrap_spans(spans, width.saturating_sub(prefix.width()))
            .into_iter()
            .enumerate()
        {
            let mut s = vec![Span::styled(
                if i == 0 {
                    prefix.to_string()
                } else {
                    " ".repeat(prefix.width())
                },
                theme::muted(),
            )];
            let mut col = prefix.width();
            r.copy
                .push((i > 0, if i > 0 { col } else { 0 }, usize::MAX));
            for (span, link) in l {
                let w = span.content.width();
                if let Some(k) = link {
                    r.at.push((out.len(), col, w, k));
                }
                col += w;
                s.push(span);
            }
            out.push(Line::from(s));
        }
    }
    // A fence left open runs to the end of the message.
    if let Some(b) = block.take() {
        copy(&mut r, b);
    }
    r.lines = out;
    r
}

fn inline(
    s: &str,
    mentions: &[String],
    heading: bool,
    urls: &mut Vec<String>,
    channel_name: &dyn Fn(&str) -> Option<String>,
) -> Vec<Tagged> {
    let base = if heading {
        theme::bright()
    } else {
        theme::text()
    };
    let mut out = vec![];
    let mut buf = String::new();
    let mut rest = s;
    let flush = |buf: &mut String, out: &mut Vec<Tagged>| {
        if !buf.is_empty() {
            out.push((Span::styled(std::mem::take(buf), base), None));
        }
    };
    while let Some(c) = rest.chars().next() {
        if c == '`' {
            // A run of n backticks closes on the next run of exactly n, so
            // ``a `tick` b`` works.
            let n = rest.chars().take_while(|&c| c == '`').count();
            let tick = "`".repeat(n);
            let close = rest[n..]
                .match_indices(&tick)
                .map(|(i, _)| n + i)
                .find(|&i| !rest[i + n..].starts_with('`') && !rest[..i].ends_with('`'));
            if let Some(end) = close {
                flush(&mut buf, &mut out);
                let code = rest[n..end].to_string();
                let code = match code.strip_prefix(' ').and_then(|c| c.strip_suffix(' ')) {
                    Some(c) if !c.trim().is_empty() => c.to_string(),
                    _ => code,
                };
                // Hinted like a code block: `f` copies it.
                out.push((Span::styled(code.clone(), theme::code()), Some(urls.len())));
                urls.push(format!("{}{code}", crate::links::COPY));
                rest = &rest[end + n..];
                continue;
            }
            buf.push_str(&tick);
            rest = &rest[n..];
            continue;
        }
        if rest.starts_with("**") {
            if let Some(end) = rest[2..].find("**") {
                flush(&mut buf, &mut out);
                out.push((
                    Span::styled(
                        rest[2..2 + end].to_string(),
                        base.add_modifier(Modifier::BOLD)
                            .fg(theme::tone(theme::Role::Text, 23)),
                    ),
                    None,
                ));
                rest = &rest[end + 4..];
                continue;
            }
        }
        if c == '@' {
            if let Some(m) = mentions
                .iter()
                .filter(|m| rest.starts_with(m.as_str()))
                .max_by_key(|m| m.len())
            {
                flush(&mut buf, &mut out);
                out.push((
                    Span::styled(
                        m.clone(),
                        theme::mention().fg(theme::ink(theme::hue(&m[1..]), 18)),
                    ),
                    None,
                ));
                rest = &rest[m.len()..];
                continue;
            }
        }
        // A link starts at a word boundary.
        let boundary = !buf
            .chars()
            .last()
            .is_some_and(|p| p.is_alphanumeric() || p == '/');
        if matches!(c, '[' | 'h' | 'b') && boundary {
            if let Some(found) = crate::links::at(rest) {
                flush(&mut buf, &mut out);
                let text = if found.text == found.url {
                    crate::links::label(&found.url, channel_name).unwrap_or(found.text)
                } else {
                    found.text
                };
                let desktop = crate::links::target(&found.url) == crate::links::Target::Desktop;
                out.push((Span::styled(text, theme::link()), Some(urls.len())));
                // The bee says Buzz Desktop opens this one.
                if desktop {
                    out.push((Span::styled(" 🐝", base), None));
                }
                urls.push(found.url);
                rest = &rest[found.end..];
                continue;
            }
        }
        buf.push(c);
        rest = &rest[c.len_utf8()..];
    }
    flush(&mut buf, &mut out);
    out
}

/// Right-pad with spaces to `width` display columns, so a background
/// colour fills the whole row instead of stopping at the text.
fn pad_to(s: &str, width: usize) -> String {
    let w = s.width();
    format!("{s}{}", " ".repeat(width.saturating_sub(w)))
}

fn wrap_plain(s: &str, width: usize) -> Vec<String> {
    let width = width.max(4);
    let mut out = vec![String::new()];
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw > width {
            out.push(String::new());
            w = 0;
        }
        if let Some(l) = out.last_mut() {
            l.push(c)
        }
        w += cw;
    }
    out
}

/// Word-wrap styled spans.
fn wrap_spans(spans: Vec<Tagged>, width: usize) -> Vec<Vec<Tagged>> {
    let width = width.max(4);
    let mut lines: Vec<Vec<Tagged>> = vec![vec![]];
    let mut w = 0usize;
    for (span, link) in spans {
        let style = span.style;
        // Split into words keeping the spaces attached.
        let text = span.content.to_string();
        for word in text.split_inclusive(' ') {
            let ww = word.width();
            if w + ww.min(width) > width && w > 0 {
                lines.push(vec![]);
                w = 0;
            }
            if ww > width {
                for chunk in wrap_plain(word, width) {
                    if w > 0 {
                        lines.push(vec![]);
                    }
                    w = chunk.width();
                    if let Some(l) = lines.last_mut() {
                        l.push((Span::styled(chunk, style), link))
                    }
                }
                continue;
            }
            let word = if w == 0 {
                word.trim_start().to_string()
            } else {
                word.to_string()
            };
            w += word.width();
            if let Some(l) = lines.last_mut() {
                l.push((Span::styled(word, style), link))
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyCode;
    /// `BUZZ_VIM_SHOT=dir cargo test shot_` writes cell dumps of screens
    /// that need data the relay won't give us (your agents' live frames);
    /// `tools/shot.py` turns them into PNGs.
    #[test]
    fn shot_agents_screen() {
        let Ok(dir) = std::env::var("BUZZ_VIM_SHOT") else {
            return;
        };
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let k = Keys::generate();
        let mut app = App::new(k.public_key().to_hex(), None);
        let root = EventBuilder::new(
            Kind::Custom(9),
            "Can you make timestamps say minutes ago? And hours",
        )
        .tags([Tag::parse(["h", "c1"]).unwrap()])
        .sign_with_keys(&k)
        .unwrap();
        let rid = root.id.to_hex();
        app.store.apply(&root);
        app.store.channel_mut("c1").name = "buzz-vim".into();
        app.store.channel_mut("c2").name = "almanac-restructuring".into();
        app.tabs = vec!["c1".into(), "c2".into()];
        for (pk, name) in [
            ("a1", "taskbot"),
            ("a2", "judgebot"),
            ("a3", "labbot"),
            ("a4", "macbot"),
        ] {
            app.agents.own(pk, name);
            app.agents.presence(pk, "online");
        }
        let busy = |app: &mut App, pk: &str, ch: &str, root: &str, tools: &[&str], said: &str| {
            let mut evs = vec![
                serde_json::json!({"kind": "turn_started", "channelId": ch, "payload": {"threadRootEventId": root}}),
            ];
            for t in tools {
                evs.push(serde_json::json!({"kind": "acp_read", "payload": {"params": {"update": {"sessionUpdate": "tool_call", "title": t}}}}));
            }
            evs.push(serde_json::json!({"kind": "acp_read", "payload": {"params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"text": said}}}}}));
            app.agents.frame(
                pk,
                &serde_json::json!({"kind": "batch", "payload": {"events": evs}}),
            );
        };
        busy(
            &mut app,
            "a1",
            "c1",
            &rid,
            &["Read src/ui.rs", "Edit src/ui.rs", "Bash: cargo test"],
            "the identicons read better on a tile, checking the agents screen next",
        );
        busy(
            &mut app,
            "a2",
            "c2",
            "",
            &["Bash: buzz pr view 1078", "Read crates/registry.rs"],
            "reviewing the registry change",
        );
        app.agents.metric(
            "a3",
            &serde_json::json!({"model": "sonnet", "turn": {"totalTokens": 5200, "costUsd": 0.18}}),
        );
        for (pk, used) in [("a1", 141_600), ("a3", 38_000)] {
            app.agents.frame(pk, &serde_json::json!({"kind": "acp_read", "channelId": "c1", "payload": {"params": {"update": {"sessionUpdate": "usage_update", "used": used, "size": 1000000}}}}));
        }
        app.agents_view = true;
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 34)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        dump(t.backend().buffer(), &format!("{dir}/agents.cells"));
    }

    /// The loading garden as it grows, then a channel in the light theme.
    #[test]
    fn shot_garden_and_light() {
        let Ok(dir) = std::env::var("BUZZ_VIM_SHOT") else {
            return;
        };
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let mut app = App::new("me".into(), None);
        app.store.channel_mut("c1").name = "buzz-vim".into();
        app.store.channel_mut("c2").name = "beacon".into();
        app.store.channel_mut("c2").unread.insert("x".into(), 1);
        app.tabs = vec!["c1".into(), "c2".into()];
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        for tick in [1, 6, 14, 26, 40, 52, 60] {
            app.tick = tick;
            t.draw(|f| draw(f, &mut app)).unwrap();
            dump(
                t.backend().buffer(),
                &format!("{dir}/garden-{tick:02}.cells"),
            );
        }
        let mut post = |who: &Keys, text: &str| {
            let ev = EventBuilder::new(Kind::Custom(9), text)
                .tags([Tag::parse(["h", "c1"]).unwrap()])
                .sign_with_keys(who)
                .unwrap();
            app.store.apply(&ev);
            ev.id.to_hex()
        };
        let (a, b) = (Keys::generate(), Keys::generate());
        post(&a, "Can you detect the Mac's light versus dark mode?");
        let yes = post(
            &b,
            "Yes. It follows the system setting and re-checks every 2 s.",
        );
        post(&a, "and unread dots on the tabs too");
        app.store.channel_mut("c1").loaded = true;
        app.selected.insert("c1".into(), yes);
        for light in [false, true] {
            crate::theme::set_light(light);
            t.draw(|f| draw(f, &mut app)).unwrap();
            dump(
                t.backend().buffer(),
                &format!(
                    "{dir}/channel-{}.cells",
                    if light { "light" } else { "dark" }
                ),
            );
        }
        crate::theme::set_light(false);
    }

    /// A channel in the operator loop: header, items, the watcher waiting
    /// on lucian with a ping, a crash notice, and a few messages.
    fn loop_fixture() -> App {
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let ch = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let (lucian, bot, watcher) = (Keys::generate(), Keys::generate(), Keys::generate());
        let bk = bot.public_key().to_hex();
        let mut app = App::new(lucian.public_key().to_hex(), None);
        app.checklists = crate::checklist::Checklists::new(crate::checklist::Trust {
            owner: lucian.public_key().to_hex(),
            watchers: vec![watcher.public_key().to_hex()],
        });
        for (k, name, agent) in [(&lucian, "lucian", false), (&bot, "taskbot", true)] {
            app.store.profiles.insert(
                k.public_key().to_hex(),
                crate::model::Profile {
                    name: name.into(),
                    is_agent: agent,
                    ..Default::default()
                },
            );
        }
        app.store.channel_mut(ch).name = "operator-loop".into();
        app.store.channel_mut("c2").name = "beacon".into();
        app.store.channel_mut(crate::quick::CHANNEL_ID).name = "quick".into();
        app.tabs = vec![ch.into(), "c2".into()];
        let now = crate::sync::now();
        let rec = |k: &Keys, kind: u16, d: String, at: u64, v: serde_json::Value| {
            EventBuilder::new(Kind::Custom(kind), v.to_string())
                .tags(
                    [
                        vec!["d".to_string(), d],
                        vec!["h".into(), ch.into()],
                        vec!["t".into(), "buzz-checklist".into()],
                        vec!["channel".into(), ch.into()],
                        vec![
                            "checklist-type".into(),
                            match kind {
                                30470 => "item",
                                30471 => "header",
                                _ => "watch",
                            }
                            .into(),
                        ],
                    ]
                    .into_iter()
                    .map(|t| Tag::parse(t).unwrap()),
                )
                .custom_created_at(Timestamp::from(at))
                .sign_with_keys(k)
                .unwrap()
        };
        app.checklists.apply(&rec(&bot, 30471, format!("buzz-checklist/header/{ch}/{bk}"), now - 3000,
            serde_json::json!({"v": 1, "title": "Operator loop: buzz-vim", "mode": "running", "go": "b756649f",
                "resume": {"worktree": "buzz-vim-oploop", "branch": "agent/operator-loop", "worklog": "2026-10-18_OPERATOR_LOOP.md"}})));
        let items = [
            (
                "a1",
                "Reconcile the list with the conversation",
                "done",
                false,
                Some("first"),
                vec!["msg:7a1d46eb"],
                "",
                "",
            ),
            (
                "a2",
                "Checklist pane per channel",
                "done",
                false,
                None,
                vec!["commit:873d8c3", "url:https://buzz.gitcoin.co/pr/12"],
                "Items in order with status, release flag and evidence; **details** on select.",
                "",
            ),
            (
                "a3",
                "Status line per channel",
                "open",
                false,
                None,
                vec![],
                "Mode, watcher state with the ping link, open/done counts, crashes today.",
                "",
            ),
            ("a4", "Q pop-up", "open", false, None, vec![], "", ""),
            (
                "a5",
                "Migrate the prod relay to the patched image",
                "open",
                true,
                None,
                vec![],
                "Needs the relay patch from R0.",
                "",
            ),
            (
                "a6",
                "Wrap-up: voiceover demo video + plain report",
                "open",
                false,
                Some("last"),
                vec![],
                "",
                "",
            ),
        ];
        for (i, (id, text, status, release, standing, ev, details, q)) in
            items.into_iter().enumerate()
        {
            app.checklists.apply(&rec(&bot, 30470, format!("buzz-checklist/item/{ch}/{bk}/000000{id}"), now - 2000 + i as u64,
                serde_json::json!({"v": 1, "text": text, "details": details, "status": status, "release": release,
                    "order": i, "standing": standing, "evidence": ev, "parked_question": q})));
        }
        app.checklists.apply(&rec(
            &watcher,
            30472,
            format!("buzz-checklist/watch/{ch}"),
            now - 60,
            serde_json::json!({"v": 1, "state": "waiting_on_lucian", "since": now - 25 * 60,
                "thread": "5dbdf585", "ping": "c0ffee01", "nudges": 1}),
        ));
        let mut post = |who: &Keys, text: &str, at: u64| {
            let ev = EventBuilder::new(Kind::Custom(9), text)
                .tags([Tag::parse(["h", ch]).unwrap()])
                .custom_created_at(Timestamp::from(at))
                .sign_with_keys(who)
                .unwrap();
            app.store.apply(&ev);
            app.checklists
                .note_message(ch, &ev.id.to_hex(), at, &ev.content);
        };
        post(&lucian, "go: build the operator loop", now - 3000);
        post(
            &bot,
            "⚠ agent process crashed (exit 137); respawned",
            // Today's, also in the first 20 minutes after midnight.
            (now - 1200).max(crate::checklist::local_midnight(now)),
        );
        post(
            &bot,
            "Parked the relay item: restart prod tonight or wait for the nightly? @lucian",
            now - 25 * 60,
        );
        app.store.channel_mut(ch).loaded = true;
        app
    }

    fn screen_text(app: &mut App, w: u16, h: u16) -> String {
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, app)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
            .collect()
    }

    /// An open ask in #control: the status line names its level, and it
    /// goes once the ask closes.
    #[test]
    fn an_open_ask_shows_on_the_status_line() {
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let mut app = loop_fixture();
        let bot = Keys::generate();
        let op = app.checklists.trust.owner.clone();
        let ctl = app.control.channel.clone();
        let fence = crate::control::DETAILS_FENCE;
        let d = r#"{"level":"hurting","what":"relay down","do":"restart","cost":"prod","channel":"c","link":"l"}"#;
        let ask = EventBuilder::new(
            Kind::Custom(9),
            format!("Prod hurting: relay down\n\n{fence}\n{d}\n```"),
        )
        .tags(
            [
                vec!["h", ctl.as_str()],
                vec!["control-topic", "ask"],
                vec!["control-action", "go", "👍"],
                vec!["control-approver", op.as_str()],
            ]
            .map(|t| Tag::parse(t).unwrap()),
        )
        .custom_created_at(Timestamp::from(crate::sync::now() - 60))
        .sign_with_keys(&bot)
        .unwrap();
        assert!(app.control.apply(&ask));
        let s = screen_text(&mut app, 120, 34);
        assert!(s.contains("ask: hurting"), "{s}");
        assert_eq!(app.needs[0].text, "relay down");
        let close = EventBuilder::new(Kind::Custom(9), "fixed")
            .tags(
                [
                    vec!["h", ctl.as_str()],
                    vec!["e", &ask.id.to_hex(), "", "root"],
                    vec!["control-status", "closed", "withdrawn"],
                ]
                .map(|t| Tag::parse(t).unwrap()),
            )
            .sign_with_keys(&bot)
            .unwrap();
        assert!(app.control.apply(&close));
        assert!(!screen_text(&mut app, 120, 34).contains("ask: "));
    }

    /// A second list in the loop channel: the status line says contested
    /// with both creators, no list shows, and a needs row asks for a driver.
    #[test]
    fn a_contested_channel_says_so() {
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let mut app = loop_fixture();
        let ch = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let x = Keys::generate();
        let xk = x.public_key().to_hex();
        let d = format!("buzz-checklist/header/{ch}/{xk}");
        let ev = EventBuilder::new(Kind::Custom(30471), r#"{"title":"x","mode":"running"}"#)
            .tags(
                [
                    ["d", d.as_str()],
                    ["h", ch],
                    ["t", "buzz-checklist"],
                    ["channel", ch],
                    ["checklist-type", "header"],
                ]
                .map(|t| Tag::parse(t).unwrap()),
            )
            .custom_created_at(Timestamp::from(crate::sync::now() - 100))
            .sign_with_keys(&x)
            .unwrap();
        assert!(app.checklists.apply(&ev));
        let s = screen_text(&mut app, 120, 34);
        assert!(s.contains("contested: ") && s.contains("taskbot"), "{s}");
        assert!(s.contains(&format!("{}…", &xk[..8])), "{s}");
        assert!(!s.contains("RUNNING") && !s.contains("3 open"), "{s}");
        assert!(
            app.needs
                .iter()
                .any(|r| r.text == "two lists claim this channel; pick a driver"),
            "{:?}",
            app.needs
        );
    }

    /// A v4 list (NIP-CK, Big items and sub-items) in the loop channel:
    /// big items with their sub-items indented under them, a proposed big
    /// item, the derived states, start times and a sub-item's notes. Also
    /// a README shot with `BUZZ_VIM_SHOT`.
    #[test]
    fn checklist_pane_nests_sub_items_under_big_items() {
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let ch = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let mut app = loop_fixture();
        let (lucian, bot) = (Keys::generate(), Keys::generate());
        let bk = bot.public_key().to_hex();
        app.store.profiles.insert(
            bk.clone(),
            crate::model::Profile {
                name: "taskbot".into(),
                ..Default::default()
            },
        );
        app.checklists = crate::checklist::Checklists::new(crate::checklist::Trust {
            owner: lucian.public_key().to_hex(),
            watchers: vec![],
        });
        let now = crate::sync::now();
        let sign = |k: &Keys, kind: u16, tags: Vec<Vec<String>>, at: u64, content: String| {
            EventBuilder::new(Kind::Custom(kind), content)
                .tags(tags.into_iter().map(|t| Tag::parse(t).unwrap()))
                .custom_created_at(Timestamp::from(at))
                .sign_with_keys(k)
                .unwrap()
        };
        let base = |ty: &str| -> Vec<Vec<String>> {
            [
                ["h", ch],
                ["t", "buzz-checklist"],
                ["channel", ch],
                ["checklist-type", ty],
            ]
            .map(|t| t.map(String::from).to_vec())
            .to_vec()
        };
        let item_d = |id: &str| format!("buzz-checklist/item/{ch}/{bk}/{id}");
        let mut head = base("header");
        head.push(vec!["d".into(), format!("buzz-checklist/header/{ch}/{bk}")]);
        let v = serde_json::json!({"v": 1, "title": "Checklist v4", "mode": "running"});
        app.checklists
            .apply(&sign(&bot, 30471, head, now - 9000, v.to_string()));
        let ago = |m: u64| now - m * 60;
        let items = [
            (
                "0000000a",
                serde_json::json!({"text": "W2 buzz-vim shows sub-items", "order": 1000}),
            ),
            (
                "000000a1",
                serde_json::json!({"text": "core reads v4", "parent": "0000000a",
                "started_at": ago(90), "status": "done", "done_at": ago(40), "evidence": ["commit:4c1d2e0"]}),
            ),
            (
                "000000a2",
                serde_json::json!({"text": "terminal and iOS show it", "parent": "0000000a",
                "started_at": ago(35)}),
            ),
            (
                "0000000b",
                serde_json::json!({"text": "K2 simplicity brief", "order": 2000}),
            ),
            (
                "000000b1",
                serde_json::json!({"text": "edit agents/simplicity.md", "parent": "0000000b"}),
            ),
            (
                "0000000c",
                serde_json::json!({"text": "R1 flow-retro skill", "order": 3000,
                "request": "ab".repeat(32)}),
            ),
            (
                "0000000d",
                serde_json::json!({"text": "D1 deploy", "order": 4000, "release": true}),
            ),
            (
                "0000000e",
                serde_json::json!({"text": "S1 spec", "order": 500, "simple_at": ago(5),
                "evidence": ["msg:".to_string() + &"cd".repeat(32)]}),
            ),
            (
                "000000e1",
                serde_json::json!({"text": "NIP-CK v4 section", "parent": "0000000e",
                "started_at": ago(200), "status": "done", "done_at": ago(100), "evidence": ["commit:e7ed846"]}),
            ),
            (
                "000000ff",
                serde_json::json!({"text": "wrap-up: demo + report", "order": 1e9, "standing": "last"}),
            ),
        ];
        for (id, v) in items {
            let mut t = base("item");
            t.push(vec!["d".into(), item_d(id)]);
            app.checklists
                .apply(&sign(&bot, 30470, t, now - 8000, v.to_string()));
        }
        let mut t = base("note");
        t.push(vec![
            "a".into(),
            format!("30470:{bk}:{}", item_d("000000a2")),
        ]);
        let note = "Handoff: core + terminal done; iOS needs macbot.";
        app.checklists
            .apply(&sign(&bot, 40470, t, ago(10), note.into()));
        app.on_term(crossterm::event::Event::Key(KeyCode::Char('c').into()));
        let s = screen_text(&mut app, 120, 34);
        let at = |t: &str| s.find(t).unwrap_or_else(|| panic!("{t} missing:\n{s}"));
        // The started big item (by its first sub-item's start)
        // with its sub-items under it, oldest start first; never started;
        // proposed; release; wrap-up; the done big item with its sub-item.
        let order = [
            "W2 buzz-vim",
            "   ○ terminal and iOS",
            "   ✓ core reads v4",
            "K2 simplicity",
            "   ○ edit agents",
            "R1 flow-retro",
            "release D1",
            "wrap-up",
            "✓ S1 spec",
            "   ✓ NIP-CK v4 section",
        ];
        for w in order.windows(2) {
            assert!(at(w[0]) < at(w[1]), "{} before {}:\n{s}", w[0], w[1]);
        }
        let row = |t: &str| s.lines().find(|l| l.contains(t)).unwrap().to_string();
        assert!(row("R1 flow-retro").contains("proposed"), "{s}");
        let started = format!("started {}", crate::checklist::done_label(ago(35), now));
        assert!(row("terminal and iOS").contains(&started), "{s}");
        // The started sub-item's details show its note.
        app.on_term(crossterm::event::Event::Key(KeyCode::Char('j').into()));
        let s = screen_text(&mut app, 120, 34);
        assert!(
            s.contains("note · taskbot") && s.contains("Handoff: core + terminal"),
            "{s}"
        );
        if let Ok(dir) = std::env::var("BUZZ_VIM_SHOT") {
            let mut t =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 34)).unwrap();
            t.draw(|f| draw(f, &mut app)).unwrap();
            dump(t.backend().buffer(), &format!("{dir}/checklist-v4.cells"));
        }
    }

    /// The subscription label and a long checklist summary share the
    /// status line: the summary is cut short, never written over the label.
    #[test]
    fn status_line_keeps_the_subscription_label_beside_the_summary() {
        use crate::subscription::{D_MAP, Subscriptions, Trust};
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let mut app = loop_fixture();
        let op = Keys::generate();
        app.subscriptions = Subscriptions::new(Trust {
            operators: vec![op.public_key().to_hex()],
            publishers: vec![],
        });
        let ev = EventBuilder::new(Kind::from(30078u16), r#"{"default":"kevin"}"#)
            .tags([Tag::parse(["d", D_MAP]).unwrap()])
            .sign_with_keys(&op)
            .unwrap();
        assert!(app.subscriptions.apply(&ev));
        let s = screen_text(&mut app, 80, 34);
        let row = s
            .lines()
            .find(|l| l.contains("RUNNING"))
            .unwrap_or_else(|| panic!("{s}"));
        assert!(row.contains("sub kevin (default)"), "{row}");
    }

    #[test]
    fn status_line_and_checklist_pane_show_the_loop() {
        let mut app = loop_fixture();
        let s = screen_text(&mut app, 120, 34);
        assert!(s.contains("RUNNING"), "{s}");
        assert!(s.contains("waiting on lucian 25m"), "{s}");
        assert!(
            s.contains("ping ↗") && s.contains("4 open · 2 done") && !s.contains("parked"),
            "{s}"
        );
        assert!(
            s.contains("1 crash today") && s.contains("c checklist"),
            "{s}"
        );
        // The ping is a link: f and a click find it.
        let ping = app.links.iter().find(|l| l.key.0 == "status").unwrap();
        assert!(
            ping.url.ends_with("id=c0ffee01&thread=5dbdf585"),
            "{}",
            ping.url
        );
        app.on_term(crossterm::event::Event::Key(KeyCode::Char('c').into()));
        let s = screen_text(&mut app, 120, 34);
        assert!(
            s.contains("›  checklist") && s.contains("Operator loop: buzz-vim"),
            "{s}"
        );
        // Open items in list order, the release one leading with its
        // marker just above the wrap-up; then the done ones, the latest
        // tick first, each with its time (the done standing first item
        // sinks too).
        let at = |t: &str| s.find(t).unwrap();
        assert!(
            at("Status line per channel") < at("○ release Migrate the prod relay")
                && at("○ release Migrate the prod relay") < at("Wrap-up: voiceover")
                && at("Wrap-up: voiceover") < at("Checklist pane per channel")
                && at("Checklist pane per channel") < at("Reconcile the list"),
            "{s}"
        );
        let now = crate::sync::now();
        let ticked = crate::checklist::done_label(now - 1999, now);
        let row = s
            .lines()
            .find(|l| l.contains("Checklist pane per"))
            .unwrap();
        assert!(row.contains(&ticked), "{s}");
        // Details of the picked item, its evidence linked.
        for _ in 0..2 {
            app.on_term(crossterm::event::Event::Key(KeyCode::Char('j').into()));
        }
        let s = screen_text(&mut app, 120, 34);
        assert!(
            s.contains("release: needs lucian") && s.contains("by taskbot"),
            "{s}"
        );
        app.on_term(crossterm::event::Event::Key(KeyCode::Char('j').into()));
        app.on_term(crossterm::event::Event::Key(KeyCode::Char('j').into()));
        let s = screen_text(&mut app, 120, 34);
        assert!(s.contains(&format!("done {ticked}")), "{s}");
        assert!(
            s.contains("commit:873d8c3") && s.contains("details on select"),
            "{s}"
        );
        assert!(
            app.links
                .iter()
                .any(|l| l.url == "https://buzz.gitcoin.co/pr/12")
        );
        // Narrow: details under the list.
        let s = screen_text(&mut app, 80, 34);
        assert!(s.contains("commit:873d8c3"), "{s}");
        // No records: no status line, and the pane says how to start one.
        app.on_term(crossterm::event::Event::Key(KeyCode::Char('L').into()));
        let s = screen_text(&mut app, 120, 34);
        assert!(s.contains("no checklist in this channel"), "{s}");
    }

    #[test]
    fn the_q_box_shows_what_it_sends() {
        let mut app = loop_fixture();
        app.channels_loaded = true;
        app.on_term(crossterm::event::Event::Key(KeyCode::Char('Q').into()));
        for c in "why is the relay item waiting?".chars() {
            app.on_term(crossterm::event::Event::Key(KeyCode::Char(c).into()));
        }
        let s = screen_text(&mut app, 120, 34);
        assert!(s.contains("Q · ask taskbot in #quick"), "{s}");
        assert!(s.contains("^q again: + #operator-loop"), "{s}");
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::new(
                KeyCode::Char('q'),
                crossterm::event::KeyModifiers::CONTROL,
            ),
        ));
        let s = screen_text(&mut app, 120, 34);
        assert!(
            s.contains("#operator-loop: its id, link and latest 30 messages"),
            "{s}"
        );
        app.mode = Mode::Help;
        let s = screen_text(&mut app, 120, 50);
        assert!(
            s.contains("Q box (q Q ^q)") && s.contains("checklist"),
            "{s}"
        );
    }

    /// The operator loop pane, status line and Q box, for README shots.
    #[test]
    fn shot_operator_loop() {
        let Ok(dir) = std::env::var("BUZZ_VIM_SHOT") else {
            return;
        };
        let mut app = loop_fixture();
        app.channels_loaded = true;
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 34)).unwrap();
        let mut shot = |app: &mut App, name: &str| {
            t.draw(|f| draw(f, app)).unwrap();
            dump(t.backend().buffer(), &format!("{dir}/{name}.cells"));
        };
        shot(&mut app, "loop-status");
        let key = |app: &mut App, k: crossterm::event::KeyEvent| {
            app.on_term(crossterm::event::Event::Key(k))
        };
        key(&mut app, KeyCode::Char('c').into());
        key(&mut app, KeyCode::Char('j').into());
        shot(&mut app, "loop-checklist");
        for _ in 0..3 {
            key(&mut app, KeyCode::Char('j').into());
        }
        shot(&mut app, "loop-checklist-release");
        key(&mut app, KeyCode::Esc.into());
        key(&mut app, KeyCode::Char('Q').into());
        for c in "why is the relay item waiting?".chars() {
            key(&mut app, KeyCode::Char(c).into());
        }
        shot(&mut app, "loop-q");
        key(
            &mut app,
            crossterm::event::KeyEvent::new(
                KeyCode::Char('q'),
                crossterm::event::KeyModifiers::CONTROL,
            ),
        );
        shot(&mut app, "loop-q-channel");
    }

    /// A busy channel, dark and light.
    #[test]
    fn shot_palettes() {
        let Ok(dir) = std::env::var("BUZZ_VIM_SHOT") else {
            return;
        };
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let mut app = App::new("me".into(), None);
        app.store.channel_mut("c1").name = "buzz-vim".into();
        app.store.channel_mut("c2").name = "beacon".into();
        app.store.channel_mut("c3").name = "almanac".into();
        app.store.channel_mut("c2").unread.insert("x".into(), 1);
        app.tabs = vec!["c1".into(), "c2".into(), "c3".into()];
        let (a, b, c) = (Keys::generate(), Keys::generate(), Keys::generate());
        for (k, name) in [(&a, "lucian"), (&b, "taskbot"), (&c, "judgebot")] {
            app.store.profiles.insert(
                k.public_key().to_hex(),
                crate::model::Profile {
                    name: name.into(),
                    is_agent: name != "lucian",
                    ..Default::default()
                },
            );
        }
        let mut post = |who: &Keys, text: &str| {
            let ev = EventBuilder::new(Kind::Custom(9), text)
                .tags([Tag::parse(["h", "c1"]).unwrap()])
                .sign_with_keys(who)
                .unwrap();
            app.store.apply(&ev);
            ev.id.to_hex()
        };
        post(
            &a,
            "Can we get **soft pastels** that read the same in grayscale?",
        );
        let sel = post(
            &b,
            "Yes. Each step keeps its gray's luminance:\n```rust\nlet y = 0.2126 * r + 0.7152 * g + 0.0722 * b;\n```\nUnder the Mac filter it reads as gray.",
        );
        post(&a, "@taskbot nice, trying it with the Mac filter on");
        post(
            &c,
            "@lucian every name gets its own hue, same gray underneath",
        );
        app.store.channel_mut("c1").loaded = true;
        app.selected.insert("c1".into(), sel);
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        for light in [false, true] {
            crate::theme::set_light(light);
            t.draw(|f| draw(f, &mut app)).unwrap();
            let mode = if light { "light" } else { "dark" };
            dump(t.backend().buffer(), &format!("{dir}/pal-{mode}.cells"));
        }
        crate::theme::set_light(false);
    }

    /// Two channels' routing logs from the watcher, with the stop messages
    /// and the ping held: the mock's routes, smaller.
    fn routing_fixture() -> App {
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let (lucian, bot, watcher) = (Keys::generate(), Keys::generate(), Keys::generate());
        let mut app = App::new(lucian.public_key().to_hex(), None);
        app.checklists = crate::checklist::Checklists::new(crate::checklist::Trust {
            owner: lucian.public_key().to_hex(),
            watchers: vec![watcher.public_key().to_hex()],
        });
        for (k, name) in [
            (&lucian, "lucian"),
            (&bot, "taskbot"),
            (&watcher, "watcher"),
        ] {
            app.store.profiles.insert(
                k.public_key().to_hex(),
                crate::model::Profile {
                    name: name.into(),
                    is_agent: name != "lucian",
                    ..Default::default()
                },
            );
        }
        let (c1, c2) = ("c1", "c2");
        app.store.channel_mut(c1).name = "techne-sdk-shape".into();
        app.store.channel_mut(c2).name = "buzz-vim".into();
        app.tabs = vec![c1.into(), c2.into()];
        let now = crate::sync::now();
        let mut post = |who: &Keys, ch: &str, text: &str, at: u64| {
            let ev = EventBuilder::new(Kind::Custom(9), text)
                .tags([Tag::parse(["h", ch]).unwrap()])
                .custom_created_at(Timestamp::from(at))
                .sign_with_keys(who)
                .unwrap();
            app.store.apply(&ev);
            ev.id.to_hex()
        };
        let ask = post(
            &bot,
            c1,
            "Should staging get the new read role tonight?",
            now - 300,
        );
        let ping = post(
            &watcher,
            c1,
            "@lucian taskbot asks: should staging get the new read role tonight?",
            now - 295,
        );
        let done = post(&bot, c2, "Pushed agent/routing, tests green.", now - 900);
        let nudge = post(
            &watcher,
            c2,
            "@taskbot the list is still running: next item?",
            now - 890,
        );
        let d = |at: u64,
                 stop: &str,
                 stage: &str,
                 jev: Option<&str>,
                 model: Option<&str>,
                 out: &str,
                 posts: &[&str],
                 reason: &str| {
            serde_json::json!({"at": at, "thread": stop, "stop": stop, "trigger": "idle",
                "stage": stage, "jev": jev, "model": model, "outcome": out, "posts": posts,
                "state": if out == "ping" { "waiting_on_lucian" } else { "working" }, "reason": reason})
        };
        let mut l1 = vec![];
        let mut l2 = vec![];
        for i in 0..18 {
            l1.push(d(
                now - 2950 - i * 600,
                "",
                "not_running",
                None,
                None,
                "none",
                &[],
                "list ideating",
            ));
        }
        // The retired other-thread rule: in no count, only the footer.
        for i in 0..2 {
            l1.push(d(
                now - 2500 - i * 60,
                "",
                "not_work_thread",
                None,
                None,
                "none",
                &[],
                "not the work thread of a running channel; no action",
            ));
        }
        // The flat-channel rule: a newer message in another thread, which
        // is judged and counted itself. Footer only, never "Jev: other".
        for i in 0..3 {
            l1.push(d(
                now - 2400 - i * 60,
                "",
                "newer_elsewhere",
                None,
                None,
                "none",
                &[],
                "the channel's newest message is in another thread; no action here",
            ));
        }
        for i in 0..4 {
            l2.push(d(
                now - 7200 - i * 900,
                "",
                "turn_started",
                None,
                None,
                "none",
                &[],
                "a turn started",
            ));
        }
        for i in 0..5 {
            l2.push(d(
                now - 1200 - i * 400,
                &done,
                "judged",
                Some(if i % 2 == 0 {
                    "will_continue"
                } else {
                    "cut_off"
                }),
                None,
                "nudge",
                &[&nudge],
                "list running, agent stopped mid-list",
            ));
        }
        l2.push(d(
            now - 890,
            &done,
            "judged",
            Some("reported_done"),
            None,
            "nudge",
            &[&nudge],
            "reported done, open items left",
        ));
        l2.push(d(
            now - 2000,
            &done,
            "judged",
            Some("waiting_on_agent"),
            None,
            "none",
            &[],
            "waiting on judgebot's review",
        ));
        l1.push(d(
            now - 1500,
            &ask,
            "judged",
            Some("asks_decision"),
            Some("agent_decides"),
            "nudge",
            &[&nudge],
            "the agent can pick the test fixture",
        ));
        l1.push(d(
            now - 4 * 86_400,
            &ask,
            "judged",
            Some("needs_access"),
            Some("not_a_question"),
            "none",
            &[],
            "rhetorical",
        ));
        l1.push(d(
            now - 295,
            &ask,
            "judged",
            Some("asks_decision"),
            Some("needs_owner"),
            "ping",
            &[&ping],
            "staging write, release step",
        ));
        for (ch, ds) in [(c1, l1), (c2, l2)] {
            let ev = EventBuilder::new(
                Kind::Custom(30472),
                serde_json::json!({"v": 1, "decisions": ds}).to_string(),
            )
            .tags(
                [
                    ["d", &format!("buzz-checklist/routing/{ch}")],
                    ["h", ch],
                    ["t", "buzz-checklist"],
                    ["channel", ch],
                    ["checklist-type", "routing"],
                ]
                .map(|[a, b]| Tag::parse([a, b]).unwrap()),
            )
            .custom_created_at(Timestamp::from(now - 290))
            .sign_with_keys(&watcher)
            .unwrap();
            assert!(app.checklists.apply(&ev));
        }
        for ch in [c1, c2] {
            let ev = EventBuilder::new(
                Kind::Custom(30472),
                serde_json::json!({"v": 1, "state": "working"}).to_string(),
            )
            .tags(
                [
                    ["d", &format!("buzz-checklist/watch/{ch}")],
                    ["h", ch],
                    ["t", "buzz-checklist"],
                    ["channel", ch],
                    ["checklist-type", "watch"],
                ]
                .map(|[a, b]| Tag::parse([a, b]).unwrap()),
            )
            .custom_created_at(Timestamp::from(now - 290))
            .sign_with_keys(&watcher)
            .unwrap();
            assert!(app.checklists.apply(&ev));
        }
        app.store.channel_mut(c1).loaded = true;
        app.store.channel_mut(c2).loaded = true;
        app
    }

    /// `w`: the pipeline: strips peeling into cards with their outcome
    /// lines, quiet checks with the remainder folded in, the totals; t
    /// steps the window; ⏎ samples the picked card or line, s samples
    /// another, ⏎ again is its Why with each step's record; esc walks back
    /// out.
    #[test]
    fn the_routing_view_samples_and_explains() {
        let mut app = routing_fixture();
        let key = |app: &mut App, c: KeyCode| app.on_term(crossterm::event::Event::Key(c.into()));
        key(&mut app, KeyCode::Char('w'));
        assert!(app.routing_view);
        let s = screen_text(&mut app, 120, 60);
        for want in [
            " 24h ",
            "31 stops in 24h",
            "31 stops seen",
            "  Is the list running?",
            "┗━━━━━━━━━━ 18 → ▌▶ List not running",
            "▌nobody said go; the watcher stays out",
            "▌● — no action 18",
            "13 running. Settled before Jev?",
            " 4 → ▌Settled before Jev",
            "▌the watcher acted without asking Jev",
            "▌    a turn started while judging",
            "9 sent to Jev. Jev: what kind of stop?",
            "other 0 (not drawn)",
            " 5 → ▌Jev: keeps going",
            "▌● ↻ nudged agent 5",
            "▌    told to carry on with the list",
            " 1 → ▌Jev: finished",
            " 1 → ▌Jev: waiting on a bot",
            "2 asks something. Claude: who should answer?",
            " 1 → ▌Claude: agent decides",
            "▌    told to decide it and carry on",
            "┗━━━━━━━━━━━━━━━━━━━ 1 → ▌Claude: needs you",
            "pinged you 1",
            "All 31 stops ended as",
            "● — 23 no action",
            "● ↻ 7 nudged",
        ] {
            assert!(s.contains(want), "{want}\n{s}");
        }
        // Zero streams are not drawn; the retired rule's stops are only
        // the footer's.
        assert!(!s.contains("not a question"), "{s}");
        assert!(
            s.contains("Not counted: 2 decisions from a retired rule"),
            "{s}"
        );
        assert!(
            s.contains("3 stops with a newer message in another thread"),
            "{s}"
        );
        assert!(!s.contains("Jev: other"), "{s}");
        // A click picks a card's outcome line, a second click samples it.
        let hit = app
            .hits
            .iter()
            .find(|(_, h)| {
                *h == Hit::RoutingPick(crate::routing::Pick {
                    lane: crate::routing::Lane::KeepsGoing,
                    outcome: Some(crate::routing::Outcome::Nudge),
                })
            })
            .map(|(r, _)| *r)
            .unwrap();
        let click = |app: &mut App| {
            app.on_term(crossterm::event::Event::Mouse(
                crossterm::event::MouseEvent {
                    kind: crossterm::event::MouseEventKind::Down(
                        crossterm::event::MouseButton::Left,
                    ),
                    column: hit.x + 1,
                    row: hit.y,
                    modifiers: crossterm::event::KeyModifiers::NONE,
                },
            ))
        };
        click(&mut app);
        assert_eq!(app.routing_pick.label(), "Jev: keeps going · nudged agent");
        assert!(app.routing_sample.is_none());
        click(&mut app);
        let s = screen_text(&mut app, 120, 60);
        assert!(
            s.contains("sample 1 of 5 · Jev: keeps going · nudged agent"),
            "{s}"
        );
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Char('g'));
        // The window: 7d takes in the 4-day-old one; 1h drops most.
        key(&mut app, KeyCode::Char('t'));
        let s = screen_text(&mut app, 120, 60);
        assert!(
            s.contains("32 stops in 7d") && s.contains("▌Claude: not a question"),
            "{s}"
        );
        key(&mut app, KeyCode::Char('t'));
        let s = screen_text(&mut app, 120, 40);
        assert!(s.contains("11 stops in 1h"), "{s}");
        key(&mut app, KeyCode::Char('t'));
        assert_eq!(app.routing_window, crate::routing::Window::Day);
        // ⇥ walks each card, then its outcome lines: 5 is "keeps going ·
        // nudged agent", 12 the "needs you" card.
        for _ in 0..5 {
            key(&mut app, KeyCode::Tab);
        }
        assert_eq!(app.routing_pick.label(), "Jev: keeps going · nudged agent");
        assert!(screen_text(&mut app, 120, 60).contains("▌▶ ● ↻ nudged agent 5"));
        for _ in 0..7 {
            key(&mut app, KeyCode::Tab);
        }
        assert_eq!(app.routing_pick.label(), "Claude: needs you");
        assert!(screen_text(&mut app, 120, 60).contains("▌▶ Claude: needs you"));
        key(&mut app, KeyCode::Enter);
        let s = screen_text(&mut app, 120, 40);
        assert!(s.contains("sample 1 of 1 · Claude: needs you · 24h"), "{s}");
        assert!(s.contains("#techne-sdk-shape · taskbot · 4m ago"), "{s}");
        assert!(
            s.contains("“Should staging get the new read role tonight?”"),
            "{s}"
        );
        assert!(
            s.contains("claude  needs you")
                && s.contains("ping you · 1 posted · waiting on lucian"),
            "{s}"
        );
        // s goes round a card of one.
        key(&mut app, KeyCode::Char('s'));
        let s = screen_text(&mut app, 120, 40);
        assert!(
            s.contains("sample 1 of 1") && s.contains("claude  needs you"),
            "{s}"
        );
        // Why: every step, each with its record.
        key(&mut app, KeyCode::Enter);
        let s = screen_text(&mut app, 120, 40);
        let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
        for want in [
            "routing › why",
            "taskbot #techne-sdk-shape",
            "watcher saw it agent stopped",
            "stop message ",
            "checklist list running",
            "watch record ",
            "jev asks something asks_decision",
            "routing log ",
            "claude check needs you staging write, release step",
            "result ping you waiting on lucian",
        ] {
            assert!(s.contains(want), "{want}\n{s}");
        }
        assert_eq!(app.links.len(), 2, "the stop message and the ping link");
        // Each link sits on its id.
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        for l in &app.links {
            let on: String = (l.rect.x..l.rect.right())
                .map(|x| buf[(x, l.rect.y)].symbol().to_string())
                .collect();
            let id = l.url.split("id=").nth(1).unwrap_or("");
            assert!(id.starts_with(&on) && on.len() == 8, "{on} {}", l.url);
        }
        // ⏎ on the last step opens the ping in its thread.
        for _ in 0..9 {
            key(&mut app, KeyCode::Char('j'));
        }
        key(&mut app, KeyCode::Enter);
        assert!(!app.routing_view);
        assert_eq!(app.thread.as_ref().map(|t| t.0.as_str()), Some("c1"));
        // Back in: esc walks why -> sample -> pipeline -> closed.
        key(&mut app, KeyCode::Char('w'));
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Enter);
        assert!(app.routing_why.is_some());
        key(&mut app, KeyCode::Esc);
        assert!(app.routing_why.is_none() && app.routing_sample.is_some());
        key(&mut app, KeyCode::Esc);
        assert!(app.routing_sample.is_none() && app.routing_view);
        key(&mut app, KeyCode::Esc);
        assert!(!app.routing_view);
        // A sample follows j to the next line on the card; past the last
        // pick j stays put, and ⏎ there is the Why of what's on show.
        key(&mut app, KeyCode::Char('w'));
        app.routing_pick = crate::routing::Pick {
            lane: crate::routing::Lane::AgentDecides,
            outcome: None,
        };
        key(&mut app, KeyCode::Enter);
        assert!(app.routing_sample.is_some());
        let s = screen_text(&mut app, 120, 40);
        assert!(s.contains("claude  agent decides"), "{s}");
        key(&mut app, KeyCode::Char('j'));
        assert_eq!(
            app.routing_pick.label(),
            "Claude: agent decides · nudged agent"
        );
        assert_eq!(app.routing_sample, Some(0));
        key(&mut app, KeyCode::Char('G'));
        key(&mut app, KeyCode::Char('j'));
        assert_eq!(app.routing_pick.label(), "Claude: needs you · pinged you");
        let s = screen_text(&mut app, 120, 40);
        assert!(
            s.contains("sample 1 of 1 · Claude: needs you · pinged you"),
            "{s}"
        );
        key(&mut app, KeyCode::Esc);
        assert!(app.routing_sample.is_none() && app.routing_why.is_none());
        // ^d doesn't page the channel underneath.
        let sel = app.selected.clone();
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::new(
                KeyCode::Char('d'),
                crossterm::event::KeyModifiers::CONTROL,
            ),
        ));
        assert_eq!(app.selected, sel);
        key(&mut app, KeyCode::Esc);
        // Opening another view closes it.
        key(&mut app, KeyCode::Char('w'));
        key(&mut app, KeyCode::Char('c'));
        assert!(app.checklist_view && !app.routing_view);
    }

    #[test]
    fn the_routing_view_keeps_q_and_the_wheel_off_the_hidden_channel() {
        use crossterm::event::{
            Event as TermEvent, KeyCode, KeyModifiers, MouseEvent, MouseEventKind,
        };
        let mut app = routing_fixture();
        assert!(app.current().is_some());
        let before = app.selected.clone();
        app.on_term(TermEvent::Key(KeyCode::Char('w').into()));
        assert!(app.routing_view && app.quick_here().is_none());
        app.on_term(TermEvent::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        }));
        assert_eq!(app.selected, before);
        // judgebot on 3d0b79d: one gate, not one key at a time. Paste, ^v,
        // ^+ ^r ^l and a click on the compose box all stay off the channel.
        screen_text(&mut app, 120, 40);
        app.actions.clear();
        app.on_term(TermEvent::Paste("hello".into()));
        for c in ['v', '+', 'r', 'l', 'i'] {
            app.on_term(TermEvent::Key(crossterm::event::KeyEvent::new(
                KeyCode::Char(c),
                KeyModifiers::CONTROL,
            )));
        }
        for (r, _) in app
            .hits
            .clone()
            .iter()
            .filter(|(_, h)| *h == crate::app::Hit::Compose)
        {
            app.on_term(TermEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
                column: r.x,
                row: r.y,
                modifiers: KeyModifiers::NONE,
            }));
        }
        assert!(app.routing_view && app.mode == crate::keys::Mode::Normal);
        assert!(app.thread.is_none() && app.draft_ref().is_empty());
        assert!(app.actions.is_empty(), "{}", app.actions.len());
        assert_eq!(app.selected, before);
        // A link from Why to where the channel already is shows it.
        let c = app.current().unwrap().to_string();
        let m = app.store.channels[&c].timeline.last().unwrap().clone();
        app.follow(&crate::checklist::message_link(&c, &m, None));
        assert!(!app.routing_view);
    }

    #[test]
    fn the_routing_view_without_logs_says_so() {
        let mut app = App::new("me".into(), None);
        app.on_term(crossterm::event::Event::Key(KeyCode::Char('w').into()));
        let s = screen_text(&mut app, 100, 24);
        assert!(s.contains("no routing logs yet"), "{s}");
        // Enter on an empty box says why, rather than opening nothing.
        app.on_term(crossterm::event::Event::Key(KeyCode::Enter.into()));
        assert!(app.routing_sample.is_none());
    }

    /// The routing view's three screens as cells and plain text.
    #[test]
    fn shot_routing() {
        let Ok(dir) = std::env::var("BUZZ_VIM_SHOT") else {
            return;
        };
        let mut app = routing_fixture();
        let (w, h) = (120, 60);
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        let mut shot = |app: &mut App, name: &str| {
            t.draw(|f| draw(f, app)).unwrap();
            let buf = t.backend().buffer();
            dump(buf, &format!("{dir}/{name}.cells"));
            let text: String = (0..h)
                .map(|y| {
                    let l: String = (0..w).map(|x| buf[(x, y)].symbol()).collect();
                    l.trim_end().to_string() + "\n"
                })
                .collect();
            std::fs::write(format!("{dir}/{name}.txt"), text).unwrap();
        };
        let key = |app: &mut App, c: KeyCode| app.on_term(crossterm::event::Event::Key(c.into()));
        key(&mut app, KeyCode::Char('w'));
        shot(&mut app, "tui-pipeline-top");
        for _ in 0..5 {
            key(&mut app, KeyCode::Tab);
        }
        shot(&mut app, "tui-pipeline");
        key(&mut app, KeyCode::Enter);
        shot(&mut app, "tui-sample");
        key(&mut app, KeyCode::Enter);
        shot(&mut app, "tui-why");
    }

    fn dump(buf: &ratatui::buffer::Buffer, path: &str) {
        use std::fmt::Write;
        let mut out = format!("{} {}\n", buf.area.width, buf.area.height);
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let c = &buf[(x, y)];
                let col = |c: ratatui::style::Color| match c {
                    ratatui::style::Color::Rgb(r, g, b) => format!("{r:02x}{g:02x}{b:02x}"),
                    _ => "-".into(),
                };
                let bold = c.modifier.contains(Modifier::BOLD) as u8;
                let _ = writeln!(
                    out,
                    "{}\t{}\t{}\t{}",
                    c.symbol(),
                    col(c.fg),
                    col(c.bg),
                    bold
                );
            }
        }
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn active_tab_stays_visible() {
        let mut app = App::new("me".into(), None);
        for i in 0..8 {
            let c = app.store.channel_mut(&format!("c{i}"));
            c.name = format!("a-fairly-long-channel-{i}");
        }
        app.tabs = (0..8).map(|i| format!("c{i}")).collect();
        app.active = 6;
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 10)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let top: String = (0..90).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(top.contains("channel-6"), "{top}");
    }

    /// A long section list scrolls; the cursor row and its click area stay
    /// inside the popup.
    #[test]
    fn section_picker_scrolls_to_the_cursor() {
        let mut app = App::new("me".into(), None);
        app.sections = (0..30)
            .map(|i| crate::sections::Section {
                id: format!("s{i}"),
                name: format!("section-{i}"),
                channels: vec![],
            })
            .collect();
        app.mode = crate::keys::Mode::Sections;
        app.picker_cursor = 25;
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let screen: String = (0..24)
            .map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
            .collect();
        assert!(screen.contains("section-25"), "{screen}");
        assert!(!screen.contains("section-0 "), "{screen}");
        let hit = app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Section(25)))
            .map(|(r, _)| *r)
            .unwrap();
        assert!(hit.bottom() < 24);
        let row: String = (0..80).map(|x| buf[(x, hit.y)].symbol()).collect();
        assert!(row.contains("section-25"), "{row}");
    }

    /// T lists today's tabs with their legend; ? lists the new keys.
    #[test]
    fn tab_order_popup_and_help_show_their_keys() {
        let mut app = App::new("me".into(), None);
        for id in ["a", "b"] {
            let c = app.store.channel_mut(id);
            c.name = format!("chan-{id}");
            c.is_member = true;
        }
        app.sections = vec![crate::sections::Section {
            id: "s".into(),
            name: "Work".into(),
            channels: vec!["a".into(), "b".into()],
        }];
        app.chosen = vec!["s".into()];
        app.rebuild_tabs();
        let screen = |app: &mut App| {
            let mut t =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
            t.draw(|f| draw(f, app)).unwrap();
            let buf = t.backend().buffer().clone();
            (0..40)
                .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
                .collect::<String>()
        };
        app.mode = crate::keys::Mode::Order;
        let s = screen(&mut app);
        assert!(s.contains("#chan-b") && s.contains("Work"), "{s}");
        assert!(s.contains("move it down / up"), "{s}");
        app.mode = crate::keys::Mode::Help;
        let s = screen(&mut app);
        assert!(s.contains("move tab left / right"), "{s}");
        assert!(s.contains("tab order (T)"), "{s}");
    }

    /// Every `?` row fits its column, nothing a mode lists is missing from
    /// the overlay, it's shorter than the flat list was (48 rows), and the
    /// footer keeps its keys.
    #[test]
    fn help_rows_fit_and_every_mode_is_in_it() {
        use crate::keys::{HELP, Mode::*, sections};
        for column in HELP {
            for line in help_column(column) {
                assert!(line.width() <= HELP_COL as usize, "clipped: {line:?}");
            }
        }
        let modes = [
            Normal,
            Insert,
            Sections,
            Order,
            Confirm,
            Viewer,
            Hint,
            Reset,
            Quick,
            Archive,
            Ice,
            Vote,
            Subscription,
            Switch,
            Pq,
        ];
        for m in modes {
            for s in sections(m)
                .iter()
                .filter(|s| s.1.iter().any(|k| k.2.help()))
            {
                assert!(HELP.iter().any(|c| c.contains(s)), "{m:?}: {} missing", s.0);
            }
        }
        assert!(help_height() < 48, "{}", help_height());
        let footer: Vec<&str> = crate::keys::legend(Normal)
            .iter()
            .filter(|k| k.2.footer())
            .map(|k| k.0)
            .collect();
        assert_eq!(footer, ["n", "i", "o", "f", "a", "c", "?"]);
    }

    /// After following links, the footer shows the way back.
    #[test]
    fn footer_shows_the_link_chain() {
        let mut app = App::new("me".into(), None);
        app.store.channel_mut("a").name = "buzz-vim".into();
        app.store.channel_mut("x").name = "beacon-ask-release".into();
        app.tabs = vec!["a".into()];
        let bottom = |app: &mut App, w: u16| {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 12)).unwrap();
            t.draw(|f| draw(f, app)).unwrap();
            let buf = t.backend().buffer().clone();
            (0..w).map(|x| buf[(x, 11)].symbol()).collect::<String>()
        };
        assert!(!bottom(&mut app, 100).contains('⌫'));
        app.follow("buzz://message?channel=x&id=r1");
        let line = bottom(&mut app, 100);
        assert!(
            line.contains("⌫ #buzz-vim › #beacon-ask-release thread"),
            "{line}"
        );
        // Narrow: the oldest steps go first.
        let line = bottom(&mut app, 44);
        assert!(line.contains("⌫ … › #beacon-ask-release thread"), "{line}");
    }

    /// Tabs run up to the message count.
    #[test]
    fn tabs_fill_the_row() {
        let mut app = App::new("me".into(), None);
        for i in 0..5 {
            app.store.channel_mut(&format!("c{i}")).name = format!("chan-{i}");
        }
        app.tabs = (0..5).map(|i| format!("c{i}")).collect();
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(114, 10)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let top: String = (0..114).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(top.contains("chan-4") && !top.contains('…'), "{top}");
    }

    #[test]
    fn new_replies_latest_and_mention_counts_show() {
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let me = Keys::generate();
        let them = Keys::generate();
        let mut app = App::new(me.public_key().to_hex(), None);
        let ev = |k: &Keys, content: &str, tags: Vec<Vec<&str>>| {
            EventBuilder::new(Kind::Custom(9), content)
                .tags(tags.into_iter().map(|t| Tag::parse(t).unwrap()))
                .sign_with_keys(k)
                .unwrap()
        };
        let root = ev(&me, "question", vec![vec!["h", "c1"]]);
        let rid = root.id.to_hex();
        app.store.apply(&root);
        app.store.apply(&ev(
            &them,
            "answer",
            vec![vec!["h", "c1"], vec!["e", &rid, "", "reply"]],
        ));
        app.tabs = vec!["c1".into(), "c2".into()];
        let c2 = app.store.channel_mut("c2");
        c2.name = "other".into();
        c2.unread.insert("x".into(), 1);
        c2.mentioned.insert("x".into());
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        assert!(
            rows.iter().any(|r| r.contains("↳ 1 reply (1 new)")),
            "{rows:#?}"
        );
        assert!(rows.iter().any(|r| r.contains("◆ latest")), "{rows:#?}");
        assert!(rows[0].contains("other @1"), "{rows:#?}");
    }

    /// An agent's message tagged with its model shows `· fable` by its name,
    /// and the thread header's thinking line names the model too.
    #[test]
    fn the_model_tag_shows_beside_the_agents_name() {
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let me = Keys::generate();
        let bot = Keys::generate();
        let mut app = App::new(me.public_key().to_hex(), None);
        let ev = |k: &Keys, content: &str, tags: Vec<Vec<&str>>| {
            EventBuilder::new(Kind::Custom(9), content)
                .tags(tags.into_iter().map(|t| Tag::parse(t).unwrap()))
                .sign_with_keys(k)
                .unwrap()
        };
        let root = ev(&me, "which model?", vec![vec!["h", "c1"]]);
        let rid = root.id.to_hex();
        app.store.apply(&root);
        app.store.apply(&ev(
            &bot,
            "this one",
            vec![
                vec!["h", "c1"],
                vec!["e", &rid, "", "reply"],
                vec!["model", "claude-fable-5-2"],
            ],
        ));
        app.tabs = vec!["c1".into()];
        let bot_pk = bot.public_key().to_hex();
        app.agents.own(&bot_pk, "taskbot");
        app.agents.frame(
            &bot_pk,
            &serde_json::json!({"kind": "turn_started", "channelId": "c1",
                "payload": {"threadRootEventId": rid}}),
        );
        app.thread = Some(("c1".into(), rid));
        // Not shown until the author is known as an agent: anyone can tag.
        let s = screen_text(&mut app, 100, 20);
        assert!(!s.lines().any(|r| r.contains("· fable  ")), "{s}");
        app.store
            .profiles
            .entry(bot_pk.clone())
            .or_default()
            .is_agent = true;
        let s = screen_text(&mut app, 100, 20);
        let rows: Vec<&str> = s.lines().collect();
        assert!(rows[1].contains("taskbot · fable thinking"), "{s}");
        assert!(
            rows.iter().any(|r| r.contains("· fable  ")),
            "message header: {s}"
        );
    }

    #[test]
    fn thinking_shows_on_thread_and_channel() {
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let k = Keys::generate();
        let mut app = App::new(k.public_key().to_hex(), None);
        let ev = |content: &str, tags: Vec<Vec<&str>>| {
            EventBuilder::new(Kind::Custom(9), content)
                .tags(tags.into_iter().map(|t| Tag::parse(t).unwrap()))
                .sign_with_keys(&k)
                .unwrap()
        };
        let root = ev("long question", vec![vec!["h", "c1"]]);
        let rid = root.id.to_hex();
        app.store.apply(&root);
        app.store.apply(&ev(
            "answer",
            vec![vec!["h", "c1"], vec!["e", &rid, "", "reply"]],
        ));
        app.tabs = vec!["c1".into()];
        app.agents.own("ag", "taskbot");
        app.agents.frame(
            "ag",
            &serde_json::json!({"kind": "turn_started", "channelId": "c1",
                "payload": {"threadRootEventId": rid}}),
        );
        let screen = |app: &mut App| {
            let mut t =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
            t.draw(|f| draw(f, app)).unwrap();
            let buf = t.backend().buffer().clone();
            (0..buf.area.height)
                .map(|y| {
                    (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        };
        let rows = screen(&mut app);
        let replies = rows.iter().find(|r| r.contains("↳ 1 reply")).unwrap();
        assert!(replies.contains("taskbot thinking"), "{rows:#?}");
        assert!(!rows[0].contains("taskbot working"), "header: {rows:#?}");
        app.thread = Some(("c1".into(), rid));
        let rows = screen(&mut app);
        assert!(
            rows[1].contains("taskbot thinking"),
            "thread header: {rows:#?}"
        );
    }

    #[test]
    fn tall_message_pages_through() {
        use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent};
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let k = Keys::generate();
        let mut app = App::new(k.public_key().to_hex(), None);
        let body: Vec<String> = (1..=60).map(|i| format!("line{i:02}")).collect();
        for (i, text) in [body.join("\n\n"), "short".into()].iter().enumerate() {
            let ev = EventBuilder::new(Kind::Custom(9), text)
                .tags([Tag::parse(["h", "c1"]).unwrap()])
                .custom_created_at(nostr::Timestamp::from(1_000 + i as u64))
                .sign_with_keys(&k)
                .unwrap();
            app.store.apply(&ev);
        }
        app.tabs = vec!["c1".into()];
        let screen = |app: &mut App| {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
            t.draw(|f| draw(f, app)).unwrap();
            let buf = t.backend().buffer().clone();
            (0..buf.area.height)
                .map(|y| {
                    (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let key =
            |app: &mut App, c: char| app.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Char(c))));
        app.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Esc)));
        screen(&mut app);
        // Up from "short" lands on the tall one's bottom.
        key(&mut app, 'k');
        let s = screen(&mut app);
        assert!(s.contains("line60") && !s.contains("line01"), "{s}");
        assert!(s.contains("more lines"), "{s}");
        // k pages up through it to its top before going anywhere else.
        for _ in 0..60 {
            key(&mut app, 'k');
            screen(&mut app);
        }
        let s = screen(&mut app);
        assert!(s.contains("line01") && !s.contains("↑ "), "{s}");
        // And j walks back down to its end, then on to the next message.
        for _ in 0..60 {
            key(&mut app, 'j');
            screen(&mut app);
        }
        let s = screen(&mut app);
        assert!(s.contains("short"), "{s}");
    }

    /// On screen, `d` shows the next screenful and `u` the one before: no
    /// message is skipped and the screen really moves (lucian 2026-11-05).
    #[test]
    fn d_and_u_turn_the_screen_like_a_pager() {
        use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent};
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let k = Keys::generate();
        let mut app = App::new(k.public_key().to_hex(), None);
        for i in 1..=60u64 {
            let ev = EventBuilder::new(Kind::Custom(9), format!("msg{i:02}"))
                .tags([Tag::parse(["h", "c1"]).unwrap()])
                .custom_created_at(nostr::Timestamp::from(1_000 + i))
                .sign_with_keys(&k)
                .unwrap();
            app.store.apply(&ev);
        }
        app.tabs = vec!["c1".into()];
        let shown = |app: &mut App| {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
            t.draw(|f| draw(f, app)).unwrap();
            let buf = t.backend().buffer().clone();
            let s: String = (0..buf.area.height)
                .map(|y| {
                    (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            (1..=60)
                .filter(|i| s.contains(&format!("msg{i:02}")))
                .collect::<Vec<u32>>()
        };
        let key = |app: &mut App, c: KeyCode| app.on_term(TermEvent::Key(KeyEvent::from(c)));
        key(&mut app, KeyCode::Esc);
        shown(&mut app);
        key(&mut app, KeyCode::Char('g'));
        let first = shown(&mut app);
        assert_eq!(first.first(), Some(&1), "{first:?}");
        key(&mut app, KeyCode::Char('d'));
        let next = shown(&mut app);
        // The next screen starts where the last one ended, give or take the
        // message the cursor lands on.
        assert!(next[0] > first[0] + 1, "{first:?} -> {next:?}");
        assert!(
            next[0] <= first.last().unwrap() + 1,
            "{first:?} -> {next:?}"
        );
        assert!(next.last() > first.last(), "{first:?} -> {next:?}");
        key(&mut app, KeyCode::Char('u'));
        let back = shown(&mut app);
        assert_eq!(back, first, "{next:?} -> {back:?}");
        // From where a channel opens (the newest, on the bottom row), `u`
        // shows the screen that ends where this one starts (judgebot's HOLD:
        // it moved one message).
        key(&mut app, KeyCode::Char('G'));
        let newest = shown(&mut app);
        assert_eq!(newest.last(), Some(&60), "{newest:?}");
        let mut screens = vec![newest];
        for _ in 0..3 {
            key(&mut app, KeyCode::Char('u'));
            screens.push(shown(&mut app));
        }
        for w in screens.windows(2) {
            let (now, up) = (&w[0], &w[1]);
            // No message skipped, at most one shown on both.
            let (end, start) = (*up.last().unwrap(), now[0]);
            assert!(end + 1 >= start && end <= start, "{screens:?}");
        }
        // And `d` walks back down the same screens to the newest.
        for i in (0..3).rev() {
            key(&mut app, KeyCode::Char('d'));
            assert_eq!(shown(&mut app), screens[i], "{screens:?}");
        }
    }

    /// Messages of mixed heights: `u` and `d` from the newest never skip a
    /// message between screens, and `^u` `^d` move about half as far.
    #[test]
    fn paging_mixed_heights_skips_nothing() {
        use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyModifiers};
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let k = Keys::generate();
        let mut app = App::new(k.public_key().to_hex(), None);
        for i in 1..=80u64 {
            let lines: Vec<String> = (0..(i % 5)).map(|l| format!("x{l}")).collect();
            let ev = EventBuilder::new(
                Kind::Custom(9),
                format!("msg{i:02}\n\n{}", lines.join("\n\n")),
            )
            .tags([Tag::parse(["h", "c1"]).unwrap()])
            .custom_created_at(nostr::Timestamp::from(1_000 + i))
            .sign_with_keys(&k)
            .unwrap();
            app.store.apply(&ev);
        }
        app.tabs = vec!["c1".into()];
        let shown = |app: &mut App| {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
            t.draw(|f| draw(f, app)).unwrap();
            let buf = t.backend().buffer().clone();
            let s: String = (0..buf.area.height)
                .map(|y| {
                    (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            (1..=80)
                .filter(|i| s.contains(&format!("msg{i:02}")))
                .collect::<Vec<u32>>()
        };
        let key = |app: &mut App, k: KeyEvent| app.on_term(TermEvent::Key(k));
        key(&mut app, KeyEvent::from(KeyCode::Esc));
        let mut screens = vec![shown(&mut app)];
        for _ in 0..5 {
            key(&mut app, KeyEvent::from(KeyCode::Char('u')));
            screens.push(shown(&mut app));
        }
        for w in screens.windows(2) {
            // A header cut off at the top doesn't count as shown, so allow
            // the one message that straddles the old top edge.
            let (end, start) = (*w[1].last().unwrap(), w[0][0]);
            assert!(
                end + 2 >= start && end < w[0].last().copied().unwrap(),
                "{screens:?}"
            );
            assert!(w[1][0] < w[0][0], "{screens:?}");
        }
        // `d` back down: each screen starts where the last ended (or on the
        // message the old bottom edge cut, shown whole).
        let mut now = screens.pop().unwrap();
        for _ in 0..10 {
            key(&mut app, KeyEvent::from(KeyCode::Char('d')));
            let next = shown(&mut app);
            assert!(
                next[0] <= *now.last().unwrap() + 1 && next[0] > now[0],
                "{now:?} -> {next:?}"
            );
            now = next;
            if now.last() == Some(&80) {
                break;
            }
        }
        assert_eq!(now.last(), Some(&80));
        let before = shown(&mut app);
        key(
            &mut app,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        );
        let half = shown(&mut app);
        // Half a screen: the new screen overlaps the old one.
        assert!(
            half[0] < before[0] && *half.last().unwrap() >= before[0],
            "{before:?} -> {half:?}"
        );
        key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
        );
        assert!(shown(&mut app).last() > half.last(), "{half:?}");
    }

    #[test]
    fn tall_newest_entered_from_above_starts_at_top() {
        use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent};
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let k = Keys::generate();
        let mut app = App::new(k.public_key().to_hex(), None);
        let body: Vec<String> = (1..=60).map(|i| format!("line{i:02}")).collect();
        for (i, text) in ["short".to_string(), body.join("\n\n")].iter().enumerate() {
            let ev = EventBuilder::new(Kind::Custom(9), text)
                .tags([Tag::parse(["h", "c1"]).unwrap()])
                .custom_created_at(nostr::Timestamp::from(1_000 + i as u64))
                .sign_with_keys(&k)
                .unwrap();
            app.store.apply(&ev);
        }
        app.tabs = vec!["c1".into()];
        let screen = |app: &mut App| {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
            t.draw(|f| draw(f, app)).unwrap();
            let buf = t.backend().buffer().clone();
            (0..buf.area.height)
                .map(|y| {
                    (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        };
        let key =
            |app: &mut App, c: char| app.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Char(c))));
        app.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Esc)));
        screen(&mut app);
        // Page all the way up and onto "short".
        for _ in 0..60 {
            key(&mut app, 'k');
            screen(&mut app);
        }
        assert!(screen(&mut app).join("\n").contains("short"));
        // j into the tall newest one lands on its top, not its end.
        key(&mut app, 'j');
        let rows = screen(&mut app);
        let s = rows.join("\n");
        assert!(s.contains("line01") && !s.contains("line60"), "{s}");
        // The left edge runs the pane's full height as a scroll bar.
        assert!(rows[2..16].iter().all(|r| r.starts_with('▌')), "{s}");
    }

    #[test]
    fn viewer_shows_a_failed_image() {
        let mut app = App::new("00".repeat(32), None);
        app.mode = crate::keys::Mode::Viewer;
        app.viewer = Some("https://x/a.png".into());
        app.viewer_list = vec!["https://x/a.png".into()];
        app.media.images.insert(
            "https://x/a.png".into(),
            Slot::Failed("download failed (404)".into()),
        );
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let s: String = (0..buf.area.height)
            .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
            .map(|p| buf[p].symbol().to_string())
            .collect();
        assert!(
            s.contains("couldn't load this image: download failed (404)"),
            "{s}"
        );
        assert!(s.contains("esc") && !s.contains("loading"), "{s}");
    }

    #[test]
    fn viewer_shows_download_progress() {
        let mut app = App::new("00".repeat(32), None);
        app.mode = crate::keys::Mode::Viewer;
        app.viewer = Some("https://x/a.png".into());
        app.viewer_list = vec!["https://x/a.png".into()];
        app.media
            .images
            .insert("https://x/a.png".into(), Slot::Loading);
        app.media
            .progress
            .insert("https://x/a.png".into(), (1_200_000, Some(2_700_000)));
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let s: String = (0..buf.area.height)
            .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
            .map(|p| buf[p].symbol().to_string())
            .collect();
        assert!(s.contains("loading 1.2 / 2.7 MB"), "{s}");
    }

    #[test]
    fn viewer_centers_the_image() {
        let mut app = App::new("00".repeat(32), None);
        app.mode = crate::keys::Mode::Viewer;
        let url = "https://x/wide.png".to_string();
        app.viewer = Some(url.clone());
        app.viewer_list = vec![url.clone()];
        // Very wide: fit to 80x19 leaves bands above and below.
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            400,
            20,
            image::Rgb([255, 255, 255]),
        ));
        let p = ratatui_image::picker::Picker::halfblocks();
        let proto = crate::media::encode(&p, &img, 80, 19).unwrap();
        app.media.encoded.insert((url, 80, 19), proto);
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let painted: Vec<u16> = (1..20)
            .filter(|&y| {
                (0..80).any(|x| {
                    let c = &buf[(x, y)];
                    [c.fg, c.bg].contains(&ratatui::style::Color::Rgb(255, 255, 255))
                })
            })
            .collect();
        assert!(!painted.is_empty() && painted[0] > 2, "{painted:?}");
        assert!(*painted.last().unwrap() < 18, "{painted:?}");
    }

    /// A left drag over messages picks their text only, lit, and copies it
    /// on release with soft wraps joined; a click without a move still
    /// picks the message, and again opens its thread.
    #[test]
    fn drag_copies_message_text() {
        use crate::app::Action;
        use crossterm::event::{
            Event as TermEvent, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent,
            MouseEventKind,
        };
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let k = Keys::generate();
        let mut app = App::new(k.public_key().to_hex(), None);
        let long = "alpha ".repeat(20);
        let code = "x".repeat(100);
        for (at, text) in [
            (1, format!("{}\nsecond line", long.trim())),
            (2, "hello world".into()),
            (3, format!("```\n{code}\n```")),
        ] {
            let ev = EventBuilder::new(Kind::Custom(9), text)
                .tags([Tag::parse(["h", "c1"]).unwrap()])
                .custom_created_at(Timestamp::from(at))
                .sign_with_keys(&k)
                .unwrap();
            app.store.apply(&ev);
        }
        app.tabs = vec!["c1".into()];
        app.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Esc)));
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let mouse = |app: &mut App, kind, (column, row): (u16, u16)| {
            app.on_term(TermEvent::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            }))
        };
        let rows = app.texts.clone();
        let first = rows
            .iter()
            .find(|r| r.text.starts_with("alpha"))
            .unwrap()
            .clone();
        let last = rows
            .iter()
            .find(|r| r.text.starts_with("hello"))
            .unwrap()
            .clone();
        assert!(rows.iter().filter(|r| r.soft).count() >= 1, "{rows:#?}");
        let left = MouseButton::Left;
        mouse(&mut app, MouseEventKind::Down(left), (first.x, first.y));
        mouse(&mut app, MouseEventKind::Drag(left), (last.x + 2, last.y));
        mouse(&mut app, MouseEventKind::Up(left), (last.x + 2, last.y));
        let got = match app.actions.last() {
            Some(Action::Copy(t)) => t.clone(),
            _ => String::new(),
        };
        assert_eq!(got, format!("{}\nsecond line\n\nhel", long.trim()));
        // Lit: the picked text, not the frame or the header between.
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let lit = |x, y| buf[(x, y)].bg == theme::selection().bg.unwrap();
        assert!(lit(first.x, first.y) && lit(last.x + 2, last.y));
        assert!(!lit(last.x + 3, last.y) && !lit(first.x - 1, first.y));
        assert!((0..80).all(|x| !lit(x, last.y - 1)));
        // A wrapped code line copies whole: no pad at the wrap.
        let xs: Vec<_> = rows.iter().filter(|r| r.text.contains("xxx")).collect();
        assert!(xs.len() > 1, "{rows:#?}");
        let end = xs.last().unwrap();
        mouse(&mut app, MouseEventKind::Down(left), (xs[0].x, xs[0].y));
        mouse(&mut app, MouseEventKind::Drag(left), (79, end.y));
        mouse(&mut app, MouseEventKind::Up(left), (79, end.y));
        assert!(matches!(app.actions.last(), Some(Action::Copy(t)) if *t == code));
        // Any key drops the highlight; Esc still leaves insert mode.
        app.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Char('i'))));
        assert!(app.sel.is_none() && app.mode == crate::keys::Mode::Insert);
        app.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Esc)));
        assert_eq!(app.mode, crate::keys::Mode::Normal);
        mouse(&mut app, MouseEventKind::Down(left), (first.x, first.y));
        mouse(&mut app, MouseEventKind::Drag(left), (first.x + 1, first.y));
        mouse(&mut app, MouseEventKind::Up(left), (first.x + 1, first.y));
        // Esc clears it; a click without a move picks the message.
        app.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Esc)));
        assert!(app.sel.is_none());
        app.actions.clear();
        mouse(&mut app, MouseEventKind::Down(left), (first.x, first.y));
        mouse(&mut app, MouseEventKind::Up(left), (first.x, first.y));
        assert!(app.actions.iter().all(|a| !matches!(a, Action::Copy(_))));
        assert_eq!(app.cursor_message().as_deref(), Some(first.msg.as_str()));
        assert!(app.thread.is_none());
        t.draw(|f| draw(f, &mut app)).unwrap();
        mouse(&mut app, MouseEventKind::Down(left), (first.x, first.y));
        mouse(&mut app, MouseEventKind::Up(left), (first.x, first.y));
        assert!(app.thread.is_some());
    }

    #[test]
    fn slider_sets_the_reading_width() {
        use crossterm::event::{
            Event as TermEvent, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent,
            MouseEventKind,
        };
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let k = Keys::generate();
        let mut app = App::new(k.public_key().to_hex(), None);
        let ev = EventBuilder::new(Kind::Custom(9), "word ".repeat(60))
            .tags([Tag::parse(["h", "c1"]).unwrap()])
            .sign_with_keys(&k)
            .unwrap();
        app.store.apply(&ev);
        app.tabs = vec!["c1".into()];
        app.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Esc)));
        let screen = |app: &mut App| {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
            t.draw(|f| draw(f, app)).unwrap();
            let buf = t.backend().buffer().clone();
            (0..buf.area.height)
                .map(|y| {
                    (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        };
        let mouse = |app: &mut App, kind, column| {
            app.on_term(TermEvent::Mouse(MouseEvent {
                kind,
                column,
                row: 5,
                modifiers: KeyModifiers::NONE,
            }))
        };
        screen(&mut app);
        let left = MouseButton::Left;
        mouse(&mut app, MouseEventKind::Down(left), 79);
        mouse(&mut app, MouseEventKind::Drag(left), 40);
        mouse(&mut app, MouseEventKind::Up(left), 40);
        assert_eq!(app.read_width, Some(40));
        let rows = screen(&mut app);
        // Words wrap left of the handle; nothing to its right.
        let words: Vec<&String> = rows.iter().filter(|r| r.contains("word")).collect();
        assert!(words.len() > 3, "{rows:#?}");
        for r in &words {
            let right: String = r.chars().skip(41).collect();
            assert!(right.trim().is_empty(), "{rows:#?}");
            assert!(matches!(r.chars().nth(40), Some('│' | '┃')), "{rows:#?}");
        }
        // The compose bar keeps the full width.
        assert!(rows[16].ends_with('╮'), "{rows:#?}");
        let key = |app: &mut App, c| app.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Char(c))));
        key(&mut app, '[');
        assert_eq!(app.read_width, Some(36));
        for _ in 0..20 {
            key(&mut app, ']');
        }
        assert_eq!(app.read_width, None);
        // Double-click the handle: back to full width.
        app.read_width = Some(50);
        screen(&mut app);
        mouse(&mut app, MouseEventKind::Down(left), 50);
        mouse(&mut app, MouseEventKind::Up(left), 50);
        mouse(&mut app, MouseEventKind::Down(left), 50);
        assert_eq!(app.read_width, None);
    }

    #[test]
    fn relative_times() {
        use chrono::{TimeZone, Utc};
        let now = Utc.with_ymd_and_hms(2026, 10, 15, 15, 40, 0).unwrap();
        let ago = |m: i64| relative_time(now - chrono::Duration::minutes(m), now);
        assert_eq!(ago(0), "just now");
        assert_eq!(ago(4), "4m ago");
        assert_eq!(ago(120), "2h ago");
        assert_eq!(ago(135), "2h 15m ago");
        assert_eq!(ago(13 * 60), "Oct 15 02:40");
        assert_eq!(ago(400 * 24 * 60), "Sep 10 2025 15:40");
    }

    #[test]
    fn compose_wraps_long_lines() {
        assert_eq!(super::wrap_cols("", 5), vec![""]);
        assert_eq!(super::wrap_cols("abcdefg", 5), vec!["abcde", "fg"]);
        assert_eq!(super::wrap_cols("abcde", 5), vec!["abcde", ""]);
    }

    use super::*;

    fn text(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn code_blocks_are_hinted_with_their_text() {
        let r = render_markdown_links(
            "see:\n```rust\nlet x = 1;\n\tlet y = 2;\n```\n```ls -la```\n```\nopen",
            30,
            &[],
            &|_| None,
        );
        let copies: Vec<(usize, &str)> =
            r.at.iter()
                .map(|&(row, _, _, k)| (row, r.urls[k].strip_prefix("copy:").unwrap()))
                .collect();
        // Rows: "see:", the rust label, two code lines, the one-liner, "open".
        assert_eq!(
            copies,
            vec![(1, "let x = 1;\n\tlet y = 2;"), (4, "ls -la"), (5, "open")]
        );
    }

    #[test]
    fn inline_code_is_hinted_with_its_text() {
        let r = render_markdown_links("run `ls -la` then ``a `b` c``", 80, &[], &|_| None);
        // Word-wrapped pieces of one span share its link number.
        let mut ks: Vec<usize> = r.at.iter().map(|&(_, _, _, k)| k).collect();
        ks.dedup();
        let copies: Vec<&str> = ks
            .iter()
            .map(|&k| r.urls[k].strip_prefix("copy:").unwrap())
            .collect();
        assert_eq!(copies, vec!["ls -la", "a `b` c"]);
        // The hint sits on its code: "run " is 4 columns.
        assert_eq!(r.at[0].1, 4);
    }

    #[test]
    fn links_are_found_through_wrapping() {
        let name = |c: &str| (c == "c1").then(|| "general".to_string());
        let r = render_markdown_links(
            "- see https://example.com/a/long/path and buzz://pr?id=1 or buzz://message?channel=c1&id=m",
            20,
            &[],
            &name,
        );
        assert_eq!(r.urls.len(), 3);
        let rows = text(&r.lines);
        // Every recorded piece covers exactly the text it claims.
        for &(row, col, w, k) in &r.at {
            let mut at = 0;
            let cells: String = rows[row]
                .chars()
                .filter(|c| {
                    at += c.width().unwrap_or(0);
                    at > col && at <= col + w
                })
                .collect();
            assert!(!cells.trim().is_empty(), "link {k} at {row}:{col} is blank");
        }
        assert!(rows.iter().any(|l| l.contains("pr 🐝")), "{rows:?}");
        assert!(rows.iter().any(|l| l.contains("#general")), "{rows:?}");
        // The long URL wrapped, and both halves point at it.
        assert!(r.at.iter().filter(|a| a.3 == 0).count() >= 2);
    }

    #[test]
    fn markdown_wraps_and_styles() {
        let l = render_markdown(
            "hello **big** world and `code` @judge bot here",
            14,
            &["@judge bot".into()],
        );
        let t = text(&l);
        assert!(t.iter().all(|s| s.width() <= 14), "{t:?}");
        assert_eq!(
            t.join(" ").split_whitespace().collect::<Vec<_>>().join(" "),
            "hello big world and code @judge bot here"
        );
        let fence = render_markdown("```\nlet x = 1;\n```\n- item", 14, &[]);
        assert_eq!(text(&fence), vec![" let x = 1;   ", "• item"]);
        let lang = render_markdown("```rust\n\tif a {\n\n```", 12, &[]);
        assert_eq!(
            text(&lang),
            vec![" rust       ", "     if a { ", "            "]
        );
        let one = render_markdown("```ls -la```", 10, &[]);
        assert_eq!(text(&one), vec![" ls -la   "]);
        let ticks = render_markdown("run ``a `b` c`` now", 40, &[]);
        assert_eq!(text(&ticks), vec!["run a `b` c now"]);
        let lone = render_markdown("it's a ` tick", 40, &[]);
        assert_eq!(text(&lone), vec!["it's a ` tick"]);
    }

    /// `B`, Model tab: rows are each agent's default, Fable, Opus; ⏎ asks
    /// sync to publish the map with this channel's model, the people kept.
    #[test]
    fn b_model_tab_picks_this_channels_model() {
        use crate::app::Action;
        use crate::subscription::{D_MAP, Edit, Subscriptions, Trust};
        use crossterm::event::{Event, KeyEvent};
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let me = Keys::generate();
        let mut app = App::new(me.public_key().to_hex(), None);
        let ch = "5e8e98d5-b696-49e2-8c6c-c0bc8faa831a";
        app.store.channel_mut(ch).name = "model-switch".into();
        app.store.channel_mut(ch).loaded = true;
        app.tabs = vec![ch.into()];
        app.subscriptions = Subscriptions::new(Trust {
            operators: vec![me.public_key().to_hex()],
            publishers: vec![],
        });
        let held = EventBuilder::new(
            Kind::from(30078u16),
            serde_json::json!({"default": "kevin", "models": {ch: "opus"}}).to_string(),
        )
        .tags([Tag::parse(["d", D_MAP]).unwrap()])
        .custom_created_at(Timestamp::from(10))
        .sign_with_keys(&me)
        .unwrap();
        app.subscriptions.apply(&held);
        let key = |app: &mut App, c| app.on_term(Event::Key(KeyEvent::from(c)));
        key(&mut app, KeyCode::Char('B'));
        key(&mut app, KeyCode::BackTab);
        assert!(
            app.sub_tab == SubTab::Model,
            "h/⇤ from the channel tab wraps to model"
        );
        assert_eq!(app.sub_cursor, 2, "on the current pick, Opus");
        let s = screen_text(&mut app, 100, 30);
        assert!(s.contains("Fable  claude-fable-5-2"), "{s}");
        assert!(s.contains("next session"), "{s}");
        key(&mut app, KeyCode::Char('k'));
        key(&mut app, KeyCode::Enter);
        let Some(Action::SetSubscription { edit, label }) = app.actions.pop() else {
            panic!("no SetSubscription for the model");
        };
        assert_eq!(edit, Edit::Model(ch.into(), Some("fable".into())));
        assert_eq!(label, "#model-switch model: Fable");
        let m = app.subscriptions.edited(&edit);
        assert_eq!(m.default.as_deref(), Some("kevin"));
        // Tab from model goes back to this channel's people.
        key(&mut app, KeyCode::Char('B'));
        key(&mut app, KeyCode::Tab);
        key(&mut app, KeyCode::Tab);
        assert_eq!(app.sub_tab, SubTab::Model);
        key(&mut app, KeyCode::Tab);
        assert_eq!(app.sub_tab, SubTab::Channel);
    }

    /// `B`, Model tab, no relay map yet: the panel warns that the first
    /// pick replaces the dashboard's whole map, and ⏎ asks once more.
    #[test]
    fn b_model_tab_warns_before_the_first_map() {
        use crate::subscription::{Subscriptions, Trust};
        use crossterm::event::{Event, KeyEvent};
        let me = nostr::Keys::generate();
        let mut app = App::new(me.public_key().to_hex(), None);
        let ch = "5e8e98d5-b696-49e2-8c6c-c0bc8faa831a";
        app.store.channel_mut(ch).name = "model-switch".into();
        app.store.channel_mut(ch).loaded = true;
        app.tabs = vec![ch.into()];
        app.subscriptions = Subscriptions::new(Trust {
            operators: vec![me.public_key().to_hex()],
            publishers: vec![],
        });
        let key = |app: &mut App, c| app.on_term(Event::Key(KeyEvent::from(c)));
        key(&mut app, KeyCode::Char('B'));
        key(&mut app, KeyCode::BackTab);
        assert_eq!(app.sub_tab, SubTab::Model);
        let s = screen_text(&mut app, 100, 30);
        assert!(s.contains("replaces the dashboard's whole map"), "{s}");
        assert!(s.contains("asks once more"), "{s}");
        assert!(!s.contains("next session"), "{s}");
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Enter);
        assert!(app.actions.is_empty(), "one ⏎ sends nothing");
        let s = screen_text(&mut app, 100, 30);
        assert!(s.contains("⏎ again to publish, Esc not"), "{s}");
    }

    /// `B` in a channel: the picker lists follow-the-default and the
    /// people the box published; ⏎ as an operator asks sync to publish the
    /// map with this channel's pick; the status line shows what it uses.
    /// A non-operator's record never shows, and they can't send one.
    #[test]
    fn b_picks_this_channels_subscription() {
        use crate::subscription::{D_MAP, D_PEOPLE, Subscriptions, Trust};
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let me = Keys::generate();
        let box_key = Keys::generate();
        let stranger = Keys::generate();
        let mut app = App::new(me.public_key().to_hex(), None);
        let ch = "5e8e98d5-b696-49e2-8c6c-c0bc8faa831a";
        app.store.channel_mut(ch).name = "flow-jamming".into();
        app.store.channel_mut(ch).loaded = true;
        app.tabs = vec![ch.into()];
        app.subscriptions = Subscriptions::new(Trust {
            operators: vec![me.public_key().to_hex()],
            publishers: vec![box_key.public_key().to_hex()],
        });
        let rec = |k: &Keys, d: &str, c: serde_json::Value, at: u64| {
            EventBuilder::new(Kind::from(30078u16), c.to_string())
                .tags([Tag::parse(["d", d]).unwrap()])
                .custom_created_at(Timestamp::from(at))
                .sign_with_keys(k)
                .unwrap()
        };
        app.subscriptions.apply(&rec(
            &box_key,
            D_PEOPLE,
            serde_json::json!({"people": [{"id": "kevin", "label": "Kevin"}, {"id": "lucian", "label": "Lucian"}]}),
            10,
        ));
        app.subscriptions.apply(&rec(
            &me,
            D_MAP,
            serde_json::json!({"default": "lucian"}),
            20,
        ));
        // A channel member signing a newer map changes nothing.
        assert!(!app.subscriptions.apply(&rec(
            &stranger,
            D_MAP,
            serde_json::json!({"channels": {ch: "kevin"}}),
            30
        )));
        let s = screen_text(&mut app, 100, 20);
        assert!(s.contains("sub Lucian (default)"), "{s}");

        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::from(KeyCode::Char('B')),
        ));
        assert_eq!(app.mode, Mode::Subscription);
        let s = screen_text(&mut app, 100, 30);
        assert!(s.contains("follow the default (Lucian)"), "{s}");
        assert!(s.contains("Kevin  kevin"), "{s}");
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::from(KeyCode::Char('j')),
        ));
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::from(KeyCode::Enter),
        ));
        assert_eq!(app.mode, Mode::Normal);
        let Some(crate::app::Action::SetSubscription { edit, label }) = app.actions.pop() else {
            panic!("no SetSubscription: {:?}", app.actions.len());
        };
        let map = app.subscriptions.edited(&edit);
        assert_eq!(map.channels.get(ch).map(String::as_str), Some("kevin"));
        assert_eq!(map.default.as_deref(), Some("lucian"), "the default stays");
        assert!(
            label.contains("#flow-jamming") && label.contains("Kevin"),
            "{label}"
        );

        // What sync does on success: the signed record, applied.
        let ev = crate::subscription::builder(&map, 40)
            .unwrap()
            .sign_with_keys(&me)
            .unwrap();
        assert!(app.subscriptions.apply(&ev));
        let s = screen_text(&mut app, 100, 20);
        assert!(s.contains("sub Kevin "), "{s}");

        // Tab: the default for all; row 0 is each agent's owner.
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::from(KeyCode::Char('B')),
        ));
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::from(KeyCode::Tab),
        ));
        assert_eq!(app.sub_tab, SubTab::Default);
        assert_eq!(app.sub_cursor, 2, "on the current default, lucian");
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::from(KeyCode::Char('k')),
        ));
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::from(KeyCode::Char('k')),
        ));
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::from(KeyCode::Enter),
        ));
        let Some(crate::app::Action::SetSubscription { edit, .. }) = app.actions.pop() else {
            panic!("no SetSubscription for the default");
        };
        let map = app.subscriptions.edited(&edit);
        assert_eq!(map.default, None);
        assert_eq!(map.channels.get(ch).map(String::as_str), Some("kevin"));

        // Not an operator: told, nothing sent.
        app.subscriptions.trust.operators = vec![stranger.public_key().to_hex()];
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::from(KeyCode::Char('B')),
        ));
        app.on_term(crossterm::event::Event::Key(
            crossterm::event::KeyEvent::from(KeyCode::Enter),
        ));
        assert!(
            !app.actions
                .iter()
                .any(|a| matches!(a, crate::app::Action::SetSubscription { .. }))
        );
        assert_eq!(app.mode, Mode::Normal, "told, and the picker closes");
    }

    /// With no relay map yet, the picker warns that the first pick
    /// replaces the dashboard's whole map, and one ⏎ sends nothing.
    #[test]
    fn b_warns_before_the_first_publish_replaces_the_dashboard_map() {
        use crate::subscription::{Subscriptions, Trust};
        let me = nostr::Keys::generate();
        let mut app = App::new(me.public_key().to_hex(), None);
        let ch = "5e8e98d5-b696-49e2-8c6c-c0bc8faa831a";
        app.store.channel_mut(ch).name = "flow-jamming".into();
        app.store.channel_mut(ch).loaded = true;
        app.tabs = vec![ch.into()];
        app.subscriptions = Subscriptions::new(Trust {
            operators: vec![me.public_key().to_hex()],
            publishers: vec![],
        });
        let key = |app: &mut App, c| {
            app.on_term(crossterm::event::Event::Key(
                crossterm::event::KeyEvent::from(c),
            ))
        };
        let sent = |app: &App| {
            app.actions
                .iter()
                .any(|a| matches!(a, crate::app::Action::SetSubscription { .. }))
        };
        key(&mut app, KeyCode::Char('B'));
        let s = screen_text(&mut app, 100, 30);
        assert!(
            s.contains("the first pick here replaces the dashboard's whole map"),
            "{s}"
        );
        // ⏎ on the marked "follow the default" row: asked, not sent.
        key(&mut app, KeyCode::Enter);
        assert!(!sent(&app), "one ⏎ sends nothing");
        assert_eq!(app.mode, Mode::Subscription);
        let said = app.status.as_ref().map(|s| s.0.clone()).unwrap_or_default();
        assert!(said.contains("⏎ again to publish"), "{said}");
        let s = screen_text(&mut app, 100, 30);
        assert!(s.contains("⏎ again to publish"), "{s}");
        // Moving takes the confirmation back.
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Char('k'));
        key(&mut app, KeyCode::Enter);
        assert!(!sent(&app), "asked again after a move");
        key(&mut app, KeyCode::Enter);
        assert!(sent(&app), "the second ⏎ publishes");
        assert_eq!(app.mode, Mode::Normal);
    }

    /// The relay answered "duplicate:" to our new record (a newer one,
    /// from another device or a clock ahead, dominates it): not stored, so
    /// the record shown goes and the user is told.
    #[test]
    fn b_a_dropped_record_is_taken_back_and_said() {
        use crate::subscription::{D_MAP, Edit, Subscriptions, Trust};
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let me = Keys::generate();
        let mut app = App::new(me.public_key().to_hex(), None);
        let ch = "5e8e98d5-b696-49e2-8c6c-c0bc8faa831a";
        app.subscriptions = Subscriptions::new(Trust {
            operators: vec![me.public_key().to_hex()],
            publishers: vec![],
        });
        let held = EventBuilder::new(Kind::from(30078u16), r#"{"default":"kevin"}"#)
            .tags([Tag::parse(["d", D_MAP]).unwrap()])
            .custom_created_at(Timestamp::from(100))
            .sign_with_keys(&me)
            .unwrap();
        let map = app
            .subscription_fetched(
                Ok(vec![held]),
                &Edit::Channel(ch.into(), Some("alice".into())),
                "x",
            )
            .unwrap();
        let ours = crate::subscription::builder(&map, app.subscriptions.next_at(100).unwrap())
            .unwrap()
            .sign_with_keys(&me)
            .unwrap();
        app.subscriptions.apply_ours(&ours);
        assert_eq!(app.subscriptions.status(ch).as_deref(), Some("sub alice"));
        // The error publish_new returns for that answer.
        app.subscription_set(
            &ours.id.to_hex(),
            "#flow-jamming subscription: alice",
            Err(anyhow::anyhow!(
                "the relay kept a newer record and dropped this one (duplicate: superseded)"
            )),
        );
        assert_eq!(
            app.subscriptions.status(ch).as_deref(),
            Some("sub kevin (default)")
        );
        let said = app.status.as_ref().map(|s| s.0.clone()).unwrap_or_default();
        assert!(
            said.starts_with("subscription not set:") && said.contains("dropped"),
            "{said}"
        );
        assert!(!said.contains("takes effect"), "{said}");
    }

    /// A pick the box no longer offers is shown and kept, not cleared by
    /// ⏎; a list that shrinks under the cursor is never read as "clear".
    #[test]
    fn b_keeps_a_pick_that_is_not_offered() {
        use crate::subscription::{D_MAP, D_PEOPLE, Edit, Subscriptions, Trust};
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let me = Keys::generate();
        let box_key = Keys::generate();
        let mut app = App::new(me.public_key().to_hex(), None);
        let ch = "5e8e98d5-b696-49e2-8c6c-c0bc8faa831a";
        app.store.channel_mut(ch).name = "flow-jamming".into();
        app.store.channel_mut(ch).loaded = true;
        app.tabs = vec![ch.into()];
        app.subscriptions = Subscriptions::new(Trust {
            operators: vec![me.public_key().to_hex()],
            publishers: vec![box_key.public_key().to_hex()],
        });
        let rec = |k: &Keys, d: &str, c: serde_json::Value, at: u64| {
            EventBuilder::new(Kind::from(30078u16), c.to_string())
                .tags([Tag::parse(["d", d]).unwrap()])
                .custom_created_at(Timestamp::from(at))
                .sign_with_keys(k)
                .unwrap()
        };
        let people = |ids: &[&str], at| {
            rec(
                &box_key,
                D_PEOPLE,
                serde_json::json!({"people": ids.iter().map(|i| serde_json::json!({"id": i})).collect::<Vec<_>>()}),
                at,
            )
        };
        app.subscriptions.apply(&people(&["kevin"], 10));
        app.subscriptions.apply(&rec(
            &me,
            D_MAP,
            serde_json::json!({"channels": {ch: "alice"}}),
            20,
        ));
        let key = |app: &mut App, c| {
            app.on_term(crossterm::event::Event::Key(
                crossterm::event::KeyEvent::from(c),
            ))
        };
        key(&mut app, KeyCode::Char('B'));
        let s = screen_text(&mut app, 100, 30);
        assert!(s.contains("alice (not offered)"), "{s}");
        assert_eq!(
            app.sub_cursor, 2,
            "on alice, after follow-the-default and kevin"
        );
        key(&mut app, KeyCode::Enter);
        let Some(crate::app::Action::SetSubscription { edit, .. }) = app.actions.pop() else {
            panic!("no SetSubscription");
        };
        assert_eq!(
            edit,
            Edit::Channel(ch.into(), Some("alice".into())),
            "kept, not cleared"
        );

        // The list shrinks while the cursor is on its last row.
        app.subscriptions
            .apply(&rec(&me, D_MAP, serde_json::json!({}), 30));
        app.subscriptions.apply(&people(&["kevin", "lucian"], 40));
        key(&mut app, KeyCode::Char('B'));
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Char('j'));
        assert_eq!(app.sub_cursor, 2);
        app.subscriptions.apply(&people(&["kevin"], 50));
        key(&mut app, KeyCode::Enter);
        assert!(app.actions.is_empty(), "nothing sent");
        assert_eq!(app.mode, Mode::Subscription, "still picking");
        assert_eq!(app.sub_cursor, 1);
        key(&mut app, KeyCode::Esc);

        // The rows shift under the cursor (a newer map drops a not-offered
        // row above it): ⏎ must not send the neighbour that slid in.
        app.subscriptions.apply(&rec(
            &me,
            D_MAP,
            serde_json::json!({"default": "zed", "channels": {ch: "alice"}}),
            60,
        ));
        key(&mut app, KeyCode::Char('B'));
        let s = screen_text(&mut app, 100, 30);
        assert!(
            s.contains("alice (not offered)") && s.contains("zed (not offered)"),
            "{s}"
        );
        assert_eq!(app.sub_cursor, 2, "on alice");
        app.subscriptions
            .apply(&rec(&me, D_MAP, serde_json::json!({"default": "zed"}), 70));
        assert_eq!(app.sub_row_id(2), Some(Some("zed".into())));
        key(&mut app, KeyCode::Enter);
        assert!(app.actions.is_empty(), "zed was never picked: nothing sent");
        assert_eq!(app.mode, Mode::Subscription);
        // Seen now: ⏎ again sends what is under the cursor.
        key(&mut app, KeyCode::Enter);
        assert!(matches!(
            app.actions.pop(),
            Some(crate::app::Action::SetSubscription { edit: Edit::Channel(_, Some(p)), .. }) if p == "zed"
        ));
    }

    /// `B` after the fetch: a failed read sends nothing, a no-op says so,
    /// and the relay's refusal takes the pick back off the status line.
    #[test]
    fn b_fetch_and_publish_outcomes() {
        use crate::subscription::{D_MAP, Edit, Subscriptions, Trust};
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let me = Keys::generate();
        let mut app = App::new(me.public_key().to_hex(), None);
        let ch = "5e8e98d5-b696-49e2-8c6c-c0bc8faa831a";
        app.subscriptions = Subscriptions::new(Trust {
            operators: vec![me.public_key().to_hex()],
            publishers: vec![],
        });
        let held = EventBuilder::new(Kind::from(30078u16), r#"{"default":"kevin"}"#)
            .tags([Tag::parse(["d", D_MAP]).unwrap()])
            .custom_created_at(Timestamp::from(100))
            .sign_with_keys(&me)
            .unwrap();
        let edit = Edit::Channel(ch.into(), Some("alice".into()));
        assert!(
            app.subscription_fetched(Err(anyhow::anyhow!("timeout")), &edit, "x")
                .is_none()
        );
        assert!(
            app.subscriptions.map().is_none(),
            "nothing read, nothing built"
        );
        let map = app
            .subscription_fetched(Ok(vec![held.clone()]), &edit, "x")
            .expect("a change");
        assert_eq!(
            map.default.as_deref(),
            Some("kevin"),
            "built on the relay's map"
        );
        assert!(
            app.subscription_fetched(Ok(vec![held]), &Edit::Default(Some("kevin".into())), "y")
                .is_none(),
            "no change: nothing to send"
        );
        let ours = crate::subscription::builder(&map, app.subscriptions.next_at(100).unwrap())
            .unwrap()
            .sign_with_keys(&me)
            .unwrap();
        app.subscriptions.apply_ours(&ours);
        assert_eq!(app.subscriptions.status(ch).as_deref(), Some("sub alice"));
        app.subscription_set(&ours.id.to_hex(), "x", Err(anyhow::anyhow!("rejected")));
        assert_eq!(
            app.subscriptions.status(ch).as_deref(),
            Some("sub kevin (default)")
        );
    }

    /// The agents screen shows each Claude subscription's 5-hour and weekly
    /// bars from the box's usage records, also with no agent online: amber at
    /// 80%, "limit" when rejected, the reset countdown, and "stale" past 20
    /// minutes. Records from another signer don't show.
    #[test]
    fn agents_screen_shows_claude_usage_bars() {
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let (publ, other) = (Keys::generate(), Keys::generate());
        let mut app = App::new("me".into(), None);
        app.usage = crate::usage::Usage::new(vec![publ.public_key().to_hex()]);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let rec = |k: &Keys,
                   person: &str,
                   checked: u64,
                   five: serde_json::Value,
                   week: serde_json::Value| {
            EventBuilder::new(
                Kind::Custom(30078),
                serde_json::json!({"v": 1, "person": person, "label": format!("{person}'s Max"),
                    "checked_at": checked, "five_hour": five, "seven_day": week, "agents": [], "error": null})
                .to_string(),
            )
            .tags([Tag::parse(["d", &format!("claude-usage/{person}")]).unwrap()])
            .custom_created_at(Timestamp::from(checked))
            .sign_with_keys(k)
            .unwrap()
        };
        let w = |u: f64, st: &str, reset: u64| serde_json::json!({"utilization": u, "resets_at": reset, "status": st});
        app.usage.apply(&rec(
            &publ,
            "lucian",
            now - 60,
            // Countdowns truncate to the minute and the render reads the
            // clock again, so pad 30s to keep a second boundary from
            // turning "2h 5m" into "2h 4m".
            w(0.42, "allowed", now + 2 * 3600 + 5 * 60 + 30),
            w(0.85, "allowed_warning", now + 3 * 86400 + 4 * 3600 + 30),
        ));
        app.usage.apply(&rec(
            &publ,
            "kevin",
            now - 3600,
            w(0.5, "rejected", now + 600),
            w(0.1, "allowed", now + 86400),
        ));
        app.usage.apply(&rec(
            &other,
            "mallory",
            now,
            w(0.99, "allowed", now + 60),
            w(0.99, "allowed", now + 60),
        ));
        app.agents_view = true;
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let rows: Vec<String> = (0..30)
            .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        let screen = rows.join("\n");
        let row = |needle: &str| {
            rows.iter()
                .find(|r| r.contains(needle))
                .cloned()
                .unwrap_or_default()
        };
        assert!(screen.contains("Claude usage"), "{screen}");
        let lucian = row("lucian's Max");
        assert!(
            lucian.contains("5h") && lucian.contains("42%") && lucian.contains("in 2h 5m"),
            "{lucian}"
        );
        assert!(
            lucian.contains("week") && lucian.contains("85%") && lucian.contains("in 3d 4h"),
            "{lucian}"
        );
        let kevin = row("kevin's Max");
        assert!(
            kevin.contains("limit") && kevin.contains("stale"),
            "{kevin}"
        );
        assert!(!lucian.contains("stale"), "{lucian}");
        assert!(!screen.contains("mallory"), "{screen}");
        // Kevin's Max sorts before lucian's.
        assert!(screen.find("kevin's Max") < screen.find("lucian's Max"));
        assert!(
            screen.contains("none of your agents are online"),
            "{screen}"
        );
        // The 85% weekly bar is amber, the 42% one is not.
        let amber = super::control::health_color(crate::control::Health::Warn);
        let y = rows
            .iter()
            .position(|r| r.contains("lucian's Max"))
            .unwrap() as u16;
        let fg: Vec<_> = (0..100)
            .filter(|&x| buf[(x, y)].symbol() == "█")
            .map(|x| buf[(x, y)].fg)
            .collect();
        assert!(fg.contains(&amber), "weekly bar amber");
        assert!(fg.iter().any(|c| *c != amber), "5h bar not amber");
        // 80 columns: the stale mark survives; a short screen counts the rest.
        app.usage.apply(&rec(
            &publ,
            "zed",
            now,
            w(0.1, "allowed", now + 60),
            w(0.1, "allowed", now + 60),
        ));
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let narrow: Vec<String> = (0..30)
            .map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        let kevin = narrow.iter().find(|r| r.contains("kevin's Max")).unwrap();
        assert!(kevin.contains("stale 1h"), "{kevin}");
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 16)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer().clone();
        let short: String = (0..16)
            .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            short.contains("kevin's Max") && short.contains("+2 more"),
            "{short}"
        );
    }

    #[test]
    fn pq_blocks_render_as_cards() {
        let rec = pq::request("db \u{202e}password");
        let text_of = |r: &Rendered| -> Vec<String> {
            r.lines
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        let none = |_: &str| None;
        let src = format!("see [doc](https://x.io)\n{}\nthanks", rec.request().block());
        let r = render_body(&src, 80, &[], &|_| None, "lucian", &none);
        let rows = text_of(&r);
        assert_eq!(rows[1], "🔒 lucian asks for: db password");
        assert_eq!(rows.len(), 3);
        assert_eq!((r.copy.len(), r.urls.len()), (3, 1));
        // Fenced, the text after the block is still text, not code.
        let fenced = format!("ask\n```\n{}\n```\nthanks", rec.request().block());
        let r = render_body(&fenced, 80, &[], &|_| None, "lucian", &none);
        assert_eq!(
            text_of(&r),
            ["ask", "🔒 lucian asks for: db password", "thanks"]
        );

        let sealed = pq::seal(&rec.request(), b"hunter2", "../x/pw.txt").unwrap();
        let named = |id: &str| (id == rec.id).then(|| "taskbot".to_string());
        let rows = text_of(&render_body(&sealed, 80, &[], &|_| None, "mallory", &named));
        assert_eq!(
            rows,
            [
                "🔐 sealed by mallory, pw.txt, 7 B",
                "⚠ mallory was not asked: the request named taskbot"
            ]
        );
    }

    #[test]
    fn a_reply_from_someone_the_request_did_not_tag_warns() {
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let (me, asked, other) = (Keys::generate(), Keys::generate(), Keys::generate());
        let mut app = App::new(me.public_key().to_hex(), None);
        let post = |k: &Keys, text: &str, p: Option<&Keys>| {
            let mut tags = vec![Tag::parse(["h", "c1"]).unwrap()];
            if let Some(p) = p {
                tags.push(Tag::parse(["p", &p.public_key().to_hex()]).unwrap());
            }
            EventBuilder::new(Kind::Custom(9), text)
                .tags(tags)
                .sign_with_keys(k)
                .unwrap()
        };
        let tagged = pq::request("x");
        let untagged = pq::request("y");
        app.store
            .apply(&post(&me, &tagged.request().block(), Some(&asked)));
        app.store
            .apply(&post(&me, &untagged.request().block(), None));
        let ch = app.store.channels.get("c1").unwrap();
        let from = |k: &Keys| k.public_key().to_hex();
        assert_eq!(
            app.store.pq_unasked_names(ch, &from(&asked), &tagged.id),
            None
        );
        assert_eq!(
            app.store.pq_unasked_names(ch, &from(&other), &tagged.id),
            Some(app.store.name_of(&from(&asked)))
        );
        assert_eq!(
            app.store.pq_unasked_names(ch, &from(&other), &untagged.id),
            None
        );
        assert_eq!(
            app.store
                .pq_unasked_names(ch, &from(&other), "0000000000000000"),
            None
        );
    }
}
