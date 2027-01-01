//! App state and input handling. Rendering is in `ui.rs`, relay IO in `sync.rs`.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crossterm::event::{
    Event as TermEvent, KeyCode, KeyEvent, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui_image::picker::Picker;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::chanmode::{self, ChanMode, Overrides};
use crate::checklist::Checklists;
use crate::clip::Pending;
use crate::config::Loop;
use crate::control::Board;
use crate::draft::Draft;
use crate::ice::Ice;
use crate::keys::Mode;
use crate::live::ConnState;
use crate::media::Media;
use crate::mention;
use crate::model::Store;
use crate::needs::{self, Row};
use crate::reach::Also;
use crate::readstate::{self, ReadState};
use crate::routing::{self, Decision, Lane, Pick, Window};
use crate::sections::Section;
use crate::subscription::{self, Subscriptions};
use crate::telemetry::Agents;
use crate::unread::{self, Next};

/// The `B` picker's three tabs, in ring order: whose subscription this
/// channel spends, the default for all, this channel's Claude model.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SubTab {
    Channel,
    Default,
    Model,
}

impl SubTab {
    /// The next tab round the ring (the previous one when `back`).
    pub fn step(self, back: bool) -> Self {
        use SubTab::*;
        match (self, back) {
            (Channel, false) | (Model, true) => Default,
            (Default, false) | (Channel, true) => Model,
            (Model, false) | (Default, true) => Channel,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    Timeline,
    Thread,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Tab(usize),
    Message(Pane, String),
    Compose,
    Section(usize),
    ConfirmYes,
    ConfirmNo,
    CloseThread,
    /// The reading-width slider on the body's right edge.
    Handle,
    /// A row in the checklist pane.
    ChecklistItem(usize),
    /// A card or outcome line on the routing view.
    RoutingPick(Pick),
}

/// A piece of a link on screen, from the last draw.
#[derive(Clone, Debug)]
pub struct LinkHit {
    pub rect: Rect,
    pub url: String,
    /// (message id, link number in it): the pieces of one wrapped link share it.
    pub key: (String, usize),
}

/// A row of message text on screen, from the last draw, for drag-to-copy.
#[derive(Clone, Debug)]
pub struct TextRow {
    pub x: u16,
    pub y: u16,
    pub text: String,
    /// It continues the row above (a soft wrap), so copying joins them.
    pub soft: bool,
    /// Its text's first and end column: indent and padding are left out.
    pub lead: usize,
    pub end: usize,
    pub msg: String,
}

/// A cursor move this big is g / G: to the first or last message.
const JUMP: usize = 100_000;

/// Where a link took you from, for Backspace / ^o.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Jump {
    pub channel: String,
    pub selected: Option<String>,
    /// Open thread root and the reply picked in it.
    pub thread: Option<(String, Option<String>)>,
    /// Opened from the "waiting on you" queue: going back shows it again.
    pub queue: bool,
}

/// Things the user asked for that need the network. `main` executes them.
pub enum Action {
    OpenChannel(String),
    Send {
        channel: String,
        root: Option<String>,
        parent: Option<String>,
    },
    ThumbsUp {
        target: String,
    },
    /// `!rotate` to one agent: a fresh session in that channel.
    Reset {
        channel: String,
        root: Option<String>,
        agent: String,
    },
    /// Archive a channel for everyone (kind 9002, `archived` true).
    Archive(String),
    Upload,
    LoadOlder(String),
    ReloadSections,
    /// Move a channel into a section (`None` = the unsectioned group).
    MoveChannel {
        channel: String,
        section: Option<String>,
    },
    /// A section's tabs in a new order (synced, see sections::LANE_ORDER).
    Order {
        section: String,
        ids: Vec<String>,
    },
    LoadImage(String),
    EncodeImage((String, u16, u16)),
    /// Decode the pending upload so the confirm box can show it.
    PreviewPending,
    /// Read a dropped file (or the clipboard, for None) off the UI loop;
    /// files can be hundreds of MB.
    ReadAttachment(Option<std::path::PathBuf>),
    OpenThread {
        channel: String,
        root: String,
    },
    /// Hand a URL to the OS (browser, Buzz Desktop).
    OpenUrl(String),
    /// Put text on the system clipboard.
    Copy(String),
    /// Download images and open them in the OS viewer (Preview), all in
    /// one window, showing `current` first.
    OpenImages {
        urls: Vec<String>,
        current: usize,
    },
    /// A Q: a new top-level message in #quick, @mentioning `agent`.
    /// `text` is what was typed, back in the box if the relay refuses.
    SendQuick {
        channel: String,
        content: String,
        agent: String,
        text: String,
    },
    /// A pq block, as its own message in a channel or thread, tagging `to`.
    SendPq {
        channel: String,
        root: Option<String>,
        content: String,
        to: Vec<String>,
    },
    /// Look up these people's names (the Q agent's, in #quick).
    WantProfiles(Vec<String>),
    /// Read the control channel's notes, replies and reactions.
    LoadControl,
    /// A vote on a control request: a kind-7 reaction to the note.
    React {
        target: String,
        emoji: String,
        label: String,
        /// The big item this 👍 also approves.
        also: Option<Also>,
    },
    /// The 👍 on the merge card an ask is about.
    Approve {
        ask: String,
        also: Also,
    },
    /// Put an ask on ice, or take it off (`ice.until` 0): a reply in its
    /// #control thread.
    Ice {
        target: String,
        ice: Ice,
    },
    /// `B`: re-read the map from the relay, apply the edit to the newest,
    /// sign and publish (`label` says what changed).
    SetSubscription {
        edit: subscription::Edit,
        label: String,
    },
    /// `M`: set a channel's mode (see `chanmode::plan`).
    SetMode {
        channel: String,
        pick: ChanMode,
    },
    /// A typing pulse (kind 20002) in a channel or thread.
    Typing {
        channel: String,
        root: Option<String>,
    },
    SaveState,
    Quit,
}

pub struct App {
    pub store: Store,
    pub mode: Mode,
    pub conn: ConnState,
    pub tabs: Vec<String>,
    pub active: usize,
    pub sections: Vec<Section>,
    pub sections_loaded: bool,
    pub channels_loaded: bool,
    /// Section ids whose channels are the tabs.
    pub chosen: Vec<String>,
    pub picker_cursor: usize,
    /// The tab the reorder pop-up (T) is on.
    pub order_cursor: usize,
    pub picker_marks: HashSet<String>,
    /// Marks changed since the picker opened. Until then Enter switches to
    /// the section under the cursor.
    pub picker_touched: bool,
    pub focus: Pane,
    /// channel -> selected top-level message (None = follow newest)
    pub selected: HashMap<String, String>,
    /// open thread: (channel, root) and selected reply
    pub thread: Option<(String, String)>,
    pub thread_selected: Option<String>,
    /// Unsent text per conversation: (channel, thread root) -> draft.
    pub drafts: HashMap<(String, Option<String>), Draft>,
    /// Where typing goes when no channel is open.
    pub stray_draft: Draft,
    pub mention_pick: usize,
    pub pending: Option<Pending>,
    pub uploading: bool,
    pub status: Option<(String, Instant)>,
    pub sent_flash: Option<(usize, Instant)>,
    pub tick: u64,
    /// The empty/loading screen on show and the tick it appeared, so the
    /// garden grows from the start each time one comes up.
    pub empty: Option<(String, u64)>,
    pub empty_prev: Option<(String, u64)>,
    /// The full-screen agents view (`a`).
    pub agents_view: bool,
    /// The card picked on the agents view (j/k), for `r`.
    pub agents_cursor: usize,
    /// Agent (pubkey, name) waiting on the y/n before its reset, and the
    /// (channel, thread root) it was asked about.
    pub reset_ask: Option<(String, String, String, Option<String>)>,
    /// The channel `a` in the tab menu asked about archiving.
    pub archive_ask: Option<String>,
    pub agents: Agents,
    pub media: Media,
    pub picker: Option<Picker>,
    pub viewer: Option<String>,
    /// Every image in the pane the viewer was opened from, oldest first.
    pub viewer_list: Vec<String>,
    pub hits: Vec<(Rect, Hit)>,
    pub links: Vec<LinkHit>,
    /// Hint letters typed so far in `f` mode.
    pub hint_typed: String,
    /// A channel outside the chosen sections that a link opened, shown as
    /// one extra tab at the end until you leave it.
    pub extra: Option<String>,
    /// Where links took you from, newest last.
    pub jumps: Vec<Jump>,
    /// Timeline/thread page height from the last draw, for ^d/^u.
    pub page: usize,
    /// The focused pane's messages from the last draw, top to bottom, with
    /// their height in lines, and the pane's height: d u page by these.
    pub blocks: Vec<(String, usize)>,
    pub pane_h: usize,
    /// The line of `blocks` at the top of the pane in that draw.
    pub view_top: usize,
    /// Rows the checklist's item list showed in the last draw.
    pub checklist_rows: usize,
    /// Line offset into a message taller than the pane: (message id, lines
    /// from its top). usize::MAX = its bottom. Keyed by id, so moving to
    /// another message drops it.
    pub peek: Option<(String, usize)>,
    /// From the last draw of the focused pane, when its cursor message is
    /// taller than the pane: (id, message height, pane height, offset shown).
    pub tall: Option<(String, usize, usize, usize)>,
    /// Reading width from the slider, in columns; None = full width.
    pub read_width: Option<u16>,
    /// Widest the body can be, from the last draw (for `[` `]`).
    pub body_max: u16,
    pub body_x: u16,
    /// Dragging the slider, and when it was last clicked (double-click resets).
    pub dragging: bool,
    pub handle_click: Option<std::time::Instant>,
    pub texts: Vec<TextRow>,
    /// Left button held on a message: where, and on which. A release
    /// without a drag is a click on it.
    pub press: Option<((u16, u16), Pane, String)>,
    /// Text picked by a drag, (from, to) as (column, row) on screen.
    pub sel: Option<((u16, u16), (u16, u16))>,
    pub actions: Vec<Action>,
    /// Drafts of messages in flight, restored if the relay rejects them.
    /// event id -> (channel, thread root, the draft it came from)
    pub pending_sends: HashMap<String, (String, Option<String>, Draft)>,
    pub relay_host: String,
    /// channel -> (bot I last tagged there, when). Saved, so it survives
    /// restarts even when that message is older than the loaded history.
    pub last_bot: HashMap<String, (String, u64)>,
    /// Text put in a blank draft on entering insert; Esc drops it untouched.
    prefill: Option<String>,
    /// Read positions shared with Desktop and our other devices.
    pub read: ReadState,
    /// channel -> the bell's last place there (see [`unread::bell`]).
    pub bell: HashMap<String, (u64, Next)>,
    /// Identities the relay has archived: left out of @ completion.
    pub archived: HashSet<String>,
    /// A message to keep at the top of its pane while it is the cursor
    /// (the bell lands with it at the top).
    pub anchor: Option<(Pane, String)>,
    /// The operator loop's checklist records, every channel's.
    pub checklists: Checklists,
    /// The checklist pane (`c`) and the item picked in it.
    pub checklist_view: bool,
    pub checklist_cursor: usize,
    /// The Q box (`Q` / `^q`): its text, and whether it carries this channel.
    pub quick_draft: Draft,
    pub quick_include: bool,
    /// The pq box (`P` / `p`), and pq's key inbox (`$PQ_HOME`, `~/.pqbox`).
    pub pq: Option<crate::pqbox::PqBox>,
    pub pq_store: Option<buzz_vim_core::pq::Store>,
    pub loop_: Loop,
    /// channel -> when we last sent a typing pulse there (secs).
    pub typed: HashMap<String, u64>,
    /// The owner's saved channel modes (kind 30078 `buzz-mode:`).
    pub modes: Overrides,
    /// The mode picker's row (`ChanMode::ALL`).
    pub mode_cursor: usize,
    /// A tab flashes (set by drawing): ticks redraw.
    pub flashing: bool,
    /// The needs rows as last drawn; the tab flags come from these.
    pub needs: Vec<Row>,
    /// The routing view (`w`): how the watcher routed each stop it judged.
    pub routing_view: bool,
    pub routing_window: Window,
    /// The card or outcome line picked (j k ⇥).
    pub routing_pick: Pick,
    /// The sample on show from that pick: its nth newest decision.
    pub routing_sample: Option<usize>,
    /// Why for the sample, and the step picked in it.
    pub routing_why: Option<usize>,
    /// The Control view (`C`): the waiting-on-you queue, or with `c`
    /// #control's notes.
    pub control_view: bool,
    /// `C` opens on the "waiting on you" queue (cd963ee5): the needs rows,
    /// each with its thread's last messages; `c` flips to the cockpit.
    pub control_queue: bool,
    /// The queue row picked.
    pub queue_cursor: usize,
    pub control: Board,
    /// The topic open (the day list), and the note open in it.
    pub control_topic: Option<String>,
    pub control_note: Option<String>,
    /// The row picked on the topic or day list.
    pub control_cursor: usize,
    /// Rows scrolled down on a note.
    pub control_scroll: usize,
    /// Tallest scroll from the last draw.
    pub control_max_scroll: usize,
    /// The action asked about (y/n) before voting, and the request it is on.
    pub control_vote: Option<usize>,
    pub control_vote_on: Option<String>,
    /// What the box says the vote also approves, and so what it sends.
    pub control_vote_also: Option<Also>,
    /// Lucian's asks on ice, as last drawn: the queue's last group, after
    /// `needs`.
    pub iced: Vec<(Row, Ice)>,
    /// `z`'s reason as typed, and the ask it is about.
    pub ice_draft: Draft,
    pub ice_on: Option<String>,
    /// Requests whose vote is on its way to the relay: no second one (a
    /// double tap) until it answers.
    pub control_sending: std::collections::BTreeSet<String>,
    /// Votes (and ice marks) sent with no answer (the event, its label, the
    /// error, since when), a vote still in `control_sending`: a read of #control begun after
    /// that decides.
    pub control_unsure: Vec<(nostr::Event, String, String, std::time::Instant)>,
    /// Which Claude subscription each channel's agents spend (`B`).
    pub subscriptions: Subscriptions,
    /// Each Claude subscription's 5-hour and weekly usage (agents screen).
    pub usage: crate::usage::Usage,
    /// The `B` picker's tab, and its row (0 = follow the default / each
    /// agent's owner / each agent's default model).
    pub sub_tab: SubTab,
    pub sub_cursor: usize,
    /// The row under the cursor as last drawn from (None: none yet; Some(None):
    /// follow the default). ⏎ refuses if the rows moved under it since.
    pub sub_expect: Option<Option<String>>,
    /// ⏎ was pressed once with no relay map yet: the next ⏎ publishes the
    /// first record, which replaces the dashboard's whole map.
    pub sub_confirm: bool,
    /// Today for the overview's sparklines (YYYY-MM-DD); None = the UTC
    /// date now. Tests pin it.
    pub control_today: Option<String>,
}

/// Keys the control views (the queue and the cockpit) swallow: writing,
/// threads and reactions would act on the channel hidden under them.
fn acts_on_channel(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::Char(
            'i' | '+' | 'o' | 'O' | 'n' | 'l' | '<' | '>' | '[' | ']' | 's' | 'T' | 'R' | 'd' | 'u'
        ) | KeyCode::Enter
            | KeyCode::Right
            | KeyCode::PageDown
            | KeyCode::PageUp
    )
}

impl App {
    pub fn new(me: String, picker: Option<Picker>) -> Self {
        App {
            store: Store::new(me),
            mode: Mode::Normal,
            conn: ConnState::Connecting,
            tabs: vec![],
            active: 0,
            sections: vec![],
            sections_loaded: false,
            channels_loaded: false,
            chosen: vec![],
            picker_cursor: 0,
            order_cursor: 0,
            picker_marks: HashSet::new(),
            picker_touched: false,
            focus: Pane::Timeline,
            selected: HashMap::new(),
            thread: None,
            thread_selected: None,
            drafts: HashMap::new(),
            stray_draft: Draft::default(),
            mention_pick: 0,
            pending: None,
            uploading: false,
            status: None,
            sent_flash: None,
            tick: 0,
            empty: None,
            empty_prev: None,
            agents_view: false,
            agents_cursor: 0,
            reset_ask: None,
            archive_ask: None,
            agents: Agents::default(),
            media: Media::default(),
            picker,
            viewer: None,
            viewer_list: vec![],
            hits: vec![],
            links: vec![],
            hint_typed: String::new(),
            extra: None,
            jumps: vec![],
            page: 20,
            blocks: vec![],
            pane_h: 0,
            view_top: 0,
            checklist_rows: 10,
            peek: None,
            tall: None,
            read_width: None,
            body_max: 80,
            body_x: 0,
            dragging: false,
            handle_click: None,
            texts: vec![],
            press: None,
            sel: None,
            actions: vec![],
            pending_sends: HashMap::new(),
            relay_host: String::new(),
            last_bot: HashMap::new(),
            prefill: None,
            read: ReadState::new(readstate::new_id(), readstate::new_id()),
            bell: HashMap::new(),
            archived: HashSet::new(),
            anchor: None,
            checklists: Checklists::default(),
            checklist_view: false,
            checklist_cursor: 0,
            quick_draft: Draft::default(),
            pq: None,
            pq_store: buzz_vim_core::pq::Store::from_env(),
            quick_include: false,
            loop_: Loop::default(),
            typed: HashMap::new(),
            modes: Overrides::default(),
            mode_cursor: 0,
            flashing: false,
            needs: vec![],
            routing_view: false,
            routing_window: Window::Day,
            routing_pick: Pick {
                lane: Lane::NotRunning,
                outcome: None,
            },
            routing_sample: None,
            routing_why: None,
            control_view: false,
            control_queue: true,
            queue_cursor: 0,
            control: Board::new(crate::control::DEFAULT_CHANNEL),
            control_topic: None,
            control_note: None,
            control_cursor: 0,
            control_scroll: 0,
            control_max_scroll: 0,
            control_vote: None,
            control_vote_on: None,
            control_vote_also: None,
            iced: vec![],
            ice_draft: Draft::default(),
            ice_on: None,
            control_sending: Default::default(),
            control_unsure: vec![],
            subscriptions: Subscriptions::default(),
            usage: Default::default(),
            sub_tab: SubTab::Channel,
            sub_cursor: 0,
            sub_expect: None,
            sub_confirm: false,
            control_today: None,
        }
    }

