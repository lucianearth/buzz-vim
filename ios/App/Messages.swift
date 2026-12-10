import OSLog
import SwiftUI
import UIKit

struct ChannelView: View {
    let client: Client
    let channel: String
    /// A thread is open over it (the page keeps it underneath): no heal,
    /// so going back finds it where it was.
    var covered = false
    let openThread: (String) -> Void
    @Environment(Model.self) private var model
    @Environment(\.theme) private var theme
    @State private var edges = Edges()
    @State private var fling = Fling()
    @State private var full: FullOf?
    @State private var viewer: Viewer?
    /// The row at the bottom of the screen, kept there as rows are measured.
    @State private var position = ScrollPosition(idType: String.self)

    var body: some View {
        let _ = model.version
        let tl = client.timeline(channel: channel)
        ScrollView {
            // Lazy: a plain VStack drew every row, off screen too, and
            // #control took 2.9 GB in the simulator (build 48 died at
            // launch). A LazyVStack guesses the height of rows it hasn't
            // drawn, so its content height and every offset past the
            // drawn rows are guesses too. So nothing here scrolls to an
            // edge or an offset: every jump names a row (see RowJump), and
            // StayDown puts the list back on a row if it ever shows none.
            LazyVStack(alignment: .leading, spacing: 22) {
                if tl.hasMore {
                    ProgressView()
                        .frame(maxWidth: .infinity)
                        .onScrollVisibilityChange { seen in
                            if seen { client.loadOlder(channel: channel) }
                        }
                        .id(RowJump.more)
                }
                if !tl.loaded {
                    Text("loading…")
                        .font(.small)
                        .foregroundStyle(theme.muted)
                }
                ForEach(tl.messages, id: \.id) { m in
                    MessageRow(client: client, channel: channel, message: m, showReplies: true,
                               latest: m.id == tl.latest,
                               showFull: { full = FullOf(client, channel: channel, id: $0) },
                               showImages: { viewer = $0 })
                        .equatable()
                        .contentShape(Rectangle())
                        .onTapGesture(count: 2) { client.thumbsUp(target: m.id) }
                        .onTapGesture { if !m.system { openThread(m.id) } }
                        .id(m.id)
                }
                if !tl.working.isEmpty {
                    Working(names: tl.working)
                        .id(RowJump.working)
                }
            }
            .scrollTargetLayout()
            .padding(.horizontal, 22)
            .padding(.top, 6)
            .background(FlingStop(fling: fling))
        }
        // Opens at the bottom; a short channel sits at the bottom. The
        // first offset is a guess, so onAppear names the last row too.
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(.bottom, for: .alignment)
        // Not .bottom for size changes (the plain defaultScrollAnchor
        // sets that too): it pins the offset to the bottom of a content
        // height that is a guess until every row is measured. On
        // #control, with its tall rows, the guess is off by screens. The
        // row at the bottom of the screen holds the place instead, and
        // the box changing height is handled by StayDown (in RowScroll).
        .modifier(RowScroll(name: channel, tl: tl, position: $position, edges: $edges, fling: fling,
                            watch: !covered))
        // Older messages came in above while you were up there: keep
        // the row that was on top, instead of landing on the oldest one
        // loaded. At the bottom (a page loading as the channel opens)
        // the bottom anchor keeps you where you were.
        .onChange(of: tl.messages.first?.id) { old, _ in
            guard !edges.bottom, let old, tl.messages.contains(where: { $0.id == old }) else { return }
            // Not back to the spinner by a re-scroll of ↑ still pending.
            RowJump.to(old, anchor: .top, position: $position, fling: fling, again: false)
        }
        // The bell key landed here: that message at the top.
        .onChange(of: model.scrollTarget?.id) { _, _ in scrollToTarget() }
        .onAppear { scrollToTarget() }
        .overlay(alignment: .bottomLeading) { BellButton() }
        .overlay(alignment: .bottom) { JumpChip() }
        .safeAreaInset(edge: .bottom) {
            ComposeBar(client: client, channel: channel, root: nil, hint: "write…")
        }
        .modifier(Covers(client: client, full: $full, viewer: $viewer))
    }

    private func scrollToTarget() {
        guard let t = model.scrollTarget, t.channel == channel else { return }
        model.scrollTarget = nil
        // After a tab swipe settles, and again.
        RowJump.land(t.id, after: [0.3, 0.6, 0.9], position: $position, fling: fling)
    }
}

