# buzz-vim

A small, keyboard-first terminal client for Buzz. Vim-style modes, tabs from your Desktop channel sections,
threads, 👍, @mentions, images inline (iTerm2, Kitty, WezTerm, Ghostty; half-blocks elsewhere), and uploads
that always ask first.

## Install

```sh
cargo install --locked --force --git https://github.com/lucianearth/buzz-vim
buzz-vim login   # once: relay (default wss://buzz.gitcoin.co) and your nsec
buzz-vim
```

`--force` reinstalls even when the version number has not changed. It needs a Rust toolchain
([rustup](https://rustup.rs)); `rust-toolchain.toml` picks the version.

Your nsec is in Buzz Desktop under Settings → Profile → Private key. `login` saves it to
`buzz-vim/config.json` in your config dir (`~/Library/Application Support` on macOS), readable only by you.
`BUZZ_PRIVATE_KEY` and `BUZZ_RELAY_URL` override the saved login.

## Keys

Normal mode shows the common keys in the footer. Press `?` for all of them.

- `i` write, `Esc` back to normal, `⏎` send, `⇧⏎` (or `⌥⏎`, `^j`) new line
- `j` `k` move, `d` `u` (or PgDn PgUp) a screen down or up, `^d` `^u` half a screen (in the checklist: a page of
  items), `1`–`9` jump to a tab, `H` `L` or `⇥` cycle tabs (round again past the last)
- Tabs show the channel's mode (🧠 ideating, 🚀 running, nothing when off) and flash to 🚩 when the channel
  has an ask or a contested list in the "waiting on you" queue (an open ask from it, the ask manager's conversation asks included, or a
  contested running list; nothing else: not an fyi ask (it waits on nobody), not a bot posting after you, not a finished wrap-up, not the watcher's
  state) or to 📣 for a person's @mention or DM. 🚩 outranks 📣. A bot's @mention is plain unread: it counts in
  neither 📣 nor the tab's @N. Off channels and DMs show a steady 📣. Running tabs show no unread count. `!` jumps to the next flagged tab, oldest first. An open ask
  above fyi in #control (ask/1) naming you as approver flags its source channel's tab (`details.channel`; a source
  that is no tab of yours flags none) and opens its source thread (`details.link`) until its close rule closes it (your 👍/👎 on it or on the
  watcher's `ask-ping` reply in its thread, your reply in its thread, or a `closed` status reply), and the status line shows the
  highest open one as `ask: hurting` (red), `ask: waiting` (amber) or `ask: fyi`. A note is an ask only when its details are a
  JSON object with `level` hurting/waiting/fyi and `what`, `do`, `cost`, `channel`, `link` each non-blank text of at most
  2000 chars, and it declares an action; any other `ask` note is an ordinary control note, never an open ask
- `M` the mode picker: `j` `k` or arrows move, `M` advances and wraps, `⏎` sets it (no confirm). Running posts
  a "go" from you @mentioning the list's creator, then, once the relay stores it, flips the header to running
  as the owner with that go; back to ideating flips the header as the owner; a channel
  with no list offers to ask a bot to make one. For a channel without a running list the pick is a kind 30078
  `d=buzz-mode:<channel>` record
- `n` the bell: the latest message in this tab, read or not. In a thread it opens on your first unread reply
- `<` `>` move the current tab left or right within its section; `T` opens the tab order list (`J` `K` move
  the picked tab, `a` then `y` archives it for everyone). The order is synced: dragging tabs on the phone moves them here too, and the other way round
- `⏎` or `l` open a thread, `r` reply in it, `+` 👍 the selected message; `h`, `←` or `Esc` goes back
- `a` the agents screen: who is working, where, and their last tool calls. A tab spins while an agent
  works in that channel, and a thread shows `taskbot thinking` while an agent answers in it. On top,
  **Claude usage**: a row per Claude subscription with its 5-hour and weekly bars (amber from 80%, red
  and `limit` when the window is used up), when each resets, and how old the reading is (`stale` past
  20 minutes). The box polls every subscription and publishes one kind 30078 record per person
  (`d=claude-usage/<person>`, the same numbers as Claude Code's `/usage`), signed by its poster key;
  only `subscription_publishers`' records count
- `c` the channel's checklist (the operator loop's records, kinds 30470-30472, read-only here: agents write
  them with `buzz checklist`; notes are kind 40470). Items in one order, the same as `buzz checklist get` and
  the iPhone's: the reconcile item on top, then started items (oldest start first), never-started ones, open release
  items, the wrap-up item, and done items (latest finish first). A big item's sub-items sit indented under it,
  each with when it started; a big item shows its derived state (proposed until lucian's 👍 on its request,
  waiting on simplicity, done) and `re-plan due` when its growth trip fired. The picked item's details,
  evidence links and notes show beside the list. There is no parking: a legacy parked item reads as open work. Above a channel's messages a
  status line shows its mode (ideating / running), the watcher's state (working, stalled, waiting on lucian,
  waiting on release, with a link to its ping), open / done counts and agent crashes today. A channel
  where two or more lists claim the checklist and the owner hasn't picked a driver shows `contested` with
  their creators, and no list until he does
- `C` opens on the "waiting on you" queue: every row that needs you (open asks first, the ask manager's
  conversation asks among them, then contested lists and people's mentions and DMs), each with its channel,
  who, when, the one-liner and its thread's last 3 messages (an fyi ask is listed last and not counted); an ask shows its choices, and a digit reacts
  with one. `⏎` opens the row's thread at its message (`i` to answer); `Backspace` comes back to the
  queue. `c` flips to the cockpit and back. `z` on an ask puts it on ice: type why, `⏎`. It leaves the list, the counts
  and the tab's flag for 7 days, or until the day the reason ends with (`waiting on legal until Friday`; also
  `tomorrow`, `Jan 8`, `2027-01-08`, `3 days`; back at 9:00 local, at most 59 days after it was asked). It stays open, under "On ice (N)" at the bottom with
  its reason and day; `⏎` and the digits work there, and `z` takes it off ice at once.
- One 👍 is enough (both apps, `core/src/reach.rs`): on an ask about the "New big item" message of a still proposed big item, your 👍 goes on
  that message too, and the row says so first (`👍 also approves the big item: …`). A row about a merge card only you can approve has an `approve merge`
  choice, under the change's title, that puts the 👍 on the card itself. An ask with several questions, or one that only mentions a big item, keeps its 👍.
- The cockpit (`C` then `c`): the private #control channel's notes (`buzz control publish`, one per topic, day
  and source; the newest wins (asks excepted: each stays open until its own close rule closes it), a missing
  day is a gap). The overview is an ops cockpit: open requests on
  top with their vote keys (a digit votes the picked request, or the only one), a tile per topic (status
  color: ok green, warn amber, page red, no note dim; the newest note's first line; a 14-day sparkline of
  the topic's key metric: hooks cost per useful call, converge held runs, fleet-audit problems, upgrade
  events, flow value per M tokens, else notes per day), then the newest hooks note's gauges (value, baseline, delta: green better,
  amber flag, red page; a flag is never green) and its seats. Tiles reflow down to 80 columns. `j` `k`
  move, `⏎` a request's note or a topic's days, `⏎` a day's note: its summary, images and details. hooks/1
  notes get the gauges, trend charts (one point per day, the baseline dashed), a hooks-alive strip, seats with dead hooks highlighted, agent types with their ⚑ flag
  and ramp by repo; flow/1 notes get value per M tokens, value per size point and size per M tokens stacked on one
  day axis (that source's notes, a null is a gap), then the items: size, value (`10 (bet 3)` when the bet differs),
  tokens and the item's own rates. Any other schema shows its JSON. A request shows its actions as `1`–`9` with votes and
  status: pressing one asks, then sends that reaction as your vote (only approvers', when it names any).
  `r` reloads. The channel is `control_channel` (`BUZZ_VIM_CONTROL_CHANNEL`), default #control
- `B` in a channel picks whose Claude subscription its agents spend: this channel, or (`Tab`) the default
  for every channel. Rows are "follow the default" (or each agent's owner) and the people the box offers;
  a pick the box no longer offers stays listed as "not offered". `⏎` reads the newest map from the relay,
  applies the change, signs it and publishes it (kind 30078 `d=buzz-subscription`); the aei reconciler
  takes it from an operator's key only and it applies at each session's next start. The status line's
  right end shows `sub <person>` or `sub <person> (default)`
- `q` or `Q` (or `^q`, which also works while writing) asks a quick question: a box that posts a new top-level message
  in #quick, starting with `[Q]` and @mentioning taskbot. Press `^q` again in the box to add the channel you're
  in (its name, id, link and latest 30 messages' ids) so taskbot can read it; again takes it off. A DM or
  private channel never goes along. `Esc` keeps
  the text for next time. The answer comes in that message's thread in #quick. If there is no #quick channel
  it says so; buzz-vim never makes one
- `s` pick which sections become tabs (`m` there moves the current channel into the section under the cursor, the same
  move Desktop makes), `R` reload them from the relay
- `^v` paste an image or file from the clipboard; dropping a file does the same. Either way a box shows what it
  found and where it goes (`<relay>/upload`), and nothing uploads until you press `y`.
- Links: click one, or press `f` and type the letter on its chip. A `buzz://` message link opens here: its
  channel's tab, or an extra tab at the end when the channel isn't in your sections (it goes away when you
  leave it). Links marked 🐝 (pr, issue, repo) open in Buzz Desktop, and web links in your browser.
  `⌫` or `^o` goes back to where you were, as many steps as you followed.
  Code blocks get a chip too: picking one copies the code.
- `o` open the selected image full screen (`←` `→` page through the images, `Esc` closes), `^c` quit

## iPhone

The iPhone app (`ios/`, on the same core through `ffi/`) shows each channel's mode in its tab chip the way
the terminal does: 🧠 ideating, 🚀 running, nothing when off, flashing to 🚩 when the channel needs you or to
📣 for a person's @mention or DM (🚩 outranks 📣; off channels and DMs hold a steady 📣); an open ask above fyi flags its
source channel's chip until it closes. Running chips show
no unread count. Tab 0 is gone: every channel's status line carries ⚑ N, the number of flagged tabs, and
tapping it opens the next flagged one, oldest first and round again, as `!` does. The mode button at the top, beside the online line, is
the `M` picker: ideating, running (posts the go, then flips the header to running with it; a channel with no list asks a bot for one) or off, set at once.

Q is the button at the top right, beside the online line. It opens the same Q as the terminal's (the same
core function builds the message): a new top-level message in #quick, starting with `[Q]` and @mentioning
taskbot. Tap the Q chip in the sheet to add the channel you're in, unless it is a DM or private (its
name, id, link, open thread and latest 30 messages' ids); tap it again to take that off. Closing the sheet keeps the text. Send lands you in
the new thread in #quick, where the answer comes.

The control chip, last in the tab row after routing, is the terminal's cockpit (`C` then `c`) in the same
ops-cockpit style, from the same core: every open request on top in an amber card (hurting asks first, then
newest first, fyi asks last; the terminal shows the first 3), each headed by its topic (an ask by its channel's
name) with what it asks, how to answer (a tap opens the message the ask came from, in the channel or its thread; any other request's note) and a button per declared action (outlined, filled once you have voted it; a tap reacts with that action's emoji, which is the vote; a dim button says why you can't vote it; for a second after a vote, or after the buttons moved, a tap votes nothing, so a double tap can't answer the next ask),
a tile per topic (status color and glyph, the worst note's line, a 14-day sparkline of the topic's key
metric), the newest hooks note's gauges (value, baseline, delta in its tone, 14 days) and its seats. A tile
opens the topic's days, a day its note (the hooks note has its status by day, gauges, trend charts and
tables; any other schema shows its details as JSON). Long details, like long messages in a channel, are
shortened; tap "shortened · show all" for the whole text in a sheet. Pull down to read #control again.
Tap Ice (❄) under an ask to set it aside with a reason, typed or dictated, as `z` does in the
terminal: off the list and the badge, into "On ice" under the open requests, where "Take off ice" puts it back.

After the app dies while open (a crash, a hang, a jetsam kill), the next launch skips restoring
the last tab and open threads. That launch, and one after a core panic or a MetricKit report, posts a crash
report (a summary plus its JSON) to #buzz-vim-ios-crash before the sync starts. iOS ending it in the background, also when only a push had woken
it there, is no death. One at launch, before it is active, is left to MetricKit, and the next launch restores the
same tab and threads. The report names no
channel or person: the breadcrumbs log a tab as its kind and the start of its id, and quoted text in a
panic is replaced by its length. Only a logged-in member of that channel gets one through; for anyone
else the relay refuses it, quietly, once a session. Until the relay accepts it, the report waits in
Files > On My iPhone > Buzz Vim > crash (the newest 10 are kept).

Closed, it gets real pushes through upstream Buzz's push (`buzz-push-v1`): the phone enrolls its APNs token
with the push gateway (`Push.gateway` in `ios/App/Push.swift`, App Attest), delegates to the relay's push
key, and publishes a lease (kind 30350, encrypted to the relay) for one thing only: the watcher's messages
that @mention you. @mentions and DMs from anyone else never push. The push itself says nothing;
the notification extension fetches the message and shows it: a watcher ping starting `Your turn:` or
`Dropped out:` is titled `Your turn · #channel` or `Dropped out · #channel`, an ask's ping starting `Ask:`
`Ask · #channel`, anything else `#channel · who`. The lease follows the
watcher's keys, renews while the app runs, and goes on logout (a logout offline finishes at the next
launch or foreground: the gateway forgets the relay key, and no new lease goes out before that). It needs a relay that advertises `buzz-push-v1` in its NIP-11.

Asks also come to the phone from aei's own sender (`host/ask-push.py` on infra-box, its own APNs key, topic
`com.lucianhymer.buzzvim`), the alert half that used to be the separate Buzz Alerts app (folded in
2026-12-09):
- A Live Activity and Dynamic Island (`ios/AlertsWidget`, the `AlertsWidget` extension), up only while a hurting
  ask is open: "Prod hurting" in red, no buttons, and under it the newest hurting ask's line (content-state
  `{level, count, latest}`; `count` is how many hurt, shown in the island; `latest` at most two lines); tapping
  it opens the app on the Control chip (`buzzvim://control`, the app's URL scheme). Past the stale-date the sender sets on every start
  and update (now + 1 h, refreshed every 15 min while it runs) it turns grey and reads "Feed stale" without the ask's line, and the compact and minimal Dynamic Island show the stale glyph (exclamationmark.arrow.circlepath) instead of the count. The sender starts it with
  push-to-start and updates it on the activity's own token (topic
  `com.lucianhymer.buzzvim.push-type.liveactivity`).