    /// Whether a tick should trigger a redraw (spinners, flashes, loading).
    pub fn animating(&self) -> bool {
        self.uploading
            || self.flashing
            || self.conn != ConnState::Online
            || self.agents.by_pubkey.values().any(|a| a.is_busy())
            || self
                .sent_flash
                .is_some_and(|(_, t)| t.elapsed().as_millis() < 1600)
            || self
                .status
                .as_ref()
                .is_some_and(|(_, t)| t.elapsed().as_secs() < 7)
            || self
                .media
                .images
                .values()
                .any(|s| matches!(s, crate::media::Slot::Loading))
            || self
                .current()
                .and_then(|c| self.store.channels.get(c))
                .is_none_or(|c| !c.loaded || c.timeline.is_empty())
    }

    pub fn say(&mut self, s: impl Into<String>) {
        let s = s.into();
        crate::log::line(format!("status: {s}"));
        self.status = Some((s, Instant::now()));
    }

    /// `r` on the agents view: ask before resetting the picked agent.
    fn ask_reset(&mut self) {
        let Some(channel) = self.current().map(str::to_string) else {
            return;
        };
        let rows = self.agents.rows(&self.store, Some(&channel));
        let Some(r) = rows.get(self.agents_cursor.min(rows.len().saturating_sub(1))) else {
            return;
        };
        let root = self
            .thread
            .as_ref()
            .filter(|t| t.0 == channel)
            .map(|t| t.1.clone());
        self.reset_ask = Some((r.pubkey.clone(), r.name.clone(), channel, root));
        self.mode = Mode::Reset;
    }

    /// Send `!rotate` from you to the agent, in this channel (in the open
    /// thread when there is one, for thread-scoped sessions). The harness
    /// starts that agent's next turn here with a fresh session.
    fn reset_agent(&mut self) {
        self.mode = Mode::Normal;
        let Some((agent, name, channel, root)) = self.reset_ask.take() else {
            return;
        };
        self.agents.rotated(&agent, &channel);
        self.actions.push(Action::Reset {
            channel,
            root,
            agent,
        });
        self.actions.push(Action::SaveState);
        self.say(format!("resetting {name}…"));
    }

    pub fn current(&self) -> Option<&str> {
        self.tabs.get(self.active).map(String::as_str)
    }

    pub fn draft_mut(&mut self) -> &mut Draft {
        match self.draft_target() {
            Some((channel, root)) => self.drafts.entry((channel, root)).or_default(),
            None => &mut self.stray_draft,
        }
    }

    /// Where typing goes right now: (channel, thread root).
    pub fn draft_target(&self) -> Option<(String, Option<String>)> {
        match (&self.thread, self.focus) {
            (Some((c, r)), Pane::Thread) => Some((c.clone(), Some(r.clone()))),
            _ => self.current().map(|c| (c.to_string(), None)),
        }
    }

    /// The draft for a channel (root None) or a thread, open or not.
    pub fn draft_for(&mut self, channel: &str, root: Option<&str>) -> &mut Draft {
        self.drafts
            .entry((channel.to_string(), root.map(str::to_string)))
            .or_default()
    }

    /// A keypress in the compose box: a typing pulse, at most one per
    /// channel every few seconds, as Desktop sends them.
    fn typing(&mut self) {
        let Some((channel, root)) = self.draft_target() else {
            return;
        };
        let now = crate::sync::now();
        let last = self.typed.get(&channel).copied().unwrap_or(0);
        if now < last + crate::model::TYPING_EVERY {
            return;
        }
        self.typed.insert(channel.clone(), now);
        self.actions.push(Action::Typing { channel, root });
    }

    pub fn draft_ref(&self) -> &Draft {
        static EMPTY: std::sync::LazyLock<Draft> = std::sync::LazyLock::new(Draft::default);
        match self.draft_target() {
            Some(key) => self.drafts.get(&key).unwrap_or(&EMPTY),
            None => &self.stray_draft,
        }
    }

    /// Rebuild tabs from the chosen sections (or every channel when there
    /// are no sections), keeping the active channel if it is still there.
    pub fn rebuild_tabs(&mut self) {
        let keep = self.current().map(str::to_string);
        let mut tabs: Vec<String> = vec![];
        let chosen: Vec<&Section> = if self.chosen.is_empty() {
            self.sections.iter().take(1).collect()
        } else {
            self.sections
                .iter()
                .filter(|s| self.chosen.contains(&s.id))
                .collect()
        };
        for s in chosen {
            for c in &s.channels {
                if !tabs.contains(c) && self.store.channels.get(c).is_none_or(|ch| !ch.archived) {
                    tabs.push(c.clone());
                }
            }
        }
        if tabs.is_empty() {
            let mut all: Vec<&crate::model::Channel> = self
                .store
                .channels
                .values()
                .filter(|c| c.is_member && !c.archived && !c.name.is_empty())
                .collect();
            all.sort_by_key(|c| (c.is_dm, c.name.to_lowercase()));
            tabs = all.into_iter().map(|c| c.id.clone()).collect();
        }
        match &self.extra {
            Some(x) if tabs.contains(x) => self.extra = None,
            Some(x) => tabs.push(x.clone()),
            None => {}
        }
        self.tabs = tabs;
        self.active = keep
            .and_then(|k| self.tabs.iter().position(|t| *t == k))
            .unwrap_or(0);
        self.open_current();
    }

    pub fn open_current(&mut self) {
        if let Some(id) = self.current().map(str::to_string) {
            let ch = self.store.channel_mut(&id);
            ch.unread.clear();
            ch.mentioned.clear();
            self.actions.push(Action::OpenChannel(id));
        }
    }

    /// A thread's replies are seen through now.
    pub fn mark_thread(&mut self, root: &str) {
        self.read
            .mark(&unread::thread_key(root), crate::sync::now());
    }

    /// The bell: the newest activity in this tab, read or not; a thread
    /// opens on its first new reply, at the top. The same place again
    /// until something newer arrives. Never leaves the tab.
    fn bell(&mut self) {
        let Some(c) = self.current().map(str::to_string) else {
            return;
        };
        let Some(b) = self.store.channels.get(&c).and_then(|ch| {
            unread::bell(
                ch,
                &self.store.me,
                &self.read,
                crate::sync::now(),
                self.bell.get(&c),
            )
        }) else {
            return;
        };
        self.bell.insert(c, b.clone());
        self.land(b.1);
    }

    fn land(&mut self, n: Next) {
        let Some(c) = self.current().map(str::to_string) else {
            return;
        };
        self.peek = None;
        match n {
            Next::Message(id) => {
                self.thread = None;
                self.thread_selected = None;
                self.focus = Pane::Timeline;
                let last = self.timeline_ids().last() == Some(&id);
                self.set_cursor(id.clone(), last);
                self.anchor = Some((Pane::Timeline, id));
            }
            Next::Reply { root, id } => {
                self.actions.push(Action::OpenThread {
                    channel: c.clone(),
                    root: root.clone(),
                });
                self.thread = Some((c, root.clone()));
                self.focus = Pane::Thread;
                let last = self.thread_ids().last() == Some(&id);
                self.set_cursor(id.clone(), last);
                self.anchor = Some((Pane::Thread, id));
                self.mark_thread(&root);
            }
        }
    }

    fn switch_tab(&mut self, i: usize) {
        self.routing_view = false;
        self.control_view = false;
        if i < self.tabs.len() && i != self.active {
            self.active = i;
            self.thread = None;
            self.focus = Pane::Timeline;
            self.drop_extra();
            self.open_current();
            self.actions.push(Action::SaveState);
        }
    }

    /// The extra tab goes away once you are on another one.
    fn drop_extra(&mut self) {
        let Some(x) = self.extra.clone() else { return };
        if self.current() == Some(x.as_str()) {
            return;
        }
        self.extra = None;
        if let Some(i) = self.tabs.iter().position(|t| *t == x) {
            self.tabs.remove(i);
            if self.active > i {
                self.active -= 1;
            }
        }
    }

    // ---------- needs ----------

    /// The needs rows from what we hold now.
    pub fn needs_rows(&self) -> Vec<Row> {
        let bot = |pk: &str| needs::is_bot(&self.store, &self.agents, &self.checklists, pk);
        needs::rows(
            &self.store,
            &self.checklists,
            &self.control,
            bot,
            crate::sync::now(),
        )
    }

    /// The asks on ice, from what we hold now.
    pub fn iced_rows(&self) -> Vec<(Row, Ice)> {
        needs::iced_rows(
            &self.store,
            &self.checklists,
            &self.control,
            crate::sync::now(),
        )
    }

    // ---------- channel mode ----------

    /// A channel's tab: its mode and flag, from `rows` (`needs_rows`).
    pub fn chan_tab(&self, rows: &[Row], channel: &str) -> chanmode::Tab {
        let is_bot = |pk: &str| needs::is_bot(&self.store, &self.agents, &self.checklists, pk);
        chanmode::tab(
            &chanmode::World {
                store: &self.store,
                lists: &self.checklists,
                saved: &self.modes,
                rows,
                is_bot: &is_bot,
                typed: self.typed.get(channel).copied().unwrap_or(0),
            },
            channel,
        )
    }

    /// Tabs with a flag, and since when.
    pub fn flagged_tabs(&self, rows: &[Row]) -> Vec<(String, u64)> {
        self.tabs
            .iter()
            .filter_map(|c| Some((c.clone(), self.chan_tab(rows, c).flag?.1)))
            .collect()
    }

    fn open_chanmode(&mut self) {
        let Some(c) = self.current().map(str::to_string) else {
            return;
        };
        if self.store.channels.get(&c).is_some_and(|ch| ch.is_dm) {
            return self.say("DMs have no mode");
        }
        let now = self.chan_tab(&self.needs_rows(), &c).mode;
        self.mode_cursor = ChanMode::ALL.iter().position(|m| *m == now).unwrap_or(0);
        self.mode = Mode::Switch;
    }

    fn key_chanmode(&mut self, k: KeyEvent) {
        let n = ChanMode::ALL.len();
        match k.code {
            KeyCode::Char('j') | KeyCode::Down | KeyCode::Char('M') => {
                self.mode_cursor = (self.mode_cursor + 1) % n
            }
            KeyCode::Char('k') | KeyCode::Up => self.mode_cursor = (self.mode_cursor + n - 1) % n,
            KeyCode::Enter => {
                self.mode = Mode::Normal;
                if let Some(channel) = self.current().map(str::to_string) {
                    let pick = ChanMode::ALL[self.mode_cursor % n];
                    self.actions.push(Action::SetMode { channel, pick });
                }
            }
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            _ => {}
        }
    }

    /// `!`: the next flagged tab, oldest flag first, round again.
    fn next_flagged(&mut self) {
        let flagged = self.flagged_tabs(&self.needs_rows());
        let Some(c) = chanmode::next_flagged(&flagged, self.current()).map(str::to_string) else {
            return self.say("nothing flagged");
        };
        if let Some(i) = self.tabs.iter().position(|t| *t == c) {
            self.switch_tab(i);
        }
    }

    // ---------- control ----------

    fn open_control(&mut self) {
        self.control_view = true;
        // C always opens on the queue, never on a note left open before.
        self.control_queue = true;
        self.control_note = None;
        self.control_topic = None;
        self.routing_view = false;
        self.agents_view = false;
        self.checklist_view = false;
        if !self.control.loaded {
            self.actions.push(Action::LoadControl);
        }
    }

    /// The note on screen, if one is open.
    pub fn control_open_note(&self) -> Option<&crate::control::Note> {
        self.control_note
            .as_deref()
            .and_then(|id| self.control.note(id))
    }

    /// The day the overview's sparklines end on.
    pub fn control_day(&self) -> String {
        self.control_today
            .clone()
            .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m-%d").to_string())
    }

    /// The overview's picks, top to bottom: the open requests in the strip
    /// (ids), then the topic tiles (names).
    pub fn control_overview(&self) -> (Vec<String>, Vec<String>) {
        let reqs = self
            .control
            .card_requests(crate::sync::now())
            .iter()
            .take(crate::control::STRIP_MAX)
            .map(|n| n.id.clone())
            .collect();
        let tiles = self
            .control
            .tiles(&self.control_day())
            .into_iter()
            .map(|t| t.topic)
            .collect();
        (reqs, tiles)
    }

    /// Rows of the list on screen: the overview's picks, or the open
    /// topic's days.
    fn control_rows(&self) -> usize {
        match &self.control_topic {
            None => {
                let (r, t) = self.control_overview();
                r.len() + t.len()
            }
            Some(t) => self.control.days(t).len(),
        }
    }

    fn control_open(&mut self) {
        let i = self.control_cursor;
        match self.control_topic.clone() {
            None => {
                let (reqs, tiles) = self.control_overview();
                if let Some(id) = reqs.get(i) {
                    // Straight to the request; back returns here.
                    self.control_note = Some(id.clone());
                    self.control_scroll = 0;
                } else if let Some(t) = tiles.get(i - reqs.len()) {
                    self.control_topic = Some(t.clone());
                    self.control_cursor = 0;
                }
            }
            Some(t) => {
                if let Some(n) = self.control.days(&t).get(i) {
                    self.control_note = Some(n.id.clone());
                    self.control_scroll = 0;
                }
            }
        }
    }

    fn control_back(&mut self) {
        if self.control_note.take().is_some() {
            return;
        }
        if let Some(t) = self.control_topic.take() {
            // Back on the tile it came from.
            let (reqs, tiles) = self.control_overview();
            self.control_cursor = reqs.len() + tiles.iter().position(|r| *r == t).unwrap_or(0);
            return;
        }
        // The cockpit's overview goes back to the queue.
        self.control_queue = true;
    }

    /// The queue is on screen (not the cockpit, a topic or a note).
    pub fn on_queue(&self) -> bool {
        self.control_queue && self.control_note.is_none() && self.control_topic.is_none()
    }

    /// The queue's rows: what waits, then the asks on ice.
    pub fn queue_len(&self) -> usize {
        self.needs.len() + self.iced.len()
    }

    /// The queue row picked.
    fn queue_row(&self) -> Option<&Row> {
        let i = self.queue_cursor;
        let iced = || self.iced.get(i - self.needs.len()).map(|(r, _)| r);
        self.needs.get(i).or_else(iced)
    }

    /// `z` on a queue row: asks why, then puts the ask on ice; on one that
    /// is on ice, takes it off at once.
    fn queue_ice(&mut self) {
        let Some(r) = self.queue_row() else {
            return self.say("nothing here to put on ice");
        };
        let Some(id) = r.ask_id().map(str::to_string) else {
            return self.say("not an ask: only asks go on ice");
        };
        let Some(n) = self.control.note(&id) else {
            return;
        };
        if let Err(why) = self.control.can_ice(n, &self.store.me) {
            return self.say(format!("can't: {why}"));
        }
        if self.queue_cursor < self.needs.len() {
            self.ice_draft.clear();
            self.ice_on = Some(id);
            self.mode = Mode::Ice;
        } else {
            let ice = Ice {
                until: 0,
                reason: String::new(),
            };
            self.actions.push(Action::Ice { target: id, ice });
            // Its row goes up to the asks: stay in the group.
            self.queue_cursor += 1;
        }
    }