/// Scrolling a lazy list by a row's id. Never by an edge or an offset: the
/// bottom edge of a LazyVStack is where its guessed content height ends,
/// and an offset there can sit past the rows it has drawn, a blank screen.
enum RowJump {
    static let more = "more"
    static let working = "working"

    /// The top row: the "loading older" spinner while there is more, so
    /// ↑ still loads the page above.
    static func first(_ tl: Timeline) -> String? {
        tl.hasMore ? more : tl.messages.first?.id
    }

    /// The bottom row: "thinking…" while an agent works.
    static func last(_ tl: Timeline) -> String? {
        tl.working.isEmpty ? tl.messages.last?.id : working
    }

    /// Without an animation: an animated jump over rows not drawn yet
    /// runs to a guessed offset, and the rows measured on the way move
    /// the target under it.
    static func now(_ body: () -> Void) {
        var t = Transaction()
        t.disablesAnimations = true
        withTransaction(t, body)
    }

    /// To `id` at once, and (`again`) twice more as the rows drawn on
    /// arrival get measured, unless a finger has taken the list or another
    /// jump (`fling.jumps`) has been made by then.
    static func to(_ id: String, anchor: UnitPoint, position: Binding<ScrollPosition>, fling: Fling,
                   again: Bool = true) {
        fling.stop()
        fling.jumps += 1
        let n = fling.jumps
        now { position.wrappedValue.scrollTo(id: id, anchor: anchor) }
        guard again else { return }
        for delay in [0.15, 0.4] {
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) {
                if fling.busy || fling.jumps != n { return }
                now { position.wrappedValue.scrollTo(id: id, anchor: anchor) }
            }
        }
    }

    /// A new last row (`old` the last before). At the bottom, it slides
    /// in: a short way, over drawn rows. From further up, or the first
    /// rows loading, a jump.
    static func follow(_ tl: Timeline, old: String?, atBottom: Bool, position: Binding<ScrollPosition>,
                       fling: Fling) {
        guard let id = last(tl) else { return }
        if old != nil, atBottom {
            fling.jumps += 1
            withAnimation(.easeOut(duration: 0.2)) { position.wrappedValue.scrollTo(id: id, anchor: .bottom) }
        } else {
            to(id, anchor: .bottom, position: position, fling: fling)
        }
    }

    /// The bell key's message at the top, once after each delay: the first
    /// jump lands on guessed heights. By id, without an animation: an
    /// animated jump over rows not drawn yet ends on a guessed offset.
    /// Each one cancels re-scrolls still pending from an earlier jump (to
    /// the last row, as the first rows load). Not while a finger has the list.
    static func land(_ id: String, after delays: [Double], position: Binding<ScrollPosition>, fling: Fling) {
        for delay in delays {
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) {
                if fling.busy { return }
                to(id, anchor: .top, position: position, fling: fling, again: false)
            }
        }
    }
}

/// Is the list at its top, at its bottom? Near enough counts.
struct Edges: Equatable {
    var top = true
    var bottom = true

    init() {}

    /// From the visible rect, in content coordinates: the inset math was
    /// off by the compose bar, so at the bottom it still read "away".
    init(_ g: ScrollGeometry) {
        top = g.visibleRect.minY <= 80
        bottom = g.visibleRect.maxY >= g.contentSize.height - 80
    }
}

/// The scroll wiring a channel and a thread share, so a fix to it lands
/// once: the row-id scroll position, the list's edges, StayDown (stay at
/// the bottom, heal a blank list), opening on the last row once, following
/// a new last row, and ↑/↓ by row id (EdgeButtons).
struct RowScroll: ViewModifier {
    let name: String
    let tl: Timeline
    @Binding var position: ScrollPosition
    @Binding var edges: Edges
    let fling: Fling
    /// Where the scroll position holds the list: its bottom row, or the
    /// top one (a thread opened on a reply by the bell key).
    var held: UnitPoint = .bottom
    /// Open on the last row, follow new ones and stay down. Not for a
    /// thread the bell key opened on a reply: it stays on that reply.
    var follow = true
    /// Heal it: false while it is hidden under a thread.
    var watch = true
    /// Put on its last row once: a pager page comes back into range with
    /// its place kept, and onAppear runs again.
    @State private var opened = false