- Time Sensitive alerts for hurting asks, no buttons: a tap opens the app on the Control chip, its open
  requests on top (lucian 5a32d06c). They carry `ask` and
  `push_id`; that is how the notification extension tells them from the gateway's content-free wakes.
  For these it changes nothing and posts the delivery receipt.
- One ordinary alert for new waiting asks (`ask`, `level: waiting`, no receipt): a tap opens the Control chip, and
  while the app is open it goes to Notification Center only. An fyi ask sends none.
- The icon's badge, the OPEN REQUESTS count (fyi asks and an offered upgrade too): ask-push pushes it, silently when
  only the count moved, and the app sets it itself while it is open and has just read #control (`openRequestCount`).
- The app posts its tokens (APNs device token, push-to-start, the live activity's) and the extension its
  receipts as `json alert-app` messages in #buzz-alerts-app (`ALERT_APP_CHANNEL` in `ios/project.yml`,
  the sender's `ASK_PUSH_CHANNEL`), signed by the logged-in key. The device token is the same one enrolled
  with the gateway; both senders push to it.
- The open asks are the Control chip's open requests. An ask is open until your reaction (any emoji: one of
  its actions' names the outcome, any other closes it `answered`), a `buzz control close` in its #control
  thread (its author, or the agent working its channel: any #control member, lucian 9041371a; a hurting one only
  its author, the watcher or you), or ask-watch's
  stale sweep (its `["ask-relayed", "stale"]` mark) closes it; no plain reply closes one, yours included. A closed one
  no longer flags or shows there, nor in the ask topic's days (`needs.rs`, `control.rs`, the sender's
  `Board.open_asks`).