    /// The reason prompt: one line.
    fn key_ice(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let d = &mut self.ice_draft;
        match k.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.say("not put on ice");
            }
            // The prompt stays for what is missing.
            KeyCode::Enter => {
                let now = crate::sync::now();
                let id = self.ice_on.clone().unwrap_or_default();
                let ice = crate::ice::parse(&d.text, now).and_then(|ice| {
                    let me = &self.store.me;
                    self.control.ice_reply(&id, &ice, me, now).map(|_| ice)
                });
                match ice {
                    Ok(ice) => {
                        self.mode = Mode::Normal;
                        self.ice_on = None;
                        self.actions.push(Action::Ice { target: id, ice });
                        // The last row that waits: not onto the group under
                        // it, where a second z takes another ask off ice.
                        if self.queue_cursor + 1 == self.needs.len() {
                            self.queue_cursor = self.queue_cursor.saturating_sub(1);
                        }
                    }
                    Err(why) => self.say(format!("not put on ice: {why}")),
                }
            }
            KeyCode::Char('w') if ctrl => d.delete_word(),
            KeyCode::Char('u') if ctrl => d.clear(),
            KeyCode::Char('a') if ctrl => d.home(),
            KeyCode::Char('e') if ctrl => d.end(),
            KeyCode::Char(c) if !ctrl => d.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace => d.backspace(),
            KeyCode::Delete => d.delete(),
            KeyCode::Left => d.left(),
            KeyCode::Right => d.right(),
            KeyCode::Home => d.home(),
            KeyCode::End => d.end(),
            _ => {}
        }
    }

    /// ⏎ on a queue row: its thread at its message. Backspace comes back.
    fn queue_open(&mut self) {
        let Some(r) = self.queue_row().cloned() else {
            return;
        };
        let (here, steps) = (self.here(), self.jumps.len());
        self.follow(&r.link());
        if self.control_view {
            return;
        }
        // The step back is to the queue, over where it was opened.
        self.jumps.truncate(steps);
        self.jumps.extend(here.map(|h| Jump { queue: true, ..h }));
    }

    /// Keys on the queue. True when the key was its own.
    fn key_queue(&mut self, k: KeyEvent) -> bool {
        let last = self.queue_len().saturating_sub(1);
        // The rows may have shrunk since the last draw.
        self.queue_cursor = self.queue_cursor.min(last);
        match k.code {
            KeyCode::Char('C')
            | KeyCode::Char('h')
            | KeyCode::Left
            | KeyCode::Esc
            | KeyCode::Backspace => self.control_view = false,
            KeyCode::Char('c') => {
                self.control_queue = false;
                self.control_cursor = 0;
            }
            KeyCode::Char('r') => {
                self.actions.push(Action::LoadControl);
                self.say("reloading #control");
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.queue_cursor = (self.queue_cursor + 1).min(last)
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.queue_cursor = self.queue_cursor.saturating_sub(1)
            }
            KeyCode::Char('g') | KeyCode::Home => self.queue_cursor = 0,
            KeyCode::Char('G') | KeyCode::End => self.queue_cursor = last,
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.queue_open(),
            // A digit reacts to an ask row with that choice; with no rows it
            // leaves for the tab, as elsewhere.
            KeyCode::Char(c @ '1'..='9') => {
                if self.queue_len() == 0 {
                    return false;
                }
                match self.queue_row().and_then(|r| r.ask_id()) {
                    Some(id) => {
                        let id = id.to_string();
                        self.ask_vote(&id, c as usize - '1' as usize)
                    }
                    None => self.say("not an ask: ⏎ opens it to answer"),
                }
            }
            KeyCode::Char('z') => self.queue_ice(),
            code if acts_on_channel(code) => {}
            _ => return false,
        }
        true
    }

    /// The request a vote is asked about.
    pub fn control_vote_note(&self) -> Option<&crate::control::Note> {
        self.control_vote_on
            .as_deref()
            .and_then(|id| self.control.note(id))
    }

    /// Whether `me` may vote `action` on `n` now: the board's rule, and no
    /// vote of ours on it still in flight.
    pub fn can_vote(&self, n: &crate::control::Note, action: usize) -> Result<(), String> {
        self.control.can_vote(n, action, &self.store.me)?;
        if self.control_sending.contains(&n.id) {
            return Err("your vote on this request is still being sent".into());
        }
        Ok(())
    }

    /// The relay's answer to a vote: counted, or said why not; either way
    /// the request takes votes again (if the board allows). No answer: the
    /// relay may have it, so #control is read again to see. An ice mark (a
    /// reply) the same, but it counted at once: a refusal takes it back.
    pub fn control_voted(&mut self, ev: &nostr::Event, label: &str, result: anyhow::Result<()>) {
        let ice = ev.kind.as_u16() == 9;
        if let Err(e) = &result
            && !crate::relay::refused(e)
        {
            let what = if ice { label } else { "your vote" };
            self.say(format!("no answer to {what}, reading #control: {e}"));
            let at = std::time::Instant::now();
            self.control_unsure
                .push((ev.clone(), label.into(), e.to_string(), at));
            return self.actions.push(Action::LoadControl);
        }
        if ice {
            return match result {
                Ok(()) => self.say(label),
                Err(e) => {
                    self.control.forget(ev);
                    self.say(format!("not sent ({label}): {e}"))
                }
            };
        }
        if let Some(target) = ev
            .tags
            .iter()
            .map(|t| t.as_slice())
            .filter(|t| t.first().is_some_and(|n| n == "e"))
            .filter_map(|t| t.get(1))
            .last()
        {
            self.control_sending.remove(target);
        }
        match result {
            Ok(()) => {
                self.control.apply(ev);
                self.say(format!("voted {} {label}", ev.content));
            }
            Err(e) => self.say(format!("vote not sent ({label}): {e}")),
        }
    }

    /// #control was read, from `began` on: what the relay has decides the
    /// votes and ice marks in doubt by then.
    pub fn control_settle(&mut self, evs: &[nostr::Event], began: std::time::Instant) {
        for (ev, label, why, _) in self
            .control_unsure
            .extract_if(.., |v| v.3 <= began)
            .collect::<Vec<_>>()
        {
            let result = if crate::control::has_sent(evs, &ev) {
                Ok(())
            } else {
                Err(crate::relay::Refused(why).into())
            };
            self.control_voted(&ev, &label, result);
        }
    }

    /// A digit on a request: ask before voting that action, or say why not.
    fn ask_vote(&mut self, id: &str, action: usize) {
        let Some(n) = self.control.note(id) else {
            return;
        };
        match self.can_vote(n, action) {
            Ok(()) => {
                self.control_vote_also = self.control.also(n, action).cloned();
                self.control_vote = Some(action);
                self.control_vote_on = Some(id.to_string());
                self.mode = Mode::Vote;
            }
            Err(why) => self.say(format!("can't vote: {why}")),
        }
    }

    fn send_vote(&mut self) {
        self.mode = Mode::Normal;
        let also = self.control_vote_also.take();
        let Some(i) = self.control_vote.take() else {
            return;
        };
        let Some(n) = self
            .control_vote_on
            .take()
            .and_then(|id| self.control.note(&id))
        else {
            return;
        };
        // Asked again: the request may have closed while the box was up, or
        // its 👍 reach something else than the box said.
        if let Err(why) = self.can_vote(n, i) {
            return self.say(format!("can't vote: {why}"));
        }
        if self.control.also(n, i) != also.as_ref() {
            return self.say("no vote sent: what it approves changed, look again");
        }
        let Some(a) = n.actions.get(i) else {
            let ask = n.id.clone();
            return self
                .actions
                .extend(also.map(|also| Action::Approve { ask, also }));
        };
        self.control_sending.insert(n.id.clone());
        self.actions.push(Action::React {
            target: n.id.clone(),
            emoji: a.emoji.clone(),
            label: self.control.vote_label(n, i),
            also,
        });
    }

    /// Open the note's images in the viewer.
    fn control_images(&mut self) {
        let urls: Vec<String> = self
            .control_open_note()
            .map(|n| {
                n.media
                    .iter()
                    .filter(|m| m.mime.starts_with("image/"))
                    .map(|m| m.url.clone())
                    .collect()
            })
            .unwrap_or_default();
        if urls.is_empty() {
            return self.say("no images on this note");
        }
        self.viewer_list = urls;
        self.mode = Mode::Viewer;
        self.show_image(0);
    }

    /// Keys on the Control view. True when the key was its own.
    fn key_control(&mut self, k: KeyEvent) -> bool {
        if self.on_queue() {
            return self.key_queue(k);
        }
        let on_note = self.control_note.is_some();
        let page = self.page.max(1);
        match k.code {
            KeyCode::Char('C') => self.control_view = false,
            // The cockpit is one key from the queue, both ways.
            KeyCode::Char('c') if self.control_note.is_none() && self.control_topic.is_none() => {
                self.control_queue = true
            }
            KeyCode::Char('r') => {
                self.actions.push(Action::LoadControl);
                self.say("reloading #control");
            }
            KeyCode::Char(c @ '1'..='9') if on_note => {
                let Some(id) = self
                    .control_open_note()
                    .filter(|n| n.is_request())
                    .map(|n| n.id.clone())
                else {
                    return false;
                };
                self.ask_vote(&id, c as usize - '1' as usize);
            }
            // On the overview a digit votes the request picked, or the only
            // one; with none open it leaves for the tab, as elsewhere.
            KeyCode::Char(c @ '1'..='9') if self.control_topic.is_none() => {
                let (reqs, _) = self.control_overview();
                let id = match reqs.get(self.control_cursor) {
                    Some(id) => id.clone(),
                    None if reqs.len() == 1 => reqs[0].clone(),
                    None if reqs.is_empty() => return false,
                    None => {
                        self.say("pick a request with j k first");
                        return true;
                    }
                };
                self.ask_vote(&id, c as usize - '1' as usize);
            }
            KeyCode::Char('o') if on_note => self.control_images(),
            KeyCode::Char('j') | KeyCode::Down if on_note => {
                self.control_scroll = (self.control_scroll + 1).min(self.control_max_scroll)
            }
            KeyCode::Char('k') | KeyCode::Up if on_note => {
                self.control_scroll = self.control_scroll.saturating_sub(1)
            }
            KeyCode::Char('d') | KeyCode::PageDown if on_note => {
                self.control_scroll = (self.control_scroll + page).min(self.control_max_scroll)
            }
            KeyCode::Char('u') | KeyCode::PageUp if on_note => {
                self.control_scroll = self.control_scroll.saturating_sub(page)
            }
            KeyCode::Char('g') | KeyCode::Home if on_note => self.control_scroll = 0,
            KeyCode::Char('G') | KeyCode::End if on_note => {
                self.control_scroll = self.control_max_scroll
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.control_cursor =
                    (self.control_cursor + 1).min(self.control_rows().saturating_sub(1))
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.control_cursor = self.control_cursor.saturating_sub(1)
            }
            KeyCode::Char('g') | KeyCode::Home => self.control_cursor = 0,
            KeyCode::Char('G') | KeyCode::End => {
                self.control_cursor = self.control_rows().saturating_sub(1)
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') if !on_note => self.control_open(),
            KeyCode::Char('h') | KeyCode::Left | KeyCode::Esc | KeyCode::Backspace => {
                self.control_back()
            }
            code if acts_on_channel(code) => {}
            _ => return false,
        }
        true
    }

    // ---------- routing ----------

    fn open_routing(&mut self) {
        self.routing_view = true;
        self.control_view = false;
        self.agents_view = false;
        self.checklist_view = false;
        self.routing_sample = None;
        self.routing_why = None;
    }

    /// The decisions the view draws: every channel's we read.
    pub fn routing_decisions(&self) -> Vec<Decision> {
        self.checklists.decisions()
    }

    /// The sampled decision on show, if any.
    pub fn routing_picked(&self, ds: &[Decision]) -> Option<Decision> {
        let n = self.routing_sample?;
        let now = crate::sync::now();
        routing::sample_pick(ds, now, self.routing_window, self.routing_pick, n).cloned()
    }

    fn pick_box(&mut self, n: Pick) {
        self.routing_pick = n;
        // A sample on show follows to the new pick, unless it's empty.
        if self.routing_sample.is_some() {
            self.routing_sample = Some(0);
            if self.routing_picked(&self.routing_decisions()).is_none() {
                self.routing_sample = None;
            }
        }
        self.routing_why = None;
    }

    /// The pick `by` on in drawing order (each card, then its outcome
    /// lines): `wrap` goes round.
    fn step_box(&mut self, by: isize, wrap: bool) {
        let ds = self.routing_decisions();
        let nodes = routing::pipeline(&ds, crate::sync::now(), self.routing_window).picks();
        if nodes.is_empty() {
            return;
        }
        let n = nodes.len() as isize;
        let at = nodes
            .iter()
            .position(|x| *x == self.routing_pick)
            .unwrap_or(0) as isize;
        let to = if wrap {
            (at + by).rem_euclid(n)
        } else {
            (at + by).clamp(0, n - 1)
        };
        self.pick_box(nodes[to as usize]);
    }

    fn sample_box(&mut self) {
        let ds = self.routing_decisions();
        let p = routing::pipeline(&ds, crate::sync::now(), self.routing_window);
        if p.count(self.routing_pick) == 0 {
            let w = self.routing_window.label();
            return self.say(format!(
                "nothing in {} in the last {w}",
                self.routing_pick.label()
            ));
        }
        self.routing_sample = Some(self.routing_sample.map_or(0, |n| n + 1));
        self.routing_why = None;
    }

    fn open_decision_thread(&mut self) {
        let ds = self.routing_decisions();
        match self.routing_picked(&ds).and_then(|d| d.link()) {
            Some(url) => {
                self.routing_view = false;
                self.follow(&url);
            }
            None => self.say("no thread on this decision"),
        }
    }

    /// Open the picked Why step's record: a message in its thread, else
    /// copy the event id.
    fn open_step(&mut self) {
        let ds = self.routing_decisions();
        let Some(d) = self.routing_picked(&ds) else {
            return;
        };
        let steps = routing::why(&d);
        let Some(s) = self
            .routing_why
            .and_then(|i| steps.get(i.min(steps.len() - 1)))
        else {
            return;
        };
        match (&s.link, &s.event) {
            (Some(url), _) => {
                self.routing_view = false;
                self.follow(&url.clone());
            }
            (None, Some(id)) => {
                self.actions.push(Action::Copy(id.clone()));
                self.say(format!("copied {} event id", s.title));
            }
            (None, None) => self.say("no record for this step"),
        }
    }

    /// Keys on the routing view. True when the key was its own.
    fn key_routing(&mut self, k: KeyEvent) -> bool {
        let why = self.routing_why;
        match k.code {
            KeyCode::Char('w') => self.routing_view = false,
            KeyCode::Char('t') => {
                let i = Window::ALL.iter().position(|w| *w == self.routing_window);
                self.routing_window = Window::ALL[(i.unwrap_or(0) + 1) % Window::ALL.len()];
                self.routing_sample = self.routing_sample.map(|_| 0);
                self.routing_why = None;
            }
            KeyCode::Char('j') | KeyCode::Down if why.is_some() => {
                self.routing_why = why.map(|i| i.saturating_add(1))
            }
            KeyCode::Char('k') | KeyCode::Up if why.is_some() => {
                self.routing_why = why.map(|i| i.saturating_sub(1))
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') if why.is_some() => {
                self.open_step()
            }
            KeyCode::Char('j') | KeyCode::Down => self.step_box(1, false),
            KeyCode::Char('k') | KeyCode::Up => self.step_box(-1, false),
            KeyCode::Tab => self.step_box(1, true),
            KeyCode::BackTab => self.step_box(-1, true),
            KeyCode::Char('g') | KeyCode::Home => self.step_box(-99, false),
            KeyCode::Char('G') | KeyCode::End => self.step_box(99, false),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if self.routing_picked(&self.routing_decisions()).is_some() {
                    self.routing_why = Some(0);
                } else {
                    self.routing_sample = None;
                    self.sample_box();
                }
            }
            KeyCode::Char('s') if self.routing_sample.is_some() => self.sample_box(),
            KeyCode::Char('o') if self.routing_sample.is_some() => self.open_decision_thread(),
            KeyCode::Char('h') | KeyCode::Left | KeyCode::Esc | KeyCode::Backspace => {
                if why.is_some() {
                    self.routing_why = None;
                } else if self.routing_sample.is_some() {
                    self.routing_sample = None;
                } else {
                    self.routing_view = false;
                }
            }
            _ => return false,
        }
        true
    }

    // ---------- links ----------

    /// Each link on screen once, at its first piece, in screen order.
    pub fn link_starts(&self) -> Vec<(Rect, String)> {
        let mut seen = HashSet::new();
        self.links
            .iter()
            .filter(|l| seen.insert(l.key.clone()))
            .map(|l| (l.rect, l.url.clone()))
            .collect()
    }

    pub fn here(&self) -> Option<Jump> {
        Some(Jump {
            channel: self.current()?.to_string(),
            selected: self.current().and_then(|c| self.selected.get(c).cloned()),
            thread: self
                .thread
                .as_ref()
                .map(|(_, r)| (r.clone(), self.thread_selected.clone())),
            queue: false,
        })
    }

    pub fn follow(&mut self, url: &str) {
        use crate::links::Target;
        if let Some(text) = url.strip_prefix(crate::links::COPY) {
            self.actions.push(Action::Copy(text.to_string()));
            return;
        }
        match crate::links::target(url) {
            Target::Message {
                channel,
                id,
                thread,
            } => {
                let known = self.store.channels.get(&channel);
                let l = crate::links::land(known, id, thread);
                let jump = Jump {
                    selected: l.selected,
                    thread: l.thread,
                    channel,
                    queue: false,
                };
                let newest = known.and_then(|c| c.timeline.last());
                let here = self.here();
                let same = here.as_ref().is_some_and(|h| {
                    h.channel == jump.channel
                        && match (&h.thread, &jump.thread) {
                            (Some((a, _)), Some((b, _))) => a == b,
                            // Following the bottom is already at the newest.
                            (None, None) => {
                                h.selected == jump.selected
                                    || (h.selected.is_none() && jump.selected.as_ref() == newest)
                            }
                            _ => false,
                        }
                });
                if same {
                    // Already here: just pick the reply, keep the timeline as
                    // is, and show it (a link followed from the routing or
                    // Control view).
                    self.routing_view = false;
                    self.control_view = false;
                    if let Some((_, Some(pick))) = jump.thread {
                        self.thread_selected = Some(pick);
                        self.focus = Pane::Thread;
                    }
                    return;
                }
                if let Some(h) = here {
                    self.jumps.push(h);
                }
                self.goto(jump);
            }
            Target::Desktop => {
                self.actions.push(Action::OpenUrl(url.to_string()));
                self.say("🐝 opening in Buzz Desktop");
            }
            Target::Web => {
                self.actions.push(Action::OpenUrl(url.to_string()));
                self.say(format!("opening {url}"));
            }
        }
    }

    fn back(&mut self) {
        match self.jumps.pop() {
            Some(j) => {
                let queue = j.queue;
                self.goto(j);
                if queue {
                    self.open_control();
                }
            }
            None => self.say("nowhere to go back to"),
        }
    }

    fn goto(&mut self, j: Jump) {
        self.routing_view = false;
        self.control_view = false;
        let left = self.current() != Some(j.channel.as_str());
        let i = match self.tabs.iter().position(|t| *t == j.channel) {
            Some(i) => i,
            None => {
                if let Some(x) = self.extra.take() {
                    self.tabs.retain(|t| *t != x);
                }
                self.extra = Some(j.channel.clone());
                self.tabs.push(j.channel.clone());
                self.tabs.len() - 1
            }
        };
        self.active = i;
        self.drop_extra();
        if left {
            self.open_current();
        }
        match j.selected {
            Some(s) => self.selected.insert(j.channel.clone(), s),
            None => self.selected.remove(&j.channel),
        };
        self.peek = None;
        match j.thread {
            Some((root, pick)) => {
                self.actions.push(Action::OpenThread {
                    channel: j.channel.clone(),
                    root: root.clone(),
                });
                self.mark_thread(&root);
                self.thread = Some((j.channel, root));
                self.thread_selected = pick;
                self.focus = Pane::Thread;
            }
            None => {
                self.thread = None;
                self.thread_selected = None;
                self.focus = Pane::Timeline;
            }
        }
        self.actions.push(Action::SaveState);
    }

    fn key_hint(&mut self, k: KeyEvent) {
        let KeyCode::Char(c) = k.code else {
            self.mode = Mode::Normal;
            return;
        };
        self.hint_typed.push(c);
        let starts = self.link_starts();
        let labels = crate::links::hint_labels(starts.len());
        if let Some(i) = labels.iter().position(|l| *l == self.hint_typed) {
            self.mode = Mode::Normal;
            self.follow(&starts[i].1.clone());
        } else if !labels.iter().any(|l| l.starts_with(&self.hint_typed)) {
            self.mode = Mode::Normal;
        }
    }

    // ---------- selection ----------

    fn timeline_ids(&self) -> Vec<String> {
        self.current()
            .and_then(|c| self.store.channels.get(c))
            .map(|c| c.timeline.clone())
            .unwrap_or_default()
    }

    fn thread_ids(&self) -> Vec<String> {
        let Some((ch, root)) = &self.thread else {
            return vec![];
        };
        let mut ids = vec![root.clone()];
        if let Some(c) = self.store.channels.get(ch) {
            ids.extend(c.replies.get(root).cloned().unwrap_or_default());
        }
        ids
    }

    /// The message the cursor is on in the focused pane.
    pub fn cursor_message(&self) -> Option<String> {
        match self.focus {
            Pane::Thread => self
                .thread_selected
                .clone()
                .or_else(|| self.thread_ids().last().cloned()),
            Pane::Timeline => {
                let c = self.current()?;
                self.selected
                    .get(c)
                    .cloned()
                    .or_else(|| self.timeline_ids().last().cloned())
            }
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        let ids = if self.focus == Pane::Thread {
            self.thread_ids()
        } else {
            self.timeline_ids()
        };
        if ids.is_empty() {
            return;
        }
        // g / G go straight to the first or last message, top or bottom.
        let jump = delta.unsigned_abs() >= JUMP;
        // A message taller than the pane pages through its lines first,
        // like a pager, and only then moves on.
        if let Some((id, bh, h, off)) = self.tall.clone().filter(|_| !jump) {
            if self.cursor_message().as_deref() == Some(id.as_str()) {
                let step = delta.unsigned_abs() * 3;
                let end = bh.saturating_sub(h);
                if delta > 0 && off < end {
                    self.peek = Some((id.clone(), (off + step).min(end)));
                    let last = ids.last() == Some(&id);
                    self.set_cursor(id, last);
                    return;
                }
                if delta < 0 && off > 0 {
                    self.peek = Some((id.clone(), off.saturating_sub(step)));
                    let last = ids.last() == Some(&id);
                    self.set_cursor(id, last);
                    return;
                }
            }
        }
        let cur = self
            .cursor_message()
            .and_then(|m| ids.iter().position(|i| *i == m))
            .unwrap_or(ids.len() - 1);
        let next = (cur as isize + delta).clamp(0, ids.len() as isize - 1) as usize;
        if next == 0 && delta < 0 && self.focus == Pane::Timeline {
            if let Some(c) = self.current().map(str::to_string) {
                self.actions.push(Action::LoadOlder(c));
            }
        }
        // A tall message starts at the end you come in from: its bottom going
        // up, its top going down (even as the newest, which would show its end).
        // g shows the top of the first, G the bottom of the last.
        let bottom = if jump { delta > 0 } else { delta < 0 };
        let off = if bottom { usize::MAX } else { 0 };
        if next == cur && !jump {
            return;
        }
        self.peek = Some((ids[next].clone(), off));
        self.set_cursor(ids[next].clone(), next == ids.len() - 1);
    }

    /// `d` `u` (a screen) and `^d` `^u` (half): page the focused pane by
    /// lines on screen, not by a count of messages (lucian 2026-11-05: they
    /// didn't move like page down and page up).
    fn page_lines(&mut self, lines: usize, down: bool) {
        let lines = lines.max(1);
        let ids = if self.focus == Pane::Thread {
            self.thread_ids()
        } else {
            self.timeline_ids()
        };
        let Some(cur) = self.cursor_message() else {
            return;
        };
        // A message taller than the pane pages through its own lines first.
        if let Some((id, bh, h, off)) = self.tall.clone().filter(|t| t.0 == cur) {
            let end = bh.saturating_sub(h);
            let to = if down {
                (off + lines).min(end)
            } else {
                off.saturating_sub(lines)
            };
            if to != off {
                self.peek = Some((id.clone(), to));
                let last = ids.last() == Some(&id);
                self.set_cursor(id, last);
                return;
            }
        }
        let b = &self.blocks;
        if !b.iter().any(|(id, _)| *id == cur) {
            // Not drawn yet: step by messages, as before.
            let n = self.page.max(1) as isize;
            return self.move_cursor(if down { n } else { -n });
        }
        // Page from the screen's edge, not the cursor's message (judgebot,
        // 2026-11-05: from the newest, `u` moved one message). The pane shows
        // the cursor's message at its top row (or the last screen), so the
        // cursor goes to the message that should head the new screen: for
        // `d` the one cut by the bottom edge, so it shows whole.
        let tops: Vec<usize> = b
            .iter()
            .scan(0, |y, (_, h)| {
                let a = *y;
                *y += h;
                Some(a)
            })
            .collect();
        let at = |line: usize| tops.iter().rposition(|&a| a <= line).unwrap_or(0);
        let first = at(self.view_top);
        let target = if down {
            Some(at(self.view_top + lines).max(first + 1).min(b.len() - 1))
        } else if self.view_top == 0 && first == 0 {
            None
        } else {
            // The first message that starts on the new screen, so it ends at
            // or below the old top: lines may repeat, none are skipped.
            let t = self.view_top.saturating_sub(lines);
            let up = tops.iter().position(|&a| a >= t).unwrap_or(0);
            Some(up.min(first.saturating_sub(1)))
        };
        let pos = |m: &str| ids.iter().position(|x| x == m);
        let Some(c) = pos(&cur) else {
            return;
        };
        // `u` on the oldest drawn message still asks for older ones.
        let delta = match target.and_then(|t| pos(&b[t].0)) {
            Some(z) => z as isize - c as isize,
            None => -(c as isize) - 1,
        };
        if delta != 0 {
            self.move_cursor(delta);
        }
    }

    fn set_cursor(&mut self, id: String, at_end: bool) {
        match self.focus {
            Pane::Thread => self.thread_selected = (!at_end).then_some(id),
            Pane::Timeline => {
                if let Some(c) = self.current().map(str::to_string) {
                    if at_end {
                        self.selected.remove(&c);
                    } else {
                        self.selected.insert(c, id);
                    }
                }
            }
        }
    }

    fn open_thread(&mut self, insert: bool) {
        let Some(ch) = self.current().map(str::to_string) else {
            return;
        };
        let Some(msg) = self.cursor_message() else {
            return;
        };
        // From inside a thread, Enter just keeps the same thread.
        let root = self
            .store
            .channels
            .get(&ch)
            .and_then(|c| c.messages.get(&msg))
            .and_then(|m| m.root.clone())
            .unwrap_or(msg);
        self.actions.push(Action::OpenThread {
            channel: ch.clone(),
            root: root.clone(),
        });
        self.mark_thread(&root);
        self.thread = Some((ch, root));
        self.thread_selected = None;
        self.focus = Pane::Thread;
        if insert {
            self.enter_insert();
        }
    }

    fn close_thread(&mut self) {
        // What arrived while it was open is seen too.
        if let Some((_, root)) = self.thread.clone() {
            self.mark_thread(&root);
        }
        self.thread = None;
        self.thread_selected = None;
        self.focus = Pane::Timeline;
    }

    fn thumbs_up(&mut self) {
        let Some(target) = self.cursor_message() else {
            return;
        };
        self.actions.push(Action::ThumbsUp { target });
    }

    fn send(&mut self) {
        if self.draft_ref().is_empty() {
            return;
        }
        let (channel, root, parent) = match (&self.thread, self.focus) {
            (Some((c, r)), Pane::Thread) => (c.clone(), Some(r.clone()), Some(r.clone())),
            _ => match self.current() {
                Some(c) => (c.to_string(), None, None),
                None => return,
            },
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        if let Some(bot) = self
            .draft_ref()
            .mention_pubkeys()
            .into_iter()
            .find(|pk| self.is_agent(pk))
        {
            self.last_bot.insert(channel.clone(), (bot, now));
            self.actions.push(Action::SaveState);
        }
        self.prefill = None;
        self.actions.push(Action::Send {
            channel,
            root,
            parent,
        });
        // Sending is the end of typing: back to normal mode, like Esc.
        self.mode = Mode::Normal;
    }

    // ---------- mentions ----------

    fn is_agent(&self, pk: &str) -> bool {
        self.store.profiles.get(pk).is_some_and(|p| p.is_agent)
    }

    /// The bot my latest message in this channel tagged: from loaded
    /// history (so sends from Desktop count too) or what we saved, whichever
    /// is newer.
    pub fn last_bot_in(&self, channel: &str) -> Option<String> {
        let seen = self.store.channels.get(channel).and_then(|c| {
            c.messages
                .values()
                .filter(|m| m.author == self.store.me && !m.deleted)
                .filter_map(|m| {
                    let bot = m.mentions.iter().find(|pk| self.is_agent(pk))?;
                    Some((bot.clone(), m.created_at))
                })
                .max_by_key(|(_, at)| *at)
        });
        let saved = self.last_bot.get(channel).cloned();
        [seen, saved]
            .into_iter()
            .flatten()
            .max_by_key(|(_, at)| *at)
            .map(|(pk, _)| pk)
    }

    /// Insert mode. A blank draft starts with `@bot ` for the bot last
    /// tagged here, as if it had been typed and Tab-completed.
    fn enter_insert(&mut self) {
        self.mode = Mode::Insert;
        let d = self.draft_ref();
        if !d.text.is_empty() || !d.attachments.is_empty() {
            return;
        }
        let Some((channel, _)) = self.draft_target() else {
            return;
        };
        let Some(pk) = self.last_bot_in(&channel) else {
            return;
        };
        let Some(name) = self
            .store
            .profiles
            .get(&pk)
            .map(|p| p.name.clone())
            .filter(|n| !n.is_empty())
        else {
            return;
        };
        self.draft_mut().complete_mention(0, &name, &pk);
        self.prefill = Some(self.draft_ref().text.clone());
    }

    /// Candidates for the `@query` being typed: the thread's and channel's
    /// people first, then our agents (mentioning one who isn't here adds
    /// them on send). Names already mentioned in the draft are left out.
    pub fn mention_candidates(&self) -> Vec<(String, String)> {
        let Some((_, q)) = self.draft_ref().mention_query() else {
            return vec![];
        };
        let q = q.to_lowercase();
        let (ch, root) = match (&self.thread, self.focus) {
            (Some((c, r)), Pane::Thread) => (Some(c.as_str()), Some(r.as_str())),
            _ => (self.current(), None),
        };
        let Some(ch) = ch else {
            return vec![];
        };
        let mut skip = self.archived.clone();
        skip.extend(self.draft_ref().mention_pubkeys());
        let mut out: Vec<(String, String)> =
            mention::candidates(&self.store, &self.agents, ch, root, &skip)
                .into_iter()
                .map(|(pk, n)| (n, pk))
                .filter(|(n, _)| n.to_lowercase().contains(&q))
                .collect();
        // Stable: within prefix matches, the order above holds.
        out.sort_by_key(|(n, _)| !n.to_lowercase().starts_with(&q));
        out.truncate(6);
        out
    }

    fn accept_mention(&mut self) -> bool {
        let cands = self.mention_candidates();
        let Some((name, pk)) = cands
            .get(self.mention_pick.min(cands.len().saturating_sub(1)))
            .cloned()
        else {
            return false;
        };
        let Some((at, _)) = self.draft_ref().mention_query() else {
            return false;
        };
        self.draft_mut().complete_mention(at, &name, &pk);
        self.mention_pick = 0;
        true
    }

    // ---------- Q ----------

    /// The channel a Q can add: none while the routing view is shown,
    /// since the tab under it is hidden.
    pub fn quick_here(&self) -> Option<&str> {
        if self.routing_view {
            None
        } else {
            self.current()
        }
    }

    /// `Q` / `^q`: open the Q box; pressed again while it's open, the
    /// current channel goes along (or comes off again).
    fn quick(&mut self) {
        let name = &self.loop_.quick_channel;
        if self.mode == Mode::Quick {
            match crate::quick::can_add(&self.store, name, self.quick_here()) {
                Ok(()) => self.quick_include = !self.quick_include,
                Err(e) => self.say(e),
            }
            return;
        }
        if let Some(msg) = crate::quick::unavailable(&self.store, name, self.channels_loaded) {
            return self.say(msg);
        }
        let Some(q) = crate::quick::find_channel(&self.store, name) else {
            return;
        };
        let members = q.members.clone();
        self.actions.push(Action::WantProfiles(members));
        self.quick_include = false;
        self.mode = Mode::Quick;
    }

    fn key_quick(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        let d = &mut self.quick_draft;
        match k.code {
            // The text stays for next time.
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Enter if alt => d.insert("\n"),
            KeyCode::Char('j') if ctrl => d.insert("\n"),
            KeyCode::Enter => self.send_quick(),
            KeyCode::Char('w') if ctrl => d.delete_word(),
            KeyCode::Char('u') if ctrl => d.clear(),
            KeyCode::Char('a') if ctrl => d.home(),
            KeyCode::Char('e') if ctrl => d.end(),
            KeyCode::Char(c) if !ctrl => d.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Tab => d.insert(&" ".repeat(crate::draft::TAB)),
            KeyCode::Backspace => d.backspace(),
            KeyCode::Delete => d.delete(),
            KeyCode::Left => d.left(),
            KeyCode::Right => d.right(),
            KeyCode::Home => d.home(),
            KeyCode::End => d.end(),
            KeyCode::Up => {
                d.vertical(false);
            }
            KeyCode::Down => {
                d.vertical(true);
            }
            _ => {}
        }
    }

    /// The Q as it will be sent, or why it can't be: (#quick id, agent
    /// pubkey, content).
    pub fn quick_message(&self) -> Result<(String, String, String), String> {
        let here = if self.quick_include {
            let here = self.quick_here().ok_or("no channel open to add")?;
            let root = self
                .thread
                .as_ref()
                .filter(|t| t.0 == here)
                .map(|t| t.1.as_str());
            Some((here, root))
        } else {
            None
        };
        let l = &self.loop_;
        let a = crate::quick::ask(
            &self.store,
            &l.quick_channel,
            &l.quick_agent,
            &self.quick_draft.text,
            here,
        )?;
        Ok((a.channel, a.agent, a.content))
    }

    fn send_quick(&mut self) {
        match self.quick_message() {
            Ok((channel, agent, content)) => {
                let text = std::mem::take(&mut self.quick_draft).text;
                self.actions.push(Action::SendQuick {
                    channel,
                    content,
                    agent,
                    text,
                });
                self.quick_include = false;
                self.mode = Mode::Normal;
            }
            Err(e) => self.say(e),
        }
    }

    // ---------- input ----------

    pub fn on_term(&mut self, ev: TermEvent) {
        match ev {
            TermEvent::Key(k) if k.kind != crossterm::event::KeyEventKind::Release => {
                self.on_key(k)
            }
            TermEvent::Mouse(m) => self.on_mouse(m),
            TermEvent::Paste(s) => self.on_paste(s),
            _ => {}
        }
    }

    fn on_paste(&mut self, s: String) {
        // A secret is sealed byte for byte: no line-ending clean-up.
        if self.mode == Mode::Pq {
            return self.pq_paste(&s);
        }
        let text = s.replace("\r\n", "\n").replace('\r', "\n");
        // The Q box takes text only, a dropped path included.
        if self.mode == Mode::Quick {
            self.quick_draft.insert(&text);
            return;
        }
        // The ice prompt is one line.
        if self.mode == Mode::Ice {
            return self.ice_draft.insert(&text.replace('\n', " "));
        }
        // Nor does the Control view: a paste there would land in the
        // channel hidden under it (or swap the vote box for Insert).
        if self.control_view {
            return self.say("nothing to paste into on the Control view");
        }
        // Nor does the routing view.
        if self.routing_view {
            return;
        }
        let paths = crate::clip::dropped_paths(&s);
        if let Some(p) = paths.first() {
            self.say(format!("reading {}…", p.display()));
            self.actions.push(Action::ReadAttachment(Some(p.clone())));
            return;
        }
        if self.mode != Mode::Insert {
            self.mode = Mode::Insert;
        }
        self.draft_mut().insert(&text);
    }

    fn paste_clipboard(&mut self) {
        self.actions.push(Action::ReadAttachment(None));
    }

    /// A file or clipboard image has been read: ask before uploading it.
    pub fn attach(&mut self, p: Pending) {
        // Don't pull the rug from under a popup or the confirm box.
        if !matches!(self.mode, Mode::Normal | Mode::Insert) {
            self.say(format!("{} is ready; drop or paste it again", p.name));
            return;
        }
        self.pending = Some(p);
        self.mode = Mode::Confirm;
        self.actions.push(Action::PreviewPending);
    }

    fn on_key(&mut self, mut k: KeyEvent) {
        // With all keys reported as escape codes (kitty, WezTerm, Ghostty),
        // Caps Lock comes as a state bit on the lowercase key.
        if k.state.contains(KeyEventState::CAPS_LOCK)
            && !k
                .modifiers
                .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            if let KeyCode::Char(c) = k.code {
                k.code = KeyCode::Char(c.to_uppercase().next().unwrap_or(c));
            }
        }
        // Any key drops a drag's highlight; Esc in normal mode does only that.
        if self.sel.take().is_some() && k.code == KeyCode::Esc && self.mode == Mode::Normal {
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            // In the Q box: clear it, then close it; never quit from there.
            if self.mode == Mode::Quick {
                if self.quick_draft.is_empty() {
                    self.mode = Mode::Normal;
                } else {
                    self.quick_draft.clear();
                }
                return;
            }
            if self.mode == Mode::Pq {
                return self.pq_close();
            }
            if self.mode == Mode::Ice {
                return self.key_ice(KeyEvent::from(KeyCode::Esc));
            }
            if self.mode == Mode::Insert && !self.draft_ref().is_empty() {
                self.draft_mut().clear();
                self.mode = Mode::Normal;
            } else {
                self.actions.push(Action::Quit);
            }
            return;
        }
        if ctrl && k.code == KeyCode::Char('v') && self.routing_view && self.mode == Mode::Normal {
            return;
        }
        if ctrl && k.code == KeyCode::Char('v') && matches!(self.mode, Mode::Normal | Mode::Insert)
        {
            self.paste_clipboard();
            return;
        }
        if ctrl
            && k.code == KeyCode::Char('q')
            && matches!(self.mode, Mode::Normal | Mode::Insert | Mode::Quick)
        {
            self.quick();
            return;
        }
        match self.mode {
            Mode::Quick => self.key_quick(k),
            Mode::Pq => self.key_pq(k),
            Mode::Ice => self.key_ice(k),
            Mode::Insert => self.key_insert(k),
            Mode::Normal => self.key_normal(k),
            Mode::Sections => self.key_sections(k),
            Mode::Order => self.key_order(k),
            Mode::Confirm => match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.mode = Mode::Insert;
                    self.actions.push(Action::Upload);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                    self.pending = None;
                    self.mode = Mode::Normal;
                    self.say("not uploaded");
                }
                _ => {}
            },
            Mode::Viewer => match k.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('o') | KeyCode::Enter => {
                    self.viewer = None;
                    self.mode = Mode::Normal;
                }
                KeyCode::Left | KeyCode::Char('h') | KeyCode::Char('k') | KeyCode::Up => {
                    self.step_viewer(-1)
                }
                KeyCode::Char('O') => self.open_in_os(),
                KeyCode::Right | KeyCode::Char('l') | KeyCode::Char('j') | KeyCode::Down => {
                    self.step_viewer(1)
                }
                _ => {}
            },
            Mode::Hint => self.key_hint(k),
            Mode::Reset => match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => self.reset_agent(),
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                    self.reset_ask = None;
                    self.mode = Mode::Normal;
                    self.say("not reset");
                }
                _ => {}
            },
            Mode::Vote => match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => self.send_vote(),
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                    self.control_vote = None;
                    self.control_vote_on = None;
                    self.control_vote_also = None;
                    self.mode = Mode::Normal;
                    self.say("no vote sent");
                }
                _ => {}
            },
            Mode::Subscription => self.key_subscription(k),
            Mode::Switch => self.key_chanmode(k),
            Mode::Archive => match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => self.archive(),
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                    self.archive_ask = None;
                    self.mode = Mode::Order;
                    self.say("not archived");
                }
                _ => {}
            },
            Mode::Help => {
                if matches!(
                    k.code,
                    KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q')
                ) {
                    self.mode = Mode::Normal;
                }
            }
        }
    }

    fn key_insert(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        let cands = self.mention_candidates();
        match k.code {
            KeyCode::Esc => {
                if self.prefill.take().as_deref() == Some(self.draft_ref().text.as_str()) {
                    self.draft_mut().clear();
                }
                self.mode = Mode::Normal;
            }
            KeyCode::Tab if !cands.is_empty() => {
                self.accept_mention();
            }
            KeyCode::Tab => self.draft_mut().insert(&" ".repeat(crate::draft::TAB)),
            KeyCode::Up if !cands.is_empty() => {
                self.mention_pick = self.mention_pick.saturating_sub(1)
            }
            KeyCode::Down if !cands.is_empty() => {
                self.mention_pick = (self.mention_pick + 1).min(cands.len() - 1)
            }
            KeyCode::Enter if alt => self.draft_mut().insert("\n"),
            KeyCode::Char('j') if ctrl => self.draft_mut().insert("\n"),
            KeyCode::Enter
                if !cands.is_empty()
                    && self
                        .draft_ref()
                        .mention_query()
                        .is_some_and(|(_, q)| !q.is_empty()) =>
            {
                self.accept_mention();
            }
            KeyCode::Enter if self.draft_ref().in_code_fence() => self.draft_mut().insert("\n"),
            KeyCode::Enter => self.send(),
            KeyCode::Char('w') if ctrl => self.draft_mut().delete_word(),
            KeyCode::Char('u') if ctrl => {
                let d = self.draft_mut();
                d.text.clear();
                d.cursor = 0;
            }
            KeyCode::Char('a') if ctrl => self.draft_mut().home(),
            KeyCode::Char('e') if ctrl => self.draft_mut().end(),
            KeyCode::Char(c) if !ctrl => {
                self.draft_mut().insert(c.encode_utf8(&mut [0; 4]));
                self.mention_pick = 0;
                self.typing();
            }
            KeyCode::Backspace => {
                self.draft_mut().backspace();
                self.typing();
            }
            KeyCode::Delete => self.draft_mut().delete(),
            KeyCode::Left => self.draft_mut().left(),
            KeyCode::Right => self.draft_mut().right(),
            KeyCode::Home => self.draft_mut().home(),
            KeyCode::End => self.draft_mut().end(),
            KeyCode::Up => {
                self.draft_mut().vertical(false);
            }
            KeyCode::Down => {
                self.draft_mut().vertical(true);
            }
            _ => {}
        }
    }

    fn key_normal(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if self.control_view {
            if !ctrl && self.key_control(k) {
                return;
            }
            // As on the routing view: only keys that leave it, or open
            // another view, reach the channel hidden under it.
            let leaves = match k.code {
                KeyCode::Char(c) if !ctrl => {
                    matches!(
                        c,
                        'q' | 'Q' | '1'..='9' | '!' | 'L' | 'H' | 'c' | 'a' | 'w' | '?' | 'f'
                    )
                }
                KeyCode::Tab | KeyCode::BackTab => true,
                _ => false,
            };
            if !leaves {
                return;
            }
        }
        if self.routing_view {
            if !ctrl && self.key_routing(k) {
                return;
            }
            // One gate for the channel hidden under the view: past the view's
            // own keys, only those that leave it or open another view get
            // through (^c and ^q are handled before this).
            let leaves = match k.code {
                KeyCode::Char('o') => ctrl,
                KeyCode::Char(c) if !ctrl => {
                    matches!(c, 'q' | '1'..='9' | '!' | 'L' | 'H' | 'c' | 'a' | '?' | 'f')
                }
                _ => false,
            };
            if !leaves {
                return;
            }
        }
        let n = self.tabs.len();
        match k.code {
            KeyCode::Char(c @ '1'..='9') => self.switch_tab(c as usize - '1' as usize),
            KeyCode::Char('!') => self.next_flagged(),
            // H and L go round the tabs.
            KeyCode::Char('L') | KeyCode::Tab if n > 0 => self.switch_tab((self.active + 1) % n),
            KeyCode::Char('H') | KeyCode::BackTab if n > 0 => {
                self.switch_tab((self.active + n - 1) % n)
            }
            // The checklist pages its own list (lucian 2026-11-05), never the
            // timeline under it.
            KeyCode::Char('d') | KeyCode::Char('u') | KeyCode::PageDown | KeyCode::PageUp
                if self.checklist_view =>
            {
                let rows = self.checklist_rows.max(1);
                let step = if ctrl { (rows / 2).max(1) } else { rows };
                self.checklist_cursor = match k.code {
                    KeyCode::Char('d') | KeyCode::PageDown => {
                        self.checklist_cursor.saturating_add(step)
                    }
                    _ => self.checklist_cursor.saturating_sub(step),
                };
            }
            KeyCode::Char('d') if ctrl => self.page_lines(self.pane_h / 2, true),
            KeyCode::Char('u') if ctrl => self.page_lines(self.pane_h / 2, false),
            KeyCode::Char('j') | KeyCode::Down if self.agents_view => self.agents_cursor += 1,
            KeyCode::Char('k') | KeyCode::Up if self.agents_view => {
                self.agents_cursor = self.agents_cursor.saturating_sub(1)
            }
            KeyCode::Char('r') if self.agents_view => self.ask_reset(),
            KeyCode::Char('j') | KeyCode::Down if self.checklist_view => {
                self.checklist_cursor = self.checklist_cursor.saturating_add(1)
            }
            // Thread and paging keys would act on the timeline under the
            // pane, out of sight.
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') | KeyCode::Char('r')
                if self.checklist_view => {}
            KeyCode::Char('k') | KeyCode::Up if self.checklist_view => {
                self.checklist_cursor = self.checklist_cursor.saturating_sub(1)
            }
            KeyCode::Char('g') | KeyCode::Home if self.checklist_view => self.checklist_cursor = 0,
            KeyCode::Char('G') | KeyCode::End if self.checklist_view => {
                self.checklist_cursor = usize::MAX
            }
            KeyCode::Char('h') | KeyCode::Left | KeyCode::Esc | KeyCode::Char('c')
                if self.checklist_view =>
            {
                self.checklist_view = false;
            }
            KeyCode::Char('c') => {
                self.routing_view = false;
                self.control_view = false;
                self.checklist_view = true;
                self.agents_view = false;
                self.checklist_cursor = 0;
            }
            KeyCode::Char('q') | KeyCode::Char('Q') => self.quick(),
            KeyCode::Char('w') => self.open_routing(),
            KeyCode::Char('C') => self.open_control(),
            KeyCode::Char('B') => self.open_subscription(),
            KeyCode::Char('M') => self.open_chanmode(),
            KeyCode::Char('j') | KeyCode::Down => self.move_cursor(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_cursor(-1),
            KeyCode::Char('d') | KeyCode::PageDown => self.page_lines(self.pane_h, true),
            KeyCode::Char('u') | KeyCode::PageUp => self.page_lines(self.pane_h, false),
            KeyCode::Char('g') | KeyCode::Home => self.move_cursor(-(JUMP as isize)),
            KeyCode::Char('G') | KeyCode::End => self.move_cursor(JUMP as isize),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if self.focus == Pane::Timeline {
                    self.open_thread(false);
                }
            }
            KeyCode::Char('r') => self.open_thread(true),
            KeyCode::Char('h') | KeyCode::Left | KeyCode::Esc if self.agents_view => {
                self.agents_view = false;
            }
            KeyCode::Char('h') | KeyCode::Left | KeyCode::Esc => {
                if self.thread.is_some() {
                    self.close_thread();
                }
            }
            KeyCode::Char('i') => self.enter_insert(),
            KeyCode::Char('a') => {
                self.routing_view = false;
                self.control_view = false;
                self.agents_view = !self.agents_view;
                self.checklist_view = false;
            }
            KeyCode::Char('+') => self.thumbs_up(),
            KeyCode::Char('P') => self.pq_ask(),
            KeyCode::Char('p') => self.pq_act(),
            KeyCode::Char('s') => {
                self.picker_marks = self.chosen.iter().cloned().collect();
                self.picker_touched = false;
                self.picker_cursor = self
                    .sections
                    .iter()
                    .position(|s| self.chosen.contains(&s.id))
                    .unwrap_or(0);
                self.mode = Mode::Sections;
            }
            KeyCode::Char('R') => self.actions.push(Action::ReloadSections),
            KeyCode::Char('<') | KeyCode::Char('>') => {
                if let Some(c) = self.current().map(str::to_string) {
                    self.shift_tab(&c, if k.code == KeyCode::Char('<') { -1 } else { 1 });
                }
            }
            KeyCode::Char('T') => {
                self.order_cursor = self.active;
                self.mode = Mode::Order;
            }
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('o') if ctrl => self.back(),
            KeyCode::Backspace => self.back(),
            KeyCode::Char('f') => {
                if self.links.is_empty() {
                    self.say("no links or code on screen");
                } else {
                    self.hint_typed.clear();
                    self.mode = Mode::Hint;
                }
            }
            KeyCode::Char('o') => self.open_viewer(),
            KeyCode::Char('O') => self.open_in_os(),
            KeyCode::Char('n') => self.bell(),
            KeyCode::Char('[') => self.nudge_width(-4),
            KeyCode::Char(']') => self.nudge_width(4),
            _ => {}
        }
    }

    /// Every image in the focused pane, oldest first, and where the
    /// cursor's message is in that list (its image, or the nearest above).
    fn pane_images(&self) -> (Vec<String>, Option<usize>) {
        let Some(id) = self.cursor_message() else {
            return (vec![], None);
        };
        let ids = if self.focus == Pane::Thread {
            self.thread_ids()
        } else {
            self.timeline_ids()
        };
        let mut list = vec![];
        let mut start = None;
        for mid in &ids {
            let Some((_, m)) = self.store.find_message(mid) else {
                continue;
            };
            let first = list.len();
            list.extend(
                m.media
                    .iter()
                    .filter(|x| x.mime.starts_with("image/"))
                    .map(|x| x.url.clone()),
            );
            if *mid == id {
                start = if list.len() > first {
                    Some(first)
                } else {
                    list.len().checked_sub(1)
                };
            }
        }
        (list, start)
    }

    /// Full-screen image viewer. Opens on the selected message's image (or
    /// the nearest one above it) and pages through every image in the pane.
    fn open_viewer(&mut self) {
        match self.pane_images() {
            (list, Some(i)) => {
                self.viewer_list = list;
                self.mode = Mode::Viewer;
                // The one on screen and its neighbours queue first, then the
                // rest, so paging never waits.
                self.show_image(i);
                for u in self.viewer_list.clone() {
                    self.actions.push(Action::LoadImage(u));
                }
            }
            _ => self.say("no images here"),
        }
    }

    /// `O`: in a thread, every image in it, in one Preview window. In the
    /// channel, the image on screen in the viewer, or the selected
    /// message's images.
    fn open_in_os(&mut self) {
        let mut current = 0;
        let images = |m: &crate::model::Message| -> Vec<String> {
            m.media
                .iter()
                .filter(|x| x.mime.starts_with("image/"))
                .map(|x| x.url.clone())
                .collect()
        };
        let urls = if self.focus == Pane::Thread {
            // One message's images: the message whose image is in the viewer,
            // else the selected message. Opened on the one in the viewer.
            let ids = self.thread_ids();
            let id = self
                .viewer
                .as_ref()
                .and_then(|v| {
                    ids.iter().find(|mid| {
                        self.store
                            .find_message(mid)
                            .is_some_and(|(_, m)| m.media.iter().any(|x| &x.url == v))
                    })
                })
                .cloned()
                .or_else(|| self.cursor_message());
            let list = id
                .and_then(|id| self.store.find_message(&id))
                .map(|(_, m)| images(m))
                .unwrap_or_default();
            current = self
                .viewer
                .as_ref()
                .and_then(|v| list.iter().position(|u| u == v))
                .unwrap_or(0);
            list
        } else if let Some(u) = self.viewer.clone() {
            vec![u]
        } else {
            self.cursor_message()
                .and_then(|id| self.store.find_message(&id))
                .map(|(_, m)| images(m))
                .unwrap_or_default()
        };
        if urls.is_empty() {
            self.say("no images here");
        } else {
            self.actions.push(Action::OpenImages { urls, current });
        }
    }

    fn show_image(&mut self, i: usize) {
        let Some(u) = self.viewer_list.get(i).cloned() else {
            return;
        };
        // Fetch the neighbours too, so paging is instant.
        for j in [Some(i), i.checked_sub(1), Some(i + 1)]
            .into_iter()
            .flatten()
        {
            if let Some(n) = self.viewer_list.get(j) {
                self.actions.push(Action::LoadImage(n.clone()));
            }
        }
        self.viewer = Some(u);
    }

    fn step_viewer(&mut self, delta: isize) {
        let n = self.viewer_list.len();
        let at = self
            .viewer
            .as_ref()
            .and_then(|u| self.viewer_list.iter().position(|x| x == u))
            .unwrap_or(0);
        let next = (at as isize + delta).clamp(0, n.saturating_sub(1) as isize) as usize;
        if next != at {
            self.show_image(next);
        }
    }

    /// `B` in a channel: the subscription picker, on what it uses now.
    fn open_subscription(&mut self) {
        if self.current().is_none() {
            return self.say("open a channel first");
        }
        self.sub_tab = SubTab::Channel;
        self.sub_confirm = false;
        self.sub_cursor = self.sub_row_of();
        self.sub_expect = self.sub_row_id(self.sub_cursor);
        self.mode = Mode::Subscription;
    }

    /// The picker's rows after the first: the people the box offers, then
    /// anyone picked now (this channel or the default) whom it doesn't, so
    /// the cursor can sit on the current pick and ⏎ keeps it.
    pub fn sub_people(&self) -> Vec<subscription::Person> {
        let mut out = self.subscriptions.people().to_vec();
        let m = self.subscriptions.map();
        let here = self
            .current()
            .and_then(|c| m.and_then(|m| m.channels.get(c).cloned()));
        let default = m.and_then(|m| m.default.clone());
        for id in [here, default].into_iter().flatten() {
            if !out.iter().any(|p| p.id == id) {
                out.push(subscription::Person {
                    label: format!("{id} (not offered)"),
                    id,
                });
            }
        }
        out
    }

    /// The picker's rows in its current tab, by what each stands for:
    /// None first (follow the default, or the owner), then the models or
    /// the people.
    pub fn sub_values(&self) -> Vec<Option<String>> {
        let rest: Vec<String> = match self.sub_tab {
            SubTab::Model => subscription::MODELS
                .iter()
                .map(|m| m.0.to_string())
                .collect(),
            SubTab::Channel | SubTab::Default => {
                self.sub_people().into_iter().map(|p| p.id).collect()
            }
        };
        std::iter::once(None)
            .chain(rest.into_iter().map(Some))
            .collect()
    }

    /// What's set now in the picker's current tab, for this channel.
    pub fn sub_now(&self) -> Option<String> {
        let channel = self.current()?;
        let m = self.subscriptions.map();
        match self.sub_tab {
            SubTab::Model => self.subscriptions.model_for(channel).map(str::to_string),
            SubTab::Default => m.and_then(|m| m.default.clone()),
            SubTab::Channel => m.and_then(|m| m.channels.get(channel).cloned()),
        }
    }

    /// What a picker row stands for: Some(None) follow the default (or the
    /// owner), Some(Some(id)) a person or model, None past the end.
    pub fn sub_row_id(&self, row: usize) -> Option<Option<String>> {
        self.sub_values().get(row).cloned()
    }

    /// How many rows the picker's current tab has.
    fn sub_rows(&self) -> usize {
        self.sub_values().len()
    }

    /// The row for what's set now, in the picker's current tab.
    fn sub_row_of(&self) -> usize {
        let now = self.sub_now();
        self.sub_values()
            .iter()
            .position(|v| *v == now)
            .unwrap_or(0)
    }

    fn key_subscription(&mut self, k: KeyEvent) {
        let n = self.sub_rows();
        // Any key but ⏎ takes back a pending "⏎ again".
        if k.code != KeyCode::Enter {
            self.sub_confirm = false;
        }
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('B') => self.mode = Mode::Normal,
            KeyCode::Char('j') | KeyCode::Down => {
                self.sub_cursor = (self.sub_cursor + 1).min(n - 1)
            }
            KeyCode::Char('k') | KeyCode::Up => self.sub_cursor = self.sub_cursor.saturating_sub(1),
            KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Char('h')
            | KeyCode::Char('l')
            | KeyCode::Left
            | KeyCode::Right => {
                let back = matches!(
                    k.code,
                    KeyCode::BackTab | KeyCode::Char('h') | KeyCode::Left
                );
                self.sub_tab = self.sub_tab.step(back);
                if self.current().is_some() {
                    self.sub_cursor = self.sub_row_of();
                }
            }
            KeyCode::Enter => return self.choose_subscription(),
            _ => return,
        }
        self.sub_expect = self.sub_row_id(self.sub_cursor);
    }

    /// ⏎ in the picker: the new map, signed and published by sync. Only an
    /// operator's record counts, so anyone else is told rather than sent.
    fn choose_subscription(&mut self) {
        let Some(channel) = self.current().map(str::to_string) else {
            self.mode = Mode::Normal;
            return;
        };
        if !self.subscriptions.is_operator(&self.store.me) {
            self.mode = Mode::Normal;
            return self
                .say("only an operator's pick counts (subscription_operators); nothing sent");
        }
        // The rows can move under the cursor (a newer map, a new people
        // list): send only what was under it, never a neighbour or "clear".
        let row = self.sub_row_id(self.sub_cursor);
        let Some(person) = row.clone().filter(|_| row == self.sub_expect) else {
            self.sub_cursor = self.sub_cursor.min(self.sub_rows() - 1);
            self.sub_expect = self.sub_row_id(self.sub_cursor);
            self.sub_confirm = false;
            return self.say("the list changed; pick again");
        };
        // No relay map yet: this record replaces the dashboard's whole map
        // at the next reconcile. Asked once more, never sent on one ⏎.
        if self.subscriptions.map().is_none() && !self.sub_confirm {
            self.sub_confirm = true;
            return self.say(
                "the first pick replaces the dashboard's whole map (every dashboard pick goes); ⏎ again to publish",
            );
        }
        self.sub_confirm = false;
        let who = person.as_deref().map(|p| self.subscriptions.label(p));
        let name = self
            .store
            .channels
            .get(&channel)
            .map_or_else(|| channel.chars().take(8).collect(), |c| c.name.clone());
        let (edit, label) = match self.sub_tab {
            SubTab::Model => (
                subscription::Edit::Model(channel.clone(), person.clone()),
                format!(
                    "#{name} model: {}",
                    person
                        .as_deref()
                        .and_then(subscription::model_label)
                        .unwrap_or("each agent's default")
                ),
            ),
            SubTab::Default => (
                subscription::Edit::Default(person.clone()),
                format!(
                    "default subscription: {}",
                    who.unwrap_or_else(|| "each agent's owner".into())
                ),
            ),
            SubTab::Channel => (
                subscription::Edit::Channel(channel.clone(), person.clone()),
                format!(
                    "#{name} subscription: {}",
                    who.unwrap_or_else(|| "the default".into())
                ),
            ),
        };
        self.mode = Mode::Normal;
        // Whether it changes anything is decided against the relay's newest
        // map at publish time (sync), not this possibly stale copy.
        self.actions.push(Action::SetSubscription { edit, label });
    }

    /// `B`, after the relay's newest map came back: fold it, apply the edit;
    /// the map to sign, or None when it changes nothing (said so).
    pub fn subscription_fetched(
        &mut self,
        result: anyhow::Result<Vec<nostr::Event>>,
        edit: &subscription::Edit,
        label: &str,
    ) -> Option<subscription::Map> {
        let evs = match result {
            Ok(evs) => evs,
            Err(e) => {
                self.say(format!(
                    "subscription not set: couldn't read the current map ({e}); nothing sent"
                ));
                return None;
            }
        };
        for ev in &evs {
            self.subscriptions.apply(ev);
        }
        let map = self.subscriptions.edited(edit);
        if let Err(why) = subscription::check_version(&map) {
            self.say(format!("subscription not set: {why}; nothing sent"));
            return None;
        }
        if self.subscriptions.map() == Some(&map) {
            self.say(format!("{label} (already)"));
            return None;
        }
        Some(map)
    }

    /// `B`, the relay's answer to our record.
    pub fn subscription_set(&mut self, id: &str, label: &str, result: anyhow::Result<()>) {
        match result {
            Ok(()) => {
                self.subscriptions.ack(id);
                self.say(format!(
                    "{label}: takes effect at each session's next start"
                ))
            }
            Err(e) => {
                // Refused, or dropped as older than the relay's newest: the
                // record shown goes, and B again builds on what is stored.
                self.subscriptions.retract(id);
                self.say(format!("subscription not set: {e}; pick again"))
            }
        }
    }

    /// `M`'s records came back: what the relay stored is shown; a failure
    /// says so, and what it didn't store never was.
    pub fn mode_set(&mut self, stored: &[nostr::Event], label: &str, result: anyhow::Result<()>) {
        let owner = self.checklists.trust.owner.clone();
        for ev in stored {
            // The go shows in the timeline as a sent message does.
            self.store.apply(ev);
            self.modes.apply(ev, &owner);
            self.checklists.apply(ev);
        }
        match result {
            Ok(()) => self.say(label),
            Err(e) => self.say(format!("mode not set: {e}; M to pick again")),
        }
    }

    fn key_sections(&mut self, k: KeyEvent) {
        let n = self.sections.len();
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            KeyCode::Char('j') | KeyCode::Down if n > 0 => {
                self.picker_cursor = (self.picker_cursor + 1).min(n - 1)
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.picker_cursor = self.picker_cursor.saturating_sub(1)
            }
            KeyCode::Char(' ') | KeyCode::Char('x') => self.toggle_section(self.picker_cursor),
            KeyCode::Enter => self.apply_sections(),
            KeyCode::Char('m') => self.move_here(),
            KeyCode::Char('R') => self.actions.push(Action::ReloadSections),
            _ => {}
        }
    }

    fn key_order(&mut self, k: KeyEvent) {
        let n = self.tabs.len();
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('T') => self.mode = Mode::Normal,
            KeyCode::Char('j') | KeyCode::Down if n > 0 => {
                self.order_cursor = (self.order_cursor + 1).min(n - 1)
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.order_cursor = self.order_cursor.saturating_sub(1)
            }
            KeyCode::Char('J') | KeyCode::Char('K') => {
                if let Some(c) = self.tabs.get(self.order_cursor).cloned() {
                    self.shift_tab(&c, if k.code == KeyCode::Char('K') { -1 } else { 1 });
                    if let Some(i) = self.tabs.iter().position(|t| *t == c) {
                        self.order_cursor = i;
                    }
                }
            }
            KeyCode::Enter => {
                self.mode = Mode::Normal;
                self.switch_tab(self.order_cursor);
            }
            KeyCode::Char('a') => {
                if let Some(c) = self.tabs.get(self.order_cursor).cloned() {
                    self.archive_ask = Some(c);
                    self.mode = Mode::Archive;
                }
            }
            _ => {}
        }
    }

    /// `y` on the archive ask: the tab goes now, the relay hears after.
    /// Back in the tab menu, on the tab that took its place.
    fn archive(&mut self) {
        self.mode = Mode::Order;
        let Some(channel) = self.archive_ask.take() else {
            return;
        };
        self.store.channel_mut(&channel).archived = true;
        if self.extra.as_ref() == Some(&channel) {
            self.extra = None;
        }
        if self.thread.as_ref().is_some_and(|t| t.0 == channel) {
            self.thread = None;
            self.focus = Pane::Timeline;
        }
        self.rebuild_tabs();
        self.order_cursor = self.order_cursor.min(self.tabs.len().saturating_sub(1));
        self.actions.push(Action::Archive(channel));
    }

    /// The relay said no: the tab comes back.
    pub fn unarchive(&mut self, channel: &str) {
        self.store.channel_mut(channel).archived = false;
        self.rebuild_tabs();
    }

    /// The section a tab comes from: the first of today's that holds it.
    fn tab_section(&self, channel: &str) -> Option<&Section> {
        let mut today = self
            .sections
            .iter()
            .filter(|s| self.chosen.is_empty() || self.chosen.contains(&s.id));
        if self.chosen.is_empty() {
            return today
                .next()
                .filter(|s| s.channels.iter().any(|c| c == channel));
        }
        today.find(|s| s.channels.iter().any(|c| c == channel))
    }

    /// Move a tab one place left (-1) or right (1) within its section,
    /// here at once and synced to the phone.
    fn shift_tab(&mut self, channel: &str, by: isize) {
        if !self.sections_loaded {
            return self.say("sections are still loading");
        }
        let Some(s) = self.tab_section(channel) else {
            return self.say("tabs keep their order inside a section; pick sections with s");
        };
        let (section, name) = (s.id.clone(), s.name.clone());
        // Past channels that hold a place here but show no tab in it (a
        // starred one shown under Starred): swapping with them moves nothing.
        let mut ids = s.channels.clone();
        loop {
            let Some(next) = crate::sections::shift(&ids, channel, by) else {
                return self.say(format!("end of {name}"));
            };
            ids = next;
            let i = ids.iter().position(|c| c == channel).unwrap_or(0);
            let past = &ids[(i as isize - by) as usize];
            if self.tabs.contains(past) && self.tab_section(past).is_some_and(|t| t.id == section) {
                break;
            }
        }
        if let Some(s) = self.sections.iter_mut().find(|s| s.id == section) {
            s.channels = ids.clone();
        }
        self.rebuild_tabs();
        self.actions.push(Action::Order { section, ids });
    }

    /// Move the current channel into the section under the cursor.
    fn move_here(&mut self) {
        let (Some(ch), Some(s)) = (self.current(), self.sections.get(self.picker_cursor)) else {
            return;
        };
        let section = match s.id.as_str() {
            "★" | "dms" => return self.say(format!("can't move a channel into {}", s.name)),
            "channels" => None,
            id => Some(id.to_string()),
        };
        if self.store.channels.get(ch).is_some_and(|c| c.is_dm) {
            return self.say("DMs don't go in sections");
        }
        if s.channels.iter().any(|c| c == ch) {
            return self.say(format!("already in {}", s.name));
        }
        self.actions.push(Action::MoveChannel {
            channel: ch.to_string(),
            section,
        });
    }

    fn toggle_section(&mut self, i: usize) {
        if let Some(s) = self.sections.get(i) {
            self.picker_touched = true;
            if !self.picker_marks.remove(&s.id) {
                self.picker_marks.insert(s.id.clone());
            }
        }
    }

    fn apply_sections(&mut self) {
        // The marks start as today's choice, so Enter without toggling
        // anything means "switch to this one".
        if !self.picker_touched || self.picker_marks.is_empty() {
            if let Some(s) = self.sections.get(self.picker_cursor) {
                self.picker_marks = HashSet::from([s.id.clone()]);
            }
        }
        // Keep sidebar order.
        self.chosen = self
            .sections
            .iter()
            .filter(|s| self.picker_marks.contains(&s.id))
            .map(|s| s.id.clone())
            .collect();
        self.mode = Mode::Normal;
        self.extra = None;
        self.rebuild_tabs();
        self.actions.push(Action::SaveState);
    }

    /// Narrowest the slider goes.
    pub const MIN_WIDTH: u16 = 30;

    fn nudge_width(&mut self, d: i32) {
        let cur = self.read_width.unwrap_or(self.body_max).min(self.body_max) as i32;
        self.set_width((cur + d).max(0) as u16);
        self.actions.push(Action::SaveState);
    }

    /// At or past the full width means full width, so widening the
    /// terminal later keeps filling it.
    fn set_width(&mut self, w: u16) {
        self.read_width = (w < self.body_max).then_some(w.max(Self::MIN_WIDTH));
    }

    /// The link under a click. Code is copied with `f` only: a click or
    /// drag on it picks the message or its text, as on any other text.
    fn link_at(&self, col: u16, row: u16) -> Option<String> {
        self.links
            .iter()
            .filter(|l| !l.url.starts_with(crate::links::COPY))
            .find(|l| {
                let r = l.rect;
                col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height
            })
            .map(|l| l.url.clone())
    }

    /// The columns of `t` the drag selection covers, from `t.x`.
    pub fn selected_cols(&self, t: &TextRow) -> Option<(u16, u16)> {
        let (a, b) = self.sel?;
        let (a, b) = if (a.1, a.0) <= (b.1, b.0) {
            (a, b)
        } else {
            (b, a)
        };
        if t.y < a.1 || t.y > b.1 {
            return None;
        }
        let end = t.text.width().min(t.end) as u16;
        let from = if t.y == a.1 {
            a.0.saturating_sub(t.x)
        } else {
            0
        };
        let to = if t.y == b.1 {
            (b.0 + 1).saturating_sub(t.x)
        } else {
            end
        };
        let (from, to) = (from.max(t.lead as u16), to.min(end));
        (from < to).then_some((from, to))
    }

    /// The selected message text: soft wraps joined, real line breaks
    /// kept, a blank line between messages.
    pub fn selected_text(&self) -> String {
        let mut out = String::new();
        let mut last: Option<&TextRow> = None;
        for t in &self.texts {
            let Some((from, to)) = self.selected_cols(t) else {
                continue;
            };
            let (mut col, mut piece) = (0usize, String::new());
            for c in t.text.chars() {
                let w = c.width().unwrap_or(0);
                if col >= from as usize && col < to as usize {
                    piece.push(c);
                }
                col += w;
            }
            if let Some(l) = last {
                if l.msg != t.msg || !t.soft {
                    out.truncate(out.trim_end().len());
                    out.push_str(if l.msg != t.msg { "\n\n" } else { "\n" });
                }
            }
            out.push_str(&piece);
            last = Some(t);
        }
        out.trim_end().to_string()
    }

    fn click_message(&mut self, pane: Pane, id: String) {
        if self.mode == Mode::Insert {
            self.mode = Mode::Normal;
        }
        let same = self.focus == pane && self.cursor_message().as_deref() == Some(id.as_str());
        self.focus = pane;
        let ids = if pane == Pane::Thread {
            self.thread_ids()
        } else {
            self.timeline_ids()
        };
        let at_end = ids.last() == Some(&id);
        self.set_cursor(id, at_end);
        // Click the selected message again to open its thread.
        if same && pane == Pane::Timeline {
            self.open_thread(false);
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        if matches!(
            m.kind,
            MouseEventKind::Down(MouseButton::Left)
                | MouseEventKind::ScrollDown
                | MouseEventKind::ScrollUp
        ) {
            self.sel = None;
            self.press = None;
        }
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, _)| {
                m.column >= r.x
                    && m.column < r.x + r.width
                    && m.row >= r.y
                    && m.row < r.y + r.height
            })
            .map(|(_, h)| h.clone());
        match m.kind {
            MouseEventKind::Drag(MouseButton::Left) if self.dragging => {
                self.set_width(m.column.saturating_sub(self.body_x));
            }
            MouseEventKind::Up(MouseButton::Left) if self.dragging => {
                self.dragging = false;
                self.actions.push(Action::SaveState);
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((at, ..)) = &self.press {
                    if *at != (m.column, m.row) {
                        self.sel = Some((*at, (m.column, m.row)));
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some((_, pane, id)) = self.press.take() {
                    // A drag that picked no text (a jittery click) is a click.
                    let text = self.selected_text();
                    if text.is_empty() {
                        self.sel = None;
                        self.click_message(pane, id);
                    } else {
                        self.actions.push(Action::Copy(text));
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) if hit == Some(Hit::Handle) => {
                let now = std::time::Instant::now();
                let double = self
                    .handle_click
                    .is_some_and(|t| now.duration_since(t).as_millis() < 400);
                self.handle_click = Some(now);
                if double {
                    self.read_width = None;
                    self.actions.push(Action::SaveState);
                } else {
                    self.dragging = true;
                }
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let d: isize = if m.kind == MouseEventKind::ScrollDown {
                    3
                } else {
                    -3
                };
                // The routing view scrolls nothing; the channel under it stays put.
                if self.control_view {
                    // The wheel scrolls the note, or moves the list's pick.
                    if self.control_note.is_some() {
                        let s = self.control_scroll as isize + d;
                        self.control_scroll = s.clamp(0, self.control_max_scroll as isize) as usize;
                    } else if self.on_queue() {
                        let last = self.queue_len().saturating_sub(1) as isize;
                        let c = self.queue_cursor as isize + d.signum();
                        self.queue_cursor = c.clamp(0, last) as usize;
                    } else {
                        let c = self.control_cursor as isize + d.signum();
                        let n = self.control_rows() as isize;
                        self.control_cursor = c.clamp(0, (n - 1).max(0)) as usize;
                    }
                    return;
                }
                if self.routing_view {
                    return;
                }
                if self.mode == Mode::Sections {
                    self.picker_cursor = (self.picker_cursor as isize + d.signum())
                        .clamp(0, self.sections.len().saturating_sub(1) as isize)
                        as usize;
                    return;
                }
                if let Some(Hit::Message(pane, _)) = &hit {
                    self.focus = *pane;
                }
                self.move_cursor(d);
            }
            MouseEventKind::Down(MouseButton::Left)
                if matches!(self.mode, Mode::Normal | Mode::Insert | Mode::Hint)
                    && self.link_at(m.column, m.row).is_some() =>
            {
                self.mode = Mode::Normal;
                if let Some(url) = self.link_at(m.column, m.row) {
                    self.follow(&url);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => match hit {
                // Under the routing view only the tab row and its boxes take clicks.
                _ if self.routing_view
                    && !matches!(hit, Some(Hit::Tab(_) | Hit::RoutingPick(_) | Hit::Handle)) => {}
                Some(Hit::Tab(i)) => self.switch_tab(i),
                // Acted on at release: a drag picks text instead.
                Some(Hit::Message(pane, id)) => self.press = Some(((m.column, m.row), pane, id)),
                Some(Hit::Compose) => {
                    if self.mode == Mode::Normal {
                        self.enter_insert();
                    }
                }
                Some(Hit::Section(i)) => {
                    self.picker_cursor = i;
                    self.toggle_section(i);
                }
                Some(Hit::ConfirmYes) => self.on_key(KeyEvent::from(KeyCode::Char('y'))),
                Some(Hit::ConfirmNo) => self.on_key(KeyEvent::from(KeyCode::Char('n'))),
                Some(Hit::CloseThread) if self.agents_view => self.agents_view = false,
                Some(Hit::CloseThread) if self.checklist_view => self.checklist_view = false,
                Some(Hit::ChecklistItem(i)) => self.checklist_cursor = i,
                Some(Hit::RoutingPick(_)) if self.mode != Mode::Normal => {}
                Some(Hit::RoutingPick(n)) => {
                    // Click a card or line to pick it, again to sample it.
                    if self.routing_pick == n && self.routing_sample.is_none() {
                        self.on_key(KeyEvent::from(KeyCode::Enter));
                    } else {
                        self.pick_box(n);
                    }
                }
                Some(Hit::CloseThread) => self.close_thread(),
                Some(Hit::Handle) | None => {}
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M opens the picker on the channel's mode; M and the arrows move
    /// and wrap, Enter sets it with no confirm.
    #[test]
    fn m_picks_the_channel_mode() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into()];
        app.on_key(KeyEvent::from(KeyCode::Char('M')));
        assert_eq!(
            (app.mode, app.mode_cursor),
            (Mode::Switch, 2),
            "no list, no bot: off"
        );
        app.on_key(KeyEvent::from(KeyCode::Char('M')));
        assert_eq!(app.mode_cursor, 0, "wraps");
        app.on_key(KeyEvent::from(KeyCode::Up));
        app.on_key(KeyEvent::from(KeyCode::Down));
        app.on_key(KeyEvent::from(KeyCode::Down));
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.actions.iter().any(|a| matches!(a,
            Action::SetMode { channel, pick: ChanMode::Running } if channel == "a")));
    }

    /// A DM has no mode: M says so and opens nothing.
    #[test]
    fn m_in_a_dm_refuses() {
        let mut app = App::new("me".into(), None);
        app.store.channel_mut("d").is_dm = true;
        app.tabs = vec!["d".into()];
        app.on_key(KeyEvent::from(KeyCode::Char('M')));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(
            app.status.as_ref().map(|(s, _)| s.as_str()),
            Some("DMs have no mode")
        );
    }

    /// Review 8e92062c: a pick shows only once the relay stores it; one it
    /// refuses (or never sees, offline) changes nothing and says so.
    #[test]
    fn a_mode_pick_shows_only_once_the_relay_stores_it() {
        use nostr::Keys;
        let k = Keys::generate();
        let mut app = App::new(k.public_key().to_hex(), None);
        app.checklists.trust.owner = k.public_key().to_hex();
        let ev = app
            .modes
            .record("a", ChanMode::Ideating, 1_800_000_000)
            .sign_with_keys(&k)
            .unwrap();
        app.mode_set(&[], "🧠 ideating", Err(anyhow::anyhow!("offline")));
        assert_eq!(app.modes.get("a"), None);
        assert_eq!(
            app.status.as_ref().map(|(s, _)| s.as_str()),
            Some("mode not set: offline; M to pick again")
        );
        app.mode_set(&[ev], "🧠 ideating", Ok(()));
        assert_eq!(app.modes.get("a"), Some(ChanMode::Ideating));
        assert_eq!(
            app.status.as_ref().map(|(s, _)| s.as_str()),
            Some("🧠 ideating")
        );
    }

    /// Picking running with a list posts the go, then the owner's header
    /// to running naming it; nothing shows as running until the relay has
    /// stored both (lucian 2026-11-13).
    #[test]
    fn picking_running_stores_the_go_then_the_header_with_it() {
        use crate::chanmode::{self, Step};
        use crate::checklist::Mode as ListMode;
        use nostr::{EventBuilder, Keys, Kind, Tag, Timestamp};
        let ch = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let (k, bot) = (Keys::generate(), Keys::generate());
        let mut app = App::new(k.public_key().to_hex(), None);
        app.checklists.trust.owner = k.public_key().to_hex();
        let bk = bot.public_key().to_hex();
        let d = format!("buzz-checklist/header/{ch}/{bk}");
        let tags = [
            ["d", d.as_str()],
            ["h", ch],
            ["t", "buzz-checklist"],
            ["channel", ch],
            ["checklist-type", "header"],
        ]
        .map(|t| Tag::parse(t).unwrap());
        let header = EventBuilder::new(
            Kind::Custom(30471),
            r#"{"v":1,"title":"t","mode":"ideating"}"#,
        )
        .tags(tags)
        .custom_created_at(Timestamp::from(1_800_000_000))
        .sign_with_keys(&bot)
        .unwrap();
        assert!(app.checklists.apply(&header));
        let steps = chanmode::steps(
            &app.store,
            &app.checklists,
            &app.modes,
            ch,
            ChanMode::Running,
            |_| false,
        )
        .unwrap();
        assert_eq!(steps.last(), Some(&Step::FlipRunning));
        let signed =
            chanmode::sign_steps(steps, ch, &app.checklists, &app.modes, 1_800_000_100, |b| {
                b.sign_with_keys(&k).map_err(|e| e.to_string())
            })
            .unwrap();
        assert!(signed.sends.is_empty(), "the go is signed here, not sent");
        let [go, flip] = signed.events.as_slice() else {
            panic!("the go, then the header: {:?}", signed.events);
        };
        assert_eq!(go.content, chanmode::GO_TEXT);
        assert_eq!(crate::model::tag(go, "p"), Some(bk.as_str()));
        let id = go.id.to_hex();
        // The relay refused the header: the go shows, the list isn't running.
        app.mode_set(
            std::slice::from_ref(go),
            "🚀 running",
            Err(anyhow::anyhow!("refused")),
        );
        assert!(app.store.channels[ch].messages.contains_key(&id));
        assert_eq!(app.checklists.header(ch).unwrap().mode, ListMode::Ideating);
        assert_eq!(
            app.status.as_ref().map(|(s, _)| s.as_str()),
            Some("mode not set: refused; M to pick again")
        );
        app.mode_set(&[go.clone(), flip.clone()], "🚀 running", Ok(()));
        let h = app.checklists.header(ch).unwrap();
        assert_eq!(
            (h.mode, h.go.as_deref(), h.creator.as_str()),
            (ListMode::Running, Some(id.as_str()), bk.as_str())
        );
        assert_eq!(
            app.status.as_ref().map(|(s, _)| s.as_str()),
            Some("🚀 running")
        );
    }

    /// Typing sends one pulse per channel every few seconds, not one per key.
    #[test]
    fn typing_pulses_are_throttled() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into()];
        app.on_key(KeyEvent::from(KeyCode::Char('i')));
        for c in "hello".chars() {
            app.on_key(KeyEvent::from(KeyCode::Char(c)));
        }
        let pulses = |app: &App| {
            app.actions
                .iter()
                .filter(|a| matches!(a, Action::Typing { channel, root: None } if channel == "a"))
                .count()
        };
        assert_eq!(pulses(&app), 1);
        app.typed.insert("a".into(), 0);
        app.on_key(KeyEvent::from(KeyCode::Backspace));
        assert_eq!(pulses(&app), 2);
    }

    /// `!` goes round the flagged tabs, oldest flag first; H and L go
    /// round the channel tabs, with nothing in between.
    #[test]
    fn bang_cycles_flagged_tabs_and_h_l_wrap() {
        let mut app = App::new("me".into(), None);
        app.checklists.trust.owner = "me".into();
        app.tabs = ["a", "b", "c", "d"].map(String::from).to_vec();
        let now = crate::sync::now();
        for (c, ago) in [("b", 300), ("d", 200), ("c", 100)] {
            let m = crate::model::Message {
                id: format!("m-{c}"),
                author: "alice".into(),
                created_at: now - ago,
                content: "@me look".into(),
                mentions: vec!["me".into()],
                ..Default::default()
            };
            app.store.channel_mut(c).messages.insert(m.id.clone(), m);
        }
        let mut went = vec![];
        for _ in 0..4 {
            app.on_key(KeyEvent::from(KeyCode::Char('!')));
            went.push(app.current().unwrap().to_string());
        }
        assert_eq!(went, ["b", "d", "c", "b"]);
        app.on_key(KeyEvent::from(KeyCode::Char('1')));
        app.on_key(KeyEvent::from(KeyCode::Char('H')));
        assert_eq!(app.current(), Some("d"));
        app.on_key(KeyEvent::from(KeyCode::Char('L')));
        assert_eq!(app.current(), Some("a"));
        app.on_key(KeyEvent::from(KeyCode::BackTab));
        app.on_key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.current(), Some("a"));
        // 0 is no tab.
        app.on_key(KeyEvent::from(KeyCode::Char('0')));
        assert_eq!(app.current(), Some("a"));
    }

    #[test]
    fn q_asks_in_quick_and_again_adds_this_channel() {
        let key = |app: &mut App, k: KeyEvent| app.on_key(k);
        let ctrl_q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL);
        let mut app = App::new("me".into(), None);
        app.channels_loaded = true;
        let here = "2130646b-d6c8-4ec3-93e3-36f77bee1a37";
        let c = app.store.channel_mut(here);
        c.name = "buzz-vim".into();
        c.timeline = vec!["m1".into(), "m2".into()];
        app.tabs = vec![here.into()];
        // No #quick: says so, opens nothing, makes nothing.
        key(&mut app, KeyEvent::from(KeyCode::Char('Q')));
        assert_eq!(app.mode, Mode::Normal);
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| s.0.contains("no #quick"))
        );
        assert!(app.actions.is_empty());
        let q = crate::quick::CHANNEL_ID;
        let qc = app.store.channel_mut(q);
        qc.name = "quick".into();
        qc.members = vec!["me".into(), "tb".into()];
        app.store.profiles.entry("tb".into()).or_default().name = "taskbot".into();
        // First press: just the question.
        key(&mut app, ctrl_q);
        assert_eq!(app.mode, Mode::Quick);
        assert!(
            matches!(app.actions.first(), Some(Action::WantProfiles(m)) if m.contains(&"tb".to_string()))
        );
        app.actions.clear();
        // Q is a letter in the box, not the key.
        for c in "Qhow?".chars() {
            key(&mut app, KeyEvent::from(KeyCode::Char(c)));
        }
        assert!(!app.quick_include);
        key(&mut app, ctrl_q);
        assert!(app.quick_include);
        key(&mut app, ctrl_q);
        assert!(!app.quick_include);
        key(&mut app, ctrl_q);
        let (ch, agent, content) = app.quick_message().unwrap();
        assert_eq!((ch.as_str(), agent.as_str()), (q, "tb"));
        assert!(
            content.starts_with("[Q]\nContext: #buzz-vim (channel 2130646b"),
            "{content}"
        );
        assert!(content.contains("m1 m2") && content.ends_with("\n\n@taskbot Qhow?"));
        // Esc keeps the text; Enter sends it and empties the box.
        key(&mut app, KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.mode, Mode::Normal);
        key(&mut app, KeyEvent::from(KeyCode::Char('Q')));
        assert_eq!(app.quick_draft.text, "Qhow?");
        assert!(!app.quick_include);
        key(&mut app, KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.quick_draft.is_empty());
        assert!(app.actions.iter().any(|a| matches!(a,
            Action::SendQuick { channel, agent, content, text }
            if channel == q && agent == "tb" && content == "[Q]\n@taskbot Qhow?" && text == "Qhow?")));
        // ^c in the box clears it, then closes it; it never quits.
        app.actions.clear();
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        key(&mut app, KeyEvent::from(KeyCode::Char('Q')));
        key(&mut app, KeyEvent::from(KeyCode::Char('x')));
        key(&mut app, ctrl_c);
        assert!(app.quick_draft.is_empty() && app.mode == Mode::Quick);
        key(&mut app, ctrl_c);
        assert_eq!(app.mode, Mode::Normal);
        assert!(!app.actions.iter().any(|a| matches!(a, Action::Quit)));
    }

    /// On the routing view the channel under it is hidden: a Q can't add it.
    #[test]
    fn q_on_the_routing_view_adds_no_channel() {
        let ctrl_q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL);
        let mut app = App::new("me".into(), None);
        app.channels_loaded = true;
        app.store.channel_mut("a").name = "hidden".into();
        app.tabs = vec!["a".into()];
        let qc = app.store.channel_mut(crate::quick::CHANNEL_ID);
        qc.name = "quick".into();
        qc.members = vec!["me".into(), "tb".into()];
        app.store.profiles.entry("tb".into()).or_default().name = "taskbot".into();
        app.on_key(KeyEvent::from(KeyCode::Char('w')));
        assert!(app.routing_view);
        // Lower-case q opens the box too; it no longer quits.
        app.on_key(KeyEvent::from(KeyCode::Char('q')));
        assert_eq!(app.mode, Mode::Quick);
        assert!(!app.actions.iter().any(|a| matches!(a, Action::Quit)));
        app.on_key(KeyEvent::from(KeyCode::Char('x')));
        app.on_key(ctrl_q);
        assert!(!app.quick_include);
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| s.0 == "no channel open to add")
        );
        app.quick_include = true;
        assert_eq!(app.quick_message(), Err("no channel open to add".into()));
        app.quick_include = false;
        let (_, _, content) = app.quick_message().unwrap();
        assert_eq!(content, "[Q]\n@taskbot x");
    }

    #[test]
    fn c_opens_the_checklist_and_moves_in_it() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into()];
        app.store.channel_mut("a").timeline = vec!["m1".into(), "m2".into()];
        let key = |app: &mut App, c| app.on_key(KeyEvent::from(c));
        key(&mut app, KeyCode::Char('a'));
        key(&mut app, KeyCode::Char('c'));
        assert!(app.checklist_view && !app.agents_view);
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Char('k'));
        assert_eq!(app.checklist_cursor, 1);
        // j moved the list, not the timeline.
        assert_eq!(app.selected.get("a"), None);
        key(&mut app, KeyCode::Esc);
        assert!(!app.checklist_view);
        key(&mut app, KeyCode::Char('c'));
        key(&mut app, KeyCode::Char('c'));
        assert!(!app.checklist_view);
    }

    #[test]
    fn m_moves_the_current_channel() {
        let mut app = App::new("me".into(), None);
        app.sections = ["a", "b", "channels"]
            .map(|id| Section {
                id: id.into(),
                name: id.into(),
                channels: vec![format!("{id}-ch")],
            })
            .to_vec();
        app.chosen = vec!["a".into()];
        app.rebuild_tabs();
        for code in [KeyCode::Char('s'), KeyCode::Char('j'), KeyCode::Char('m')] {
            app.on_key(KeyEvent::from(code));
        }
        let moved = |app: &App, want: Option<&str>| {
            app.actions.iter().any(|a| {
                matches!(a, Action::MoveChannel { channel, section }
                if channel == "a-ch" && section.as_deref() == want)
            })
        };
        assert!(moved(&app, Some("b")));
        app.actions.clear();
        for code in [KeyCode::Char('j'), KeyCode::Char('m')] {
            app.on_key(KeyEvent::from(code));
        }
        assert!(moved(&app, None));
        app.actions.clear();
        // Its own section is a no-op.
        for code in [KeyCode::Char('k'), KeyCode::Char('k'), KeyCode::Char('m')] {
            app.on_key(KeyEvent::from(code));
        }
        assert!(app.actions.is_empty());
    }

    #[test]
    fn enter_switches_section() {
        let mut app = App::new("me".into(), None);
        app.sections = ["a", "b"]
            .map(|id| Section {
                id: id.into(),
                name: id.into(),
                channels: vec![format!("{id}-ch")],
            })
            .to_vec();
        app.chosen = vec!["a".into()];
        for code in [KeyCode::Char('s'), KeyCode::Char('j'), KeyCode::Enter] {
            app.on_key(KeyEvent::from(code));
        }
        assert_eq!(app.chosen, vec!["b".to_string()]);
        assert_eq!(app.tabs, vec!["b-ch".to_string()]);
        // Space marks several.
        for code in [
            KeyCode::Char('s'),
            KeyCode::Char('k'),
            KeyCode::Char(' '),
            KeyCode::Enter,
        ] {
            app.on_key(KeyEvent::from(code));
        }
        assert_eq!(app.chosen, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn caps_lock_state_types_capitals() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into()];
        app.mode = Mode::Insert;
        for c in ['h', 'é', '1'] {
            app.on_key(KeyEvent::new_with_kind_and_state(
                KeyCode::Char(c),
                KeyModifiers::NONE,
                crossterm::event::KeyEventKind::Press,
                KeyEventState::CAPS_LOCK,
            ));
        }
        assert_eq!(app.draft_ref().text, "HÉ1");
    }

    #[test]
    fn d_and_u_page_through_a_tall_message_by_the_screen() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into()];
        app.store.channel_mut("a").timeline = vec!["m1".into(), "m2".into()];
        app.blocks = vec![("m1".into(), 25), ("m2".into(), 3)];
        app.pane_h = 10;
        app.selected.insert("a".into(), "m1".into());
        app.tall = Some(("m1".into(), 25, 10, 0));
        app.on_key(KeyEvent::from(KeyCode::Char('d')));
        assert_eq!(app.peek, Some(("m1".into(), 10)));
        app.tall = Some(("m1".into(), 25, 10, 10));
        app.on_key(KeyEvent::from(KeyCode::Char('d')));
        assert_eq!(app.peek, Some(("m1".into(), 15)), "stops at its end");
        app.tall = Some(("m1".into(), 25, 10, 15));
        app.on_key(KeyEvent::from(KeyCode::Char('d')));
        assert_eq!(app.selected.get("a"), None, "then moves on");
    }

    #[test]
    fn d_and_u_page_the_checklist_not_the_timeline_under_it() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into()];
        app.store.channel_mut("a").timeline = vec!["m1".into(), "m2".into()];
        app.selected.insert("a".into(), "m2".into());
        app.on_key(KeyEvent::from(KeyCode::Char('c')));
        app.checklist_rows = 6;
        app.on_key(KeyEvent::from(KeyCode::Char('d')));
        assert_eq!(app.checklist_cursor, 6);
        app.on_key(KeyEvent::from(KeyCode::PageDown));
        assert_eq!(app.checklist_cursor, 12);
        app.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(app.checklist_cursor, 9);
        app.on_key(KeyEvent::from(KeyCode::Char('u')));
        app.on_key(KeyEvent::from(KeyCode::PageUp));
        assert_eq!(app.checklist_cursor, 0);
        app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(app.checklist_cursor, 3);
        assert!(app.checklist_view);
        assert_eq!(app.selected.get("a").map(String::as_str), Some("m2"));
    }

    #[test]
    fn g_and_shift_g_skip_paging_a_tall_message() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into()];
        app.store.channel_mut("a").timeline = vec!["m1".into(), "m2".into()];
        app.selected.insert("a".into(), "m1".into());
        // On a tall first message, G goes to the bottom of the last at once.
        app.tall = Some(("m1".into(), 100, 10, 0));
        app.on_key(KeyEvent::from(KeyCode::Char('G')));
        assert_eq!(app.selected.get("a"), None);
        assert_eq!(app.peek, Some(("m2".into(), usize::MAX)));
        // On a tall last message, g goes to the top of the first.
        app.tall = Some(("m2".into(), 100, 10, 50));
        app.on_key(KeyEvent::from(KeyCode::Char('g')));
        assert_eq!(app.selected.get("a").map(String::as_str), Some("m1"));
        assert_eq!(app.peek, Some(("m1".into(), 0)));
    }

    /// cd963ee5: `C` opens on the queue; `c` flips to the cockpit and
    /// back; ⏎ opens the row's thread at its message in normal mode, and
    /// Backspace, not Esc, comes back to the queue.
    #[test]
    fn c_opens_the_queue_and_enter_answers_a_row() {
        use crate::needs::{Reason, Row};
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into()];
        app.store.channel_mut("a").timeline = vec!["m1".into()];
        app.needs = vec![Row {
            reason: Reason::Mention,
            channel: "a".into(),
            who: "bot".into(),
            text: "pick one".into(),
            at: 1,
            message: Some("r1".into()),
            thread: Some("m1".into()),
            key: "msg:r1".into(),
        }];
        let key = |app: &mut App, c: KeyCode| app.on_key(KeyEvent::from(c));
        key(&mut app, KeyCode::Char('C'));
        assert!(app.control_view && app.on_queue());
        key(&mut app, KeyCode::Char('c'));
        assert!(app.control_view && !app.on_queue(), "the cockpit");
        key(&mut app, KeyCode::Esc);
        assert!(app.control_view && app.on_queue(), "back from the cockpit");
        key(&mut app, KeyCode::Char('c'));
        key(&mut app, KeyCode::Char('c'));
        assert!(app.on_queue());
        key(&mut app, KeyCode::Char('3'));
        assert!(app.control_view, "a digit on a row that is no ask stays");
        key(&mut app, KeyCode::Enter);
        assert!(!app.control_view);
        assert_eq!(app.thread, Some(("a".into(), "m1".into())));
        assert_eq!(app.thread_selected.as_deref(), Some("r1"));
        assert_eq!(app.mode, Mode::Normal, "no reply box until i");
        key(&mut app, KeyCode::Backspace);
        assert!(app.control_view && app.on_queue(), "⌫ goes back");
        assert_eq!((&app.thread, app.jumps.len()), (&None, 0));
        // Esc only leaves the reply box, written in or not.
        for typed in [false, true] {
            key(&mut app, KeyCode::Enter);
            key(&mut app, KeyCode::Char('i'));
            if typed {
                key(&mut app, KeyCode::Char('x'));
            }
            key(&mut app, KeyCode::Esc);
            assert_eq!(app.mode, Mode::Normal);
            assert!(!app.control_view && app.thread.is_some());
            key(&mut app, KeyCode::Backspace);
            assert!(app.control_view && app.on_queue());
        }
        // Esc in the thread closes it, as any thread; never to the queue.
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Esc);
        assert!(!app.control_view && app.thread.is_none());
        key(&mut app, KeyCode::Backspace);
        assert!(app.on_queue() && app.control_view);
        // A link followed from the ask: back to the ask, then to the queue.
        key(&mut app, KeyCode::Enter);
        app.follow("buzz://channel/x");
        key(&mut app, KeyCode::Backspace);
        assert!(!app.control_view);
        assert_eq!(app.thread, Some(("a".into(), "m1".into())));
        key(&mut app, KeyCode::Backspace);
        assert!(app.control_view && app.on_queue());
        // Opened with that thread on screen already: still one step back.
        app.follow("buzz://message?channel=a&id=r1&thread=m1");
        app.jumps.clear();
        key(&mut app, KeyCode::Char('C'));
        key(&mut app, KeyCode::Enter);
        assert!(!app.control_view);
        key(&mut app, KeyCode::Backspace);
        assert!(app.control_view && app.on_queue());
        key(&mut app, KeyCode::Esc);
        assert!(!app.control_view, "Esc on the queue closes it");
        // A note left open on the cockpit doesn't hide the queue next time.
        key(&mut app, KeyCode::Char('C'));
        app.control_queue = false;
        app.control_note = Some("n".into());
        key(&mut app, KeyCode::Char('C'));
        assert!(!app.control_view);
        key(&mut app, KeyCode::Char('C'));
        assert!(app.on_queue());
        // The wheel moves the queue's pick, not the hidden cockpit's.
        app.needs.push(app.needs[0].clone());
        app.on_term(TermEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        }));
        assert_eq!((app.queue_cursor, app.control_cursor), (1, 0));
    }

    #[test]
    fn links_jump_and_come_back() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into(), "b".into()];
        app.store.channel_mut("a").timeline = vec!["m1".into()];
        // Into a channel outside the tabs: an extra tab, then back.
        app.follow("buzz://message?channel=x&id=r1");
        assert_eq!(app.tabs, vec!["a", "b", "x"]);
        assert_eq!(app.current(), Some("x"));
        // Not loaded, so it opens as a thread to fetch it.
        assert_eq!(app.thread, Some(("x".into(), "r1".into())));
        app.on_key(KeyEvent::from(KeyCode::Backspace));
        assert_eq!(app.tabs, vec!["a", "b"]);
        assert_eq!(app.current(), Some("a"));
        assert_eq!(app.thread, None);
        // A loaded top-level message is picked in the timeline; ^o goes back.
        app.on_key(KeyEvent::from(KeyCode::Char('2')));
        app.follow("buzz://message?channel=a&id=m1");
        assert_eq!(
            (app.current(), app.selected.get("a")),
            (Some("a"), Some(&"m1".to_string()))
        );
        app.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert_eq!(app.current(), Some("b"));
        // Leaving the extra tab drops it.
        app.follow("buzz://channel/x");
        app.on_key(KeyEvent::from(KeyCode::Char('1')));
        assert_eq!(app.tabs, vec!["a", "b"]);
        // One extra tab to another still opens the new channel.
        app.follow("buzz://channel/x");
        app.actions.clear();
        app.follow("buzz://channel/y");
        assert_eq!(app.tabs, vec!["a", "b", "y"]);
        assert!(matches!(app.actions.first(), Some(Action::OpenChannel(c)) if c == "y"));
        // Following a link to where you already are adds no step.
        let n = app.jumps.len();
        app.follow("buzz://channel/y");
        assert_eq!(app.jumps.len(), n);
        // A reply in the open thread picks it, keeping the timeline selection.
        app.on_key(KeyEvent::from(KeyCode::Char('1')));
        app.store.channel_mut("a").timeline = vec!["m1".into(), "m2".into()];
        app.selected.insert("a".into(), "m1".into());
        app.thread = Some(("a".into(), "m1".into()));
        let n = app.jumps.len();
        app.follow("buzz://message?channel=a&id=r9&thread=m1");
        assert_eq!(app.jumps.len(), n);
        assert_eq!(app.thread_selected.as_deref(), Some("r9"));
        assert_eq!(app.selected.get("a").map(String::as_str), Some("m1"));
        // The newest message while following the bottom is where you are.
        app.thread = None;
        app.selected.remove("a");
        app.follow("buzz://message?channel=a&id=m2");
        assert_eq!(app.jumps.len(), n);
        // Desktop and web links go to the OS.
        app.follow("buzz://pr?id=1");
        assert!(matches!(app.actions.last(), Some(Action::OpenUrl(u)) if u == "buzz://pr?id=1"));
        // A code block copies its text.
        app.follow("copy:let x = 1;\nlet y = 2;");
        assert!(
            matches!(app.actions.last(), Some(Action::Copy(t)) if t == "let x = 1;\nlet y = 2;")
        );
    }

    #[test]
    fn l_opens_thread() {
        use nostr::{EventBuilder, Keys, Kind, Tag};
        let k = Keys::generate();
        let mut app = App::new(k.public_key().to_hex(), None);
        let root = EventBuilder::new(Kind::Custom(9), "hi")
            .tags([Tag::parse(["h", "c1"]).unwrap()])
            .sign_with_keys(&k)
            .unwrap();
        app.store.apply(&root);
        app.tabs = vec!["c1".into()];
        app.on_key(KeyEvent::from(KeyCode::Char('l')));
        assert_eq!(app.thread, Some(("c1".into(), root.id.to_hex())));
    }

    #[test]
    fn viewer_queues_the_thread_and_o_opens_all_of_it() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["ch".into()];
        let msg = |id: &str, at: u64, root: Option<&str>, imgs: &[&str]| crate::model::Message {
            id: id.into(),
            author: "me".into(),
            created_at: at,
            content: String::new(),
            edited: false,
            deleted: false,
            root: root.map(str::to_string),
            mentions: vec![],
            media: imgs
                .iter()
                .map(|u| crate::model::Media {
                    url: u.to_string(),
                    mime: "image/png".into(),
                    dim: None,
                    name: None,
                })
                .collect(),
            system: false,
            model: None,
        };
        let ch = app.store.channel_mut("ch");
        ch.messages.insert("t".into(), msg("t", 5, None, &["top"]));
        ch.messages.insert("r".into(), msg("r", 10, None, &["a"]));
        ch.messages
            .insert("r1".into(), msg("r1", 20, Some("r"), &["b", "c"]));
        ch.messages
            .insert("r2".into(), msg("r2", 30, Some("r"), &["d"]));
        ch.timeline = vec!["t".into(), "r".into()];
        ch.replies
            .insert("r".into(), vec!["r1".into(), "r2".into()]);
        app.thread = Some(("ch".into(), "r".into()));
        app.focus = Pane::Thread;
        app.thread_selected = Some("r1".into());
        app.on_key(KeyEvent::from(KeyCode::Char('o')));
        let loads: Vec<&str> = app
            .actions
            .iter()
            .filter_map(|a| match a {
                Action::LoadImage(u) => Some(u.as_str()),
                _ => None,
            })
            .collect();
        // The one on screen and its neighbours first, then the whole thread.
        assert_eq!(&loads[..3], ["b", "a", "c"]);
        assert!(["a", "b", "c", "d"].iter().all(|u| loads.contains(u)));
        assert!(!loads.contains(&"top"));
        app.actions.clear();
        // O in a thread: only the images of the message in the viewer,
        // opened on the one in the viewer.
        app.on_key(KeyEvent::from(KeyCode::Char('O')));
        assert!(matches!(app.actions.last(),
            Some(Action::OpenImages { urls, current: 0 }) if urls == &["b", "c"]));
        // Paged on to the next message's image: that message's images.
        app.mode = Mode::Normal;
        app.viewer = Some("c".into());
        app.on_key(KeyEvent::from(KeyCode::Char('O')));
        assert!(matches!(app.actions.last(),
            Some(Action::OpenImages { urls, current: 1 }) if urls == &["b", "c"]));
        // No viewer: the selected message's images.
        app.viewer = None;
        app.thread_selected = Some("r2".into());
        app.on_key(KeyEvent::from(KeyCode::Char('O')));
        assert!(matches!(app.actions.last(),
            Some(Action::OpenImages { urls, current: 0 }) if urls == &["d"]));
        // In the channel: just the selected message's.
        app.mode = Mode::Normal;
        app.viewer = None;
        app.focus = Pane::Timeline;
        app.selected.insert("ch".into(), "t".into());
        app.on_key(KeyEvent::from(KeyCode::Char('O')));
        assert!(
            matches!(app.actions.last(), Some(Action::OpenImages { urls, current: 0 }) if urls == &["top"])
        );
    }

    #[test]
    fn r_on_the_agents_view_asks_then_rotates_the_picked_agent() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["ch".into()];
        for (pk, name) in [("a1", "alpha"), ("b2", "beta")] {
            app.agents.own(pk, name);
            app.agents.presence(pk, "online");
        }
        app.agents_view = true;
        app.on_key(KeyEvent::from(KeyCode::Char('j')));
        app.on_key(KeyEvent::from(KeyCode::Char('r')));
        assert_eq!(app.mode, Mode::Reset);
        assert!(app.actions.is_empty());
        app.on_key(KeyEvent::from(KeyCode::Char('n')));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.actions.is_empty());
        app.on_key(KeyEvent::from(KeyCode::Char('r')));
        app.on_key(KeyEvent::from(KeyCode::Char('y')));
        assert!(matches!(app.actions.first(),
            Some(Action::Reset { channel, root: None, agent }) if channel == "ch" && agent == "b2"));
    }

    #[test]
    fn each_channel_and_thread_keeps_its_own_draft() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into(), "b".into()];
        app.draft_mut().insert("for a");
        app.active = 1;
        assert!(app.draft_ref().is_empty());
        app.draft_mut().insert("for b");
        app.thread = Some(("b".into(), "r1".into()));
        app.focus = Pane::Thread;
        assert!(app.draft_ref().is_empty());
        app.draft_mut().insert("for r1");
        app.thread = Some(("b".into(), "r2".into()));
        assert!(app.draft_ref().is_empty());
        app.thread = Some(("b".into(), "r1".into()));
        assert_eq!(app.draft_ref().text, "for r1");
        app.focus = Pane::Timeline;
        assert_eq!(app.draft_ref().text, "for b");
        app.active = 0;
        assert_eq!(app.draft_ref().text, "for a");
        // A failed send or a finished upload lands in its own conversation.
        app.draft_for("b", Some("r2")).insert("back");
        assert_eq!(app.draft_ref().text, "for a");
        assert_eq!(app.drafts[&("b".into(), Some("r2".into()))].text, "back");
    }

    #[test]
    fn blank_insert_starts_with_last_bot() {
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["ch".into()];
        for (pk, name, agent) in [
            ("bot1", "judgebot", true),
            ("bot2", "taskbot", true),
            ("al", "Al", false),
        ] {
            let p = app.store.profiles.entry(pk.into()).or_default();
            p.name = name.into();
            p.is_agent = agent;
        }
        let msg = |id: &str, at: u64, mentions: &[&str]| crate::model::Message {
            id: id.into(),
            author: "me".into(),
            created_at: at,
            content: String::new(),
            edited: false,
            deleted: false,
            root: None,
            mentions: mentions.iter().map(|s| s.to_string()).collect(),
            media: vec![],
            system: false,
            model: None,
        };
        let ch = app.store.channel_mut("ch");
        ch.messages.insert("m1".into(), msg("m1", 10, &["bot1"]));
        ch.messages
            .insert("m2".into(), msg("m2", 20, &["al", "bot2"]));
        ch.messages.insert("m3".into(), msg("m3", 30, &["al"]));
        let key = |app: &mut App, c| app.on_key(KeyEvent::from(c));
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.draft_mut().text, "@taskbot ");
        assert_eq!(app.draft_mut().mention_pubkeys(), vec!["bot2".to_string()]);
        // Esc with nothing typed leaves no draft behind.
        key(&mut app, KeyCode::Esc);
        assert!(app.draft_mut().text.is_empty());
        // Sending to a bot remembers it, newer than history.
        key(&mut app, KeyCode::Char('i'));
        app.draft_mut().clear();
        app.draft_mut().insert("hi ");
        app.draft_mut().complete_mention(3, "judgebot", "bot1");
        app.send();
        assert_eq!(app.last_bot.get("ch").map(|b| b.0.as_str()), Some("bot1"));
        app.draft_mut().clear();
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.draft_mut().text, "@judgebot ");
        // Something typed after it stays on Esc; a non-blank draft is left alone.
        key(&mut app, KeyCode::Char('x'));
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.draft_mut().text, "@judgebot x");
    }

    #[test]
    fn n_goes_to_the_newest_activity_and_stays() {
        let now = crate::sync::now();
        let mut app = App::new("me".into(), None);
        app.tabs = vec!["a".into(), "b".into(), "c".into()];
        let put = |app: &mut App, ch: &str, id: &str, at: u64, root: Option<&str>| {
            let c = app.store.channel_mut(ch);
            c.messages.insert(
                id.into(),
                crate::model::Message {
                    id: id.into(),
                    author: "them".into(),
                    created_at: at,
                    root: root.map(str::to_string),
                    ..Default::default()
                },
            );
            match root {
                Some(r) => c.replies.entry(r.into()).or_default().push(id.into()),
                None => c.timeline.push(id.into()),
            }
        };
        put(&mut app, "a", "a1", now - 50, None);
        put(&mut app, "a", "a2", now - 40, None);
        put(&mut app, "a", "a1r", now - 30, Some("a1"));
        app.store.channel_mut("b").unread.insert("x".into(), now);
        let key = |app: &mut App| app.on_key(KeyEvent::from(KeyCode::Char('n')));
        // The reply is newest: a1's thread opens on it.
        key(&mut app);
        assert_eq!(app.thread, Some(("a".into(), "a1".into())));
        assert_eq!(app.cursor_message().as_deref(), Some("a1r"));
        assert_eq!(app.anchor, Some((Pane::Thread, "a1r".into())));
        // Again: same place, same tab.
        key(&mut app);
        assert_eq!(app.current(), Some("a"));
        assert_eq!(app.cursor_message().as_deref(), Some("a1r"));
        // A newer top-level post takes over.
        put(&mut app, "a", "a3", now - 10, None);
        key(&mut app);
        assert_eq!(app.thread, None);
        assert_eq!(app.cursor_message().as_deref(), Some("a3"));
    }

    #[test]
    fn tabs_move_within_their_section_and_sync() {
        let mut app = App::new("me".into(), None);
        for id in ["a", "b", "c", "x"] {
            let c = app.store.channel_mut(id);
            c.name = id.into();
            c.is_member = true;
        }
        app.store.channel_mut("b").archived = true;
        app.sections = vec![Section {
            id: "s".into(),
            name: "S".into(),
            channels: vec!["a".into(), "b".into(), "c".into(), "x".into()],
        }];
        app.chosen = vec!["s".into()];
        app.rebuild_tabs();
        assert_eq!(app.tabs, vec!["a", "c", "x"]);
        let key = |app: &mut App, c: char| app.on_key(KeyEvent::from(KeyCode::Char(c)));
        // Not before the synced order has loaded: it would write over it.
        key(&mut app, '>');
        assert!(
            !app.actions
                .iter()
                .any(|a| matches!(a, Action::Order { .. }))
        );
        app.sections_loaded = true;
        // > on a: past the archived b too, so the tab visibly moves.
        key(&mut app, '>');
        assert_eq!(app.tabs, vec!["c", "a", "x"]);
        assert_eq!(app.current(), Some("a"));
        assert!(
            app.actions
                .iter()
                .any(|a| matches!(a, Action::Order { section, ids }
            if section == "s" && ids == &["b", "c", "a", "x"]))
        );
        key(&mut app, '<');
        key(&mut app, '<');
        assert_eq!(app.tabs, vec!["a", "c", "x"]);
        // T: J moves the picked tab down, the cursor going with it.
        key(&mut app, 'T');
        assert_eq!(app.mode, Mode::Order);
        key(&mut app, 'j');
        key(&mut app, 'J');
        assert_eq!(app.tabs, vec!["a", "x", "c"]);
        assert_eq!(app.order_cursor, 2);
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.current(), Some("c"));
    }

    #[test]
    fn a_in_the_tab_menu_archives_after_a_yes() {
        let mut app = App::new("me".into(), None);
        for id in ["a", "b", "c"] {
            let c = app.store.channel_mut(id);
            c.name = id.into();
            c.is_member = true;
        }
        app.rebuild_tabs();
        let key = |app: &mut App, c: char| app.on_key(KeyEvent::from(KeyCode::Char(c)));
        key(&mut app, 'T');
        key(&mut app, 'j');
        // n keeps it.
        key(&mut app, 'a');
        assert_eq!(app.mode, Mode::Archive);
        key(&mut app, 'n');
        assert_eq!(app.mode, Mode::Order);
        assert_eq!(app.tabs, vec!["a", "b", "c"]);
        // y: gone now, the relay told, still in the menu.
        key(&mut app, 'a');
        key(&mut app, 'y');
        assert_eq!(app.mode, Mode::Order);
        assert_eq!(app.tabs, vec!["a", "c"]);
        assert!(
            app.actions
                .iter()
                .any(|a| matches!(a, Action::Archive(c) if c == "b"))
        );
        // The relay refusing brings it back.
        app.unarchive("b");
        assert_eq!(app.tabs, vec!["a", "b", "c"]);
    }
}