    func body(content: Content) -> some View {
        content
            .scrollPosition($position, anchor: held)
            .scrollDismissesKeyboard(.interactively)
            .onScrollGeometryChange(for: Edges.self, of: Edges.init) { _, now in edges = now }
            .modifier(StayDown(name: name, fling: fling, on: follow, rows: !tl.messages.isEmpty, watch: watch) {
                jump(RowJump.last(tl), .bottom, again: false)
            } heal: { to in
                switch to {
                case .kept: jump(position.viewID(type: String.self) ?? RowJump.last(tl), held)
                case .first: jump(RowJump.first(tl), .top)
                case .last: jump(RowJump.last(tl), .bottom)
                }
            })
            .onAppear {
                guard !opened, follow else { return }
                opened = true
                jump(RowJump.last(tl), .bottom, again: false)
            }
            .onChange(of: tl.messages.last?.id) { old, _ in
                guard follow else { return }
                RowJump.follow(tl, old: old, atBottom: edges.bottom, position: $position, fling: fling)
            }
            .overlay(alignment: .bottomTrailing) {
                // By id, not by edge: the edges are where the guessed
                // content height ends.
                EdgeButtons(edges: edges) { top in
                    jump(top ? RowJump.first(tl) : RowJump.last(tl), top ? .top : .bottom)
                }
            }
    }

    private func jump(_ id: String?, _ anchor: UnitPoint, again: Bool = true) {
        guard let id else { return }
        RowJump.to(id, anchor: anchor, position: $position, fling: fling, again: again)
    }
}

/// At the bottom, stay at the bottom: `down` scrolls to the last row by its
/// id, which draws it, rather than to a guessed offset. When the list's box
/// changed height (the keyboard, the compose box growing, the pager) and
/// you were near the bottom; when the content changed height (the last row
/// grew, rows measured) and you were right at it. Not while a finger or a
/// fling moves the list: a row measured as you scroll up must not pull you
/// back down, and dragging the keyboard down shrinks the box under you.
///
/// And never blank: scrolled past the content, or no row on screen while
/// there are rows, for a quarter second with no finger on the list, `heal`
/// puts it back on a row by id (see Blank).
struct StayDown: ViewModifier {
    let name: String
    let fling: Fling
    var on = true
    /// The list has rows to show.
    var rows = true
    /// Heal it: false while it is hidden under a thread.
    var watch = true
    let down: () -> Void
    let heal: (_ to: Heal) -> Void
    @State private var blank = Blank()

    /// Where a heal goes: the row the list was holding (its scroll
    /// position), else the first or the last row.
    enum Heal { case kept, first, last }

    private struct Box: Equatable {
        var bottom: Bool
        /// Right at the bottom, not just near it.
        var end: Bool
        var height: CGFloat
        var content: CGFloat
        /// Scrolled past the content: nothing on screen to draw.
        var past: Bool
        /// Past it upwards, above the first row.
        var above: Bool

        init(_ g: ScrollGeometry) {
            bottom = Edges(g).bottom
            end = g.visibleRect.maxY >= g.contentSize.height - 4
            height = g.containerSize.height - g.contentInsets.top - g.contentInsets.bottom
            content = g.contentSize.height
            above = g.visibleRect.maxY < 0
            past = g.visibleRect.minY > g.contentSize.height || above
        }
    }

    func body(content: Content) -> some View {
        // The latest closures: a heal a quarter second from now must aim
        // at the rows as they are then.
        let _ = blank.set(name: name, fling: fling, rows: rows && watch, heal: heal)
        content
            .onScrollGeometryChange(for: Box.self, of: Box.init) { old, now in
                if now.past != old.past {
                    scrollLog.info("\(name, privacy: .public): past the content \(now.past)")
                }
                blank.past = now.past
                blank.above = now.above
                blank.watch()
                let box = old.bottom && old.height != now.height
                let grew = old.end && old.content != now.content
                guard on, box || grew else { return }
                if fling.busy { return }
                scrollLog.debug("\(name, privacy: .public): box \(Double(old.height)) -> \(Double(now.height)), content \(Double(old.content)) -> \(Double(now.content)), staying down")
                down()
            }
            // Any part of a row counts: a row taller than the screen is
            // never half on it.
            .onScrollTargetVisibilityChange(idType: String.self, threshold: 0.01) { ids in
                let none = ids.isEmpty
                if none != blank.none {
                    scrollLog.info("\(name, privacy: .public): no row on screen \(none)")
                }
                blank.none = none
                blank.watch()
            }
            .onChange(of: rows && watch) { _, _ in blank.watch() }
            // Its page swiped into view in the tab pager: look again.
            .onScrollVisibilityChange(threshold: 0.5) { _ in blank.watch() }
    }
}