`ios/run-sim.sh` with `BUZZ_ALERTS_DEMO=1` runs the Live Activity locally on the simulator (hurting,
then ended 30 s later): `simctl push` can't start one.

## Operator loop settings

In `buzz-vim/config.json` (or the env var):

- `owner` (`BUZZ_VIM_OWNER`): who may edit any checklist record besides its creator, and who picks the
  driving list when two claim a channel. Default lucian.
- `watcher` (`BUZZ_VIM_WATCHER`, comma separated; in config.json a list or a comma-separated string): the
  watcher's pubkeys; its state counts only from these. Default the watcher seat (`d84ddba9…`). A value of
  another type is ignored with a warning, and the default used.
- `control_channel` (`BUZZ_VIM_CONTROL_CHANNEL`): the channel id the Control view (`C`) reads, default
  #control (`ee7289a1-…`).
- `subscription_operators` (`BUZZ_VIM_SUB_OPERATORS`, comma separated): whose `B` map counts, default
  lucian (`5c017fc7…`), the same default as the box's reconciler. `subscription_publishers`
  (`BUZZ_VIM_SUB_PUBLISHERS`): who may publish the people list and the Claude usage records, default the box's poster key
  (`f708a2af…`). Keys are 64 lowercase hex; any other value is ignored with a warning.
- `quick_channel` (`BUZZ_VIM_QUICK_CHANNEL`), default `quick`, and `quick_agent` (`BUZZ_VIM_QUICK_AGENT`),
  default `taskbot`: where Q posts and who it @mentions.

## Development

`./scripts/green.sh` is the gate: `cargo fmt --check`, clippy with `-D warnings`, tests.
`tools/drive.py` drives the real binary in a fake terminal (needs `pyte`); set `BUZZ_VIM_IMAGES=halfblocks`
there, because the fake terminal can't answer image-protocol queries.

## License

MIT. See [LICENSE](LICENSE).