/// StayDown's blank watch. A class, so a check a quarter second later
/// reads the list as it is then. It cannot loop: three heals per blank
/// (the row it held, then the near end, then the other end), six in any
/// ten seconds, then it logs that it gave up and waits for rows again.
private final class Blank {
    private var name = ""
    private var fling: Fling?
    private var heal: (StayDown.Heal) -> Void = { _ in }
    private var rows = false
    var past = false
    var above = false
    /// No row on screen.
    var none = false
    /// Bumped when rows show again: checks of the old blank stop.
    private var episode = 0
    private var pending = false
    private var tries = 0
    private var waits = 0
    private var gaveUp = false
    private var heals: [Date] = []

    private var stuck: Bool { rows && (past || none) }

    func set(name: String, fling: Fling, rows: Bool, heal: @escaping (StayDown.Heal) -> Void) {
        self.name = name
        self.fling = fling
        self.rows = rows
        self.heal = heal
    }

    func watch() {
        guard stuck else {
            if tries > 0 {
                scrollLog.info("\(self.name, privacy: .public): rows back after \(self.tries) heal(s)")
            }
            if pending || tries > 0 || waits > 0 || gaveUp { episode += 1 }
            pending = false
            tries = 0
            waits = 0
            gaveUp = false
            return
        }
        // A new look, on a new event: the minute of waiting starts over.
        if !pending {
            waits = 0
            later(episode)
        }
    }

    private func later(_ e: Int) {
        pending = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in self?.check(e) }
    }

    private func check(_ e: Int) {
        guard e == episode else { return }
        pending = false
        guard stuck, !gaveUp else { return }
        // A finger or a fling on the list, or its page is off screen:
        // look again, for a minute at most.
        if let f = fling, f.busy || !f.onScreen {
            if waits < 240 {
                waits += 1
                later(e)
            }
            return
        }
        let now = Date()
        heals.removeAll { now.timeIntervalSince($0) > 10 }
        guard tries < 3, heals.count < 6 else {
            gaveUp = true
            scrollLog.error("\(self.name, privacy: .public): still blank after \(self.tries) heal(s), \(self.heals.count) in 10 s: gave up")
            return
        }
        tries += 1
        heals.append(now)
        let to: StayDown.Heal
        switch tries {
        case 1: to = .kept
        case 2: to = above ? .first : .last
        default: to = above ? .last : .first
        }
        scrollLog.info("\(self.name, privacy: .public): healing (\(self.past ? "past the content" : "no row on screen", privacy: .public)), try \(self.tries), to the \(String(describing: to), privacy: .public) row")
        heal(to)
        // And look again once the jump has landed.
        later(e)
    }
}

let scrollLog = Logger(subsystem: "com.lucianhymer.buzzvim", category: "scroll")

/// Round ↑ and ↓ at the side of a list, each while you are away from that
/// end. The status-bar tap can't do it: there is a list per tab.
struct EdgeButtons: View {
    let edges: Edges
    let go: (_ top: Bool) -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(spacing: 10) {
            if !edges.top { button("arrow.up") { go(true) } }
            if !edges.bottom { button("arrow.down") { go(false) } }
        }
        .padding(.trailing, 14)
        .padding(.bottom, 10)
        .animation(.easeOut(duration: 0.15), value: edges)
    }

    private func button(_ symbol: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(theme.text)
                .frame(width: 38, height: 38)
                .background(theme.idle, in: Circle())
                .overlay(Circle().stroke(theme.rule, lineWidth: 1))
        }
        .transition(.opacity)
    }
}

/// The bell, round at the bottom left of a list: the newest activity in
/// this tab.
struct BellButton: View {
    @Environment(\.nav) private var nav
    @Environment(\.theme) private var theme

    var body: some View {
        Button { nav.bell() } label: {
            Image(systemName: "bell.badge")
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(theme.text)
                .frame(width: 38, height: 38)
                .background(theme.idle, in: Circle())
                .overlay(Circle().stroke(theme.rule, lineWidth: 1))
        }
        .padding(.leading, 14)
        .padding(.bottom, 10)
    }
}

/// ↰ at the bottom centre while a jump (a link, the bell, a Needs you row)
/// can be undone: tap goes back one, hold lists the chain to pick from.
struct JumpChip: View {
    @Environment(\.nav) private var nav
    @Environment(\.theme) private var theme

    var body: some View {
        if !nav.jumps.isEmpty {
            Menu {
                // Top to bottom as written, oldest first, so the last
                // place sits nearest the chip.
                ForEach(Array(nav.jumps.enumerated()).reversed(), id: \.offset) { i, name in
                    Button(name) { nav.back(i + 1) }
                }
            } label: {
                Image(systemName: "arrow.uturn.backward")
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(theme.text)
                    .frame(width: 38, height: 38)
                    .background(theme.idle, in: Circle())
                    .overlay(Circle().stroke(theme.rule, lineWidth: 1))
            } primaryAction: {
                nav.back(1)
            }
            .menuOrder(.fixed)
            .padding(.bottom, 10)
            .transition(.opacity)
        }
    }
}

/// The list's UIScrollView, to stop a fling: while one runs, SwiftUI's
/// scrollTo is overridden by it and the top/bottom buttons go nowhere.
final class Fling {
    weak var view: UIScrollView?
    /// Jumps made: a re-scroll still pending from an older one stands down.
    var jumps = 0

    /// A finger on the list, or a fling still running.
    var busy: Bool {
        guard let v = view else { return false }
        return v.isTracking || v.isDragging || v.isDecelerating
    }

    /// Mostly inside the window: a neighbour page of the tab pager is not.
    /// Unknown (no view found yet) counts as on screen.
    var onScreen: Bool {
        guard let v = view else { return true }
        guard let w = v.window else { return false }
        let r = v.convert(v.bounds, to: w)
        return r.intersection(w.bounds).width > r.width / 2
    }

    func stop() {
        guard let v = view, v.isDecelerating || v.isDragging else { return }
        v.setContentOffset(v.contentOffset, animated: false)
    }
}

/// Put inside a ScrollView's content: finds that UIScrollView for `fling`.
struct FlingStop: UIViewRepresentable {
    let fling: Fling

    func makeUIView(context: Context) -> UIView {
        let v = Finder()
        v.found = { [weak fling] in fling?.view = $0 }
        v.isUserInteractionEnabled = false
        return v
    }

    func updateUIView(_ v: UIView, context: Context) {}

    final class Finder: UIView {
        var found: ((UIScrollView) -> Void)?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            var s = superview
            while let v = s, !(v is UIScrollView) { s = v.superview }
            if let sv = s as? UIScrollView { found?(sv) }
        }
    }
}

/// "taskbot thinking…" under the last message while an agent answers.
struct Working: View {
    let names: [String]
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: 7) {
            Pulse(color: theme.live, on: true)
            Text(names.joined(separator: ", ") + " thinking…")
                .font(.small)
                .foregroundStyle(theme.muted)
        }
    }
}

/// Equatable so a redraw of the list (the 1 s tick while an agent works)
/// skips rows whose message hasn't changed.
struct MessageRow: View, Equatable {
    static func == (a: MessageRow, b: MessageRow) -> Bool {
        a.message == b.message && a.showReplies == b.showReplies && a.latest == b.latest
    }

    let client: Client
    /// The channel, and the thread this row sits in (nil: the channel
    /// itself, so a reply starts a thread under the row).
    let channel: String
    var root: String?
    let message: Message
    let showReplies: Bool
    /// The newest activity here: marked so it's easy to find.
    var latest = false
    /// Over the list, not the row ([`Covers`]): a shortened message whole,
    /// by id; the message's images full screen.
    var showFull: (String) -> Void = { _ in }
    var showImages: (Viewer) -> Void = { _ in }
    @Environment(\.theme) private var theme
    @Environment(Model.self) private var model

    var body: some View {
        let m = message
        if m.system {
            Text(plainSystem(m))
                .font(.small)
                .foregroundStyle(theme.faint)
        } else {
            VStack(alignment: .leading, spacing: 4) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    HStack(alignment: .firstTextBaseline, spacing: 4) {
                        Text(m.authorName)
                            .font(.name)
                            .foregroundStyle(theme.ink(m.author))
                        // The agent's Claude model (taskbot · fable).
                        if !m.model.isEmpty {
                            Text("· \(m.model)")
                                .font(.stamp)
                                .foregroundStyle(theme.muted)
                        }
                    }
                    Text(stamp(m.at))
                        .font(.stamp)
                        .foregroundStyle(theme.muted)
                    if m.edited {
                        Text("edited").font(.stamp).foregroundStyle(theme.faint)
                    }
                    if latest {
                        HStack(spacing: 4) {
                            Circle().fill(theme.accent).frame(width: 6, height: 6)
                            Text("latest").font(.stamp)
                        }
                        .foregroundStyle(theme.accent)
                    }
                }
                ForEach(Array(m.segments.enumerated()), id: \.offset) { _, s in
                    switch s {
                    case let .text(text):
                        Text(rich(text, mentions: m.mentionNames, theme: theme,
                                  label: { client.linkLabel(url: $0) },
                                  desktop: { client.opensInDesktop(url: $0) }))
                            .font(.text)
                            .lineSpacing(3)
                            .fixedSize(horizontal: false, vertical: true)
                    case let .code(lang, body):
                        CodeBlock(lang: lang, code: body)
                    case .pqRequest, .pqMessage:
                        PqCard(client: client, segment: s, message: m, channel: channel,
                               root: root ?? m.id)
                    }
                }
                // Rust cut a long message short (ffi `clip`): drawn whole,
                // one tab of them took gigabytes.
                if m.shortened {
                    ShowAll { showFull(m.id) }
                }
                let images = m.media.filter { $0.mime.hasPrefix("image/") || $0.mime.isEmpty }
                ForEach(Array(images.enumerated()), id: \.offset) { i, x in
                    RelayImage(client: client, url: x.url, width: x.width, height: x.height)
                        .frame(maxHeight: 260)
                        .clipShape(RoundedRectangle(cornerRadius: 12))
                        .onTapGesture { showImages(Viewer(urls: images.map(\.url), start: i)) }
                }
                if m.state == .failed {
                    Text("not sent · tap to send again")
                        .font(.small)
                        .foregroundStyle(theme.badge)
                        .onTapGesture { client.retry(id: m.id) }
                        .contextMenu {
                            Button("Send again") { client.retry(id: m.id) }
                            Button("Discard, keep the text", role: .destructive) {
                                if let t = client.discard(id: m.id) {
                                    model.takeBack(id: m.id, text: t)
                                }
                            }
                        }
                }
                if !m.reactions.isEmpty {
                    HStack(spacing: 6) {
                        ForEach(m.reactions, id: \.emoji) { r in
                            Text("\(r.emoji) \(r.count)")
                                .font(.text)
                                .foregroundStyle(theme.text)
                                .padding(.horizontal, 11)
                                .padding(.vertical, 6)
                                .background(r.mine ? theme.idle : theme.card, in: RoundedRectangle(cornerRadius: 10))
                                .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.rule, lineWidth: 1))
                        }
                    }
                    .padding(.top, 4)
                }
                if showReplies && m.replyCount > 0 {
                    ReplyLine(client: client, message: m)
                        .padding(.top, 4)
                }
            }
            .opacity(m.state == .sending ? 0.55 : 1)
        }
    }

    private func plainSystem(_ m: Message) -> String {
        let t = m.segments.compactMap { s -> String? in
            if case let .text(text) = s { return text }
            return nil
        }.joined(separator: " ")
        return "\(m.authorName) " + t.trimmingCharacters(in: CharacterSet(charactersIn: "_"))
    }
}

/// Something shortened, whole, for the "show all" sheet (FullSheet): its
/// text fetched once, on the tap (the list or page doesn't carry it), not
/// on every redraw of the sheet.
struct FullOf: Identifiable {
    let id: String
    let text: String

    /// A message (ffi `Message::shortened`).
    init(_ client: Client, channel: String, id: String) {
        self.id = id
        text = client.fullText(channel: channel, id: id) ?? ""
    }

    init(id: String, text: String) {
        self.id = id
        self.text = text
    }
}

/// Under something Rust cut short (a message, a control note's details):
/// the tap that opens it whole.
struct ShowAll: View {
    let tap: () -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        Text("shortened · show all")
            .font(.small)
            .foregroundStyle(theme.accent)
            .accessibilityAddTraits(.isButton)
            .onTapGesture(perform: tap)
    }
}

/// The "show all" sheet: a FullOf, whole, in a FullText.
struct FullSheet: ViewModifier {
    @Binding var full: FullOf?

    func body(content: Content) -> some View {
        content.sheet(item: $full) { f in
            FullText(text: f.text)
                .presentationDetents([.large])
                .presentationDragIndicator(.visible)
                .modifier(Themed())
        }
    }
}

/// What a row opens, presented by its list: a shortened message whole
/// (FullOf), its images full screen. Not on the row: a lazy list drops a
/// row that scrolls away (a new message scrolls to the end under the
/// sheet), and a presentation on a dropped row goes with it.
struct Covers: ViewModifier {
    let client: Client
    @Binding var full: FullOf?
    @Binding var viewer: Viewer?

    func body(content: Content) -> some View {
        content
            .fullScreenCover(item: $viewer) { v in
                ImagePager(client: client, viewer: v)
            }
            .modifier(FullSheet(full: $full))
    }
}

/// Under a message with replies: who replied, how many, how many you
/// haven't seen, who wrote the last one (when we hold it) and how long ago. Tapping the message
/// opens the thread.
struct ReplyLine: View {
    let client: Client
    let message: Message
    @Environment(\.theme) private var theme

    var body: some View {
        let m = message
        HStack(spacing: 8) {
            HStack(spacing: -6) {
                ForEach(m.repliers.reversed(), id: \.pubkey) { p in
                    Avatar(client: client, person: p, size: 22)
                }
            }
            (Text("\(m.replyCount) \(m.replyCount == 1 ? "reply" : "replies")")
                .foregroundStyle(m.newReplies > 0 ? theme.text : theme.muted)
             + Text(m.newReplies > 0 ? " (\(m.newReplies) new)" : "")
                .foregroundStyle(theme.badge)
             + Text(m.lastReplyAt > 0 ? " · " + last(m) : "")
                .foregroundStyle(theme.faint))
                .font(.small)
                .lineLimit(1)
        }
    }

    private func last(_ m: Message) -> String {
        m.lastReplyBy.isEmpty ? ago(m.lastReplyAt) : "last \(m.lastReplyBy) " + ago(m.lastReplyAt)
    }
}

/// A round face: their picture, or their initial in their color.
struct Avatar: View {
    let client: Client
    let person: Person
    let size: CGFloat
    @Environment(\.theme) private var theme

    var body: some View {
        Group {
            if person.picture.isEmpty {
                Text(person.name.prefix(1).uppercased())
                    .font(.system(size: size * 0.5, weight: .semibold))
                    .foregroundStyle(theme.onAccent)
                    .frame(width: size, height: size)
                    .background(theme.ink(person.name))
            } else {
                RelayImage(client: client, url: person.picture, width: 1, height: 1, fill: true,
                           maxPixels: Int(size * 3))
                    .frame(width: size, height: size)
            }
        }
        .clipShape(Circle())
        .overlay(Circle().stroke(theme.canvas, lineWidth: 2))
    }
}

/// "just now", "5m ago", "3h ago", "2d ago".
func ago(_ at: UInt64) -> String {
    let s = max(0, Int(Date().timeIntervalSince1970) - Int(at))
    switch s {
    case ..<60: return "just now"
    case ..<3600: return "\(s / 60)m ago"
    case ..<86_400: return "\(s / 3600)h ago"
    default: return "\(s / 86_400)d ago"
    }
}

/// A whole long message, as plain text. A UITextView lays out and draws
/// only what is on screen, where a SwiftUI Text draws all of it at once.
struct FullText: UIViewRepresentable {
    let text: String
    @Environment(\.theme) private var theme

    func makeUIView(context: Context) -> UITextView {
        let v = UITextView()
        v.isEditable = false
        v.isSelectable = true
        v.textContainerInset = UIEdgeInsets(top: 24, left: 18, bottom: 24, right: 18)
        return v
    }

    func updateUIView(_ v: UITextView, context: Context) {
        if v.text != text { v.text = text }
        v.font = UIFont(name: "FiraMono-Regular", size: 14) ?? .monospacedSystemFont(ofSize: 14, weight: .regular)
        v.textColor = UIColor(theme.text)
        v.backgroundColor = UIColor(theme.canvas)
    }
}

struct CodeBlock: View {
    let lang: String
    let code: String
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            if !lang.isEmpty {
                Text(lang).font(.tiny).foregroundStyle(theme.codeLabel)
                    .frame(maxWidth: .infinity, alignment: .trailing)
            }
            ScrollView(.horizontal, showsIndicators: false) {
                Text(code)
                    .font(.mono)
                    .foregroundStyle(theme.code)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: true, vertical: false)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.codeBg, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.rule, lineWidth: 1))
    }
}

private func formatter(_ setup: (DateFormatter) -> Void) -> DateFormatter {
    let f = DateFormatter()
    setup(f)
    return f
}

private let todayStamp = formatter { $0.timeStyle = .short }
private let weekStamp = formatter { $0.setLocalizedDateFormatFromTemplate("EEE j:mm") }
private let olderStamp = formatter { $0.setLocalizedDateFormatFromTemplate("MMM d") }

/// "9:41" today, "Mon 9:41" this week, "Oct 3" before that.
func stamp(_ at: UInt64) -> String {
    let d = Date(timeIntervalSince1970: TimeInterval(at))
    let cal = Calendar.current
    if cal.isDateInToday(d) {
        return todayStamp.string(from: d)
    } else if let days = cal.dateComponents([.day], from: d, to: Date()).day, days < 6 {
        return weekStamp.string(from: d)
    }
    return olderStamp.string(from: d)
}

private let detector = try? NSDataDetector(types: NSTextCheckingResult.CheckingType.link.rawValue)

/// Inline markdown, with bare URLs made tappable and @mentions in the accent.
/// `label` names a bare buzz:// link by where it goes, as the TUI does;
/// links `desktop` says Buzz Desktop opens get a 🐝, as Desktop shows them.
func rich(_ src: String, mentions: [String], theme: Theme,
          label: (String) -> String? = { _ in nil },
          desktop: (String) -> Bool = { _ in false }) -> AttributedString {
    let opts = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
    var a = (try? AttributedString(markdown: src, options: opts)) ?? AttributedString(src)
    a.foregroundColor = theme.text
    let plain = String(a.characters)

    func span(_ r: Range<String.Index>) -> Range<AttributedString.Index>? {
        let lo = plain.distance(from: plain.startIndex, to: r.lowerBound)
        let n = plain.distance(from: r.lowerBound, to: r.upperBound)
        guard lo + n <= a.characters.count else { return nil }
        let start = a.characters.index(a.startIndex, offsetBy: lo)
        let end = a.characters.index(start, offsetBy: n)
        return start..<end
    }

    // buzz:// links first: the data detector doesn't know the scheme.
    for m in plain.matches(of: #/buzz:\/\/[^\s<>()\[\]"']+/#) {
        var r = m.range
        while r.upperBound > r.lowerBound, ".,;:!?".contains(plain[plain.index(before: r.upperBound)]) {
            r = r.lowerBound..<plain.index(before: r.upperBound)
        }
        guard let url = URL(string: String(plain[r])), let s = span(r), a[s].link == nil else { continue }
        a[s].link = url
    }
    // Only links written with their scheme: the detector also takes file
    // names like lib.rs (.rs is a country) for web addresses.
    if let det = detector {
        let ns = NSRange(plain.startIndex..., in: plain)
        for match in det.matches(in: plain, range: ns) {
            guard let r = Range(match.range, in: plain), let url = match.url,
                  plain[r].hasPrefix("http://") || plain[r].hasPrefix("https://"),
                  let s = span(r), a[s].link == nil else { continue }
            a[s].link = url
        }
    }
    for run in a.runs where run.link != nil {
        a[run.range].foregroundColor = theme.link
        a[run.range].underlineStyle = Text.LineStyle.single
    }
    for name in Set(mentions) {
        var from = plain.startIndex
        while let r = plain.range(of: "@" + name, range: from..<plain.endIndex) {
            if let s = span(r) {
                a[s].foregroundColor = theme.accent
                a[s].font = Font.textBold
            }
            from = r.upperBound
        }
    }
    // Last, so the ranges above still match `plain`.
    var out = AttributedString()
    var prev: URL?
    for run in a.runs {
        let piece = AttributedString(a[run.range])
        if let url = run.link, url != prev, url.scheme == "buzz", desktop(url.absoluteString) {
            var bee = AttributedString("🐝 ", attributes: run.attributes)
            bee.underlineStyle = nil
            out.append(bee)
        }
        prev = run.link
        if let url = run.link, url.scheme == "buzz",
           String(piece.characters) == url.absoluteString,
           let l = label(url.absoluteString) {
            out.append(AttributedString(l, attributes: run.attributes))
        } else {
            out.append(piece)
        }
    }
    return out
}
