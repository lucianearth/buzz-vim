import OSLog
import SwiftUI

/// A thread, flat: the root, then the replies oldest first. It sits in
/// its channel's tab, under the tab row, with a bar on top that says where
/// you are; tapping the bar or the floating arrow bottom left goes back to
/// the channel.
struct ThreadView: View {
    let client: Client
    let route: Route
    let channelName: String
    /// Its tab is the one on screen (a neighbour page may be built early).
    let active: Bool
    let back: () -> Void
    @Environment(Model.self) private var model
    @Environment(\.theme) private var theme
    @State private var landed = false
    /// Put on its last row once (onAppear runs again as a pager page
    /// comes back into range).
    @State private var opened = false
    /// Row-id scroll position (see RowJump): every jump, StayDown and the
    /// heal go through it, and the bell key's reply lands here too.
    @State private var position = ScrollPosition(idType: String.self)
    @State private var edges = Edges()
    @State private var fling = Fling()
    @State private var full: FullOf?
    @State private var viewer: Viewer?

    var body: some View {
        let _ = model.version
        let tl = client.thread(channel: route.channel, root: route.root)
        VStack(spacing: 0) {
            ThreadBar(channel: channelName, root: tl.messages.first { $0.id == route.root }, back: back)
            GeometryReader { geo in
                ScrollView {
                    // Lazy, as the channel view: a thread can be as long.
                    // Scrolled by row ids only, as there (see RowJump).
                    LazyVStack(alignment: .leading, spacing: 22) {
                        ForEach(tl.messages, id: \.id) { m in
                            MessageRow(client: client, channel: route.channel, root: route.root, message: m,
                                       showReplies: false,
                                       latest: m.id == tl.latest,
                                       showFull: { full = FullOf(id: $0) }, showImages: { viewer = $0 })
                                .equatable()
                                .contentShape(Rectangle())
                                .onTapGesture(count: 2) { client.thumbsUp(target: m.id) }
                                .id(m.id)
                        }
                        if !tl.working.isEmpty {
                            Working(names: tl.working)
                                .id(RowJump.working)
                        }
                    }
                    .scrollTargetLayout()
                    .padding(.horizontal, 22)
                    .padding(.top, 4)
                    // A short thread starts under the header, not at the bottom.
                    .frame(minHeight: geo.size.height, alignment: .top)
                    .background(FlingStop(fling: fling))
                }
                // Opened on a reply by the bell key: hold the top, so a
                // keyboard the user brings up doesn't push the reply off screen.
                // Not for size changes, as in the channel view: the content
                // height is a guess until the rows are measured. The row at
                // the anchor holds the place, StayDown the bottom.
                .defaultScrollAnchor(route.focus == nil ? .bottom : .top, for: .initialOffset)
                .scrollPosition($position, anchor: route.focus == nil ? .bottom : .top)
                .scrollDismissesKeyboard(.interactively)
                .onScrollGeometryChange(for: Edges.self, of: Edges.init) { _, now in edges = now }
                .modifier(StayDown(name: "thread \(route.root)", fling: fling, on: route.focus == nil,
                                   rows: !tl.messages.isEmpty) {
                    jump(RowJump.last(tl), .bottom, again: false)
                } heal: { to in
                    let held: UnitPoint = route.focus == nil ? .bottom : .top
                    switch to {
                    case .kept: jump(position.viewID(type: String.self) ?? RowJump.last(tl), held)
                    case .first: jump(tl.messages.first?.id, .top)
                    case .last: jump(RowJump.last(tl), .bottom)
                    }
                })
                .overlay(alignment: .bottomTrailing) {
                    EdgeButtons(edges: edges) { top in
                        // By id, not by edge: the edges are where the
                        // guessed content height ends.
                        jump(top ? tl.messages.first?.id : RowJump.last(tl), top ? .top : .bottom)
                    }
                }
                .overlay(alignment: .bottomLeading) {
                    VStack(alignment: .leading, spacing: 0) {
                        BellButton()
                        Button(action: back) {
                            Image(systemName: "arrow.left")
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
                .overlay(alignment: .bottom) { JumpChip() }
                .onChange(of: tl.messages.last?.id) { old, _ in
                    // Opened on a reply by the bell key: stay on it.
                    guard route.focus == nil else { return }
                    if old != nil, edges.bottom, let id = RowJump.last(tl) {
                        fling.jumps += 1
                        withAnimation(.easeOut(duration: 0.2)) { position.scrollTo(id: id, anchor: .bottom) }
                    } else {
                        jump(RowJump.last(tl), .bottom)
                    }
                }
                // Not opened by the bell: the last row, by id (the first
                // offset is a guess).
                .onAppear {
                    guard !opened, route.focus == nil else { return }
                    opened = true
                    jump(RowJump.last(tl), .bottom, again: false)
                }
                // The bell key: the first new reply at the top, once it has
                // loaded, and again after the push settles.
                .onAppear { land(tl) }
                .onChange(of: tl.messages.count) { _, _ in land(tl) }
            }
        }
        .background(theme.canvas)
        .safeAreaInset(edge: .bottom) {
            ComposeBar(client: client, channel: route.channel, root: route.root, hint: "reply…")
        }
        .modifier(Covers(client: client, channel: route.channel, full: $full, viewer: $viewer))
        // Open (load, mark read) only while its tab is on screen.
        .onChange(of: active, initial: true) { was, now in
            if now {
                client.openThread(channel: route.channel, root: route.root)
            } else if was {
                client.closeThread(root: route.root)
                model.bump()
            }
        }
        .onDisappear {
            guard active else { return }
            client.closeThread(root: route.root)
            model.bump()
        }
    }

    private func jump(_ id: String?, _ anchor: UnitPoint, again: Bool = true) {
        guard let id else { return }
        RowJump.to(id, anchor: anchor, position: $position, fling: fling, again: again)
    }

    private func land(_ tl: Timeline) {
        guard !landed, let f = route.focus, tl.messages.contains(where: { $0.id == f }) else { return }
        landed = true
        let i = tl.messages.firstIndex { $0.id == f } ?? -1
        Logger(subsystem: "com.lucianhymer.buzzvim", category: "bell")
            .info("thread \(route.root, privacy: .public): reply \(f, privacy: .public) at \(i) of \(tl.messages.count)")
        for delay in [0.05, 0.35, 0.7] {
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) {
                if fling.busy { return }
                jump(f, .top, again: false)
            }
        }
    }
}

/// The bar over a thread: ‹ #channel › the root's first line. It drops
/// down as the thread opens; a tap goes back to the channel.
private struct ThreadBar: View {
    let channel: String
    let root: Message?
    let back: () -> Void
    @Environment(\.theme) private var theme
    @State private var shown = false

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: "chevron.left")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(theme.accent)
            Text(channel)
                .foregroundStyle(theme.text)
                .layoutPriority(1)
            Text("›")
                .foregroundStyle(theme.faint)
            Text(firstLine)
                .foregroundStyle(theme.muted)
        }
        .font(.small)
        .lineLimit(1)
        .padding(.horizontal, 22)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.card)
        .overlay(alignment: .bottom) { Rectangle().fill(theme.rule).frame(height: 1) }
        .contentShape(Rectangle())
        .onTapGesture(perform: back)
        .offset(y: shown ? 0 : -12)
        .opacity(shown ? 1 : 0)
        .onAppear { withAnimation(.easeOut(duration: 0.2).delay(0.1)) { shown = true } }
    }

    private var firstLine: String {
        guard let m = root else { return "thread" }
        for case let .text(t) in m.segments {
            let line = t.split(whereSeparator: \.isNewline).first { !$0.allSatisfy(\.isWhitespace) }
            if let line { return line.trimmingCharacters(in: .whitespaces) }
        }
        return m.media.isEmpty ? "thread" : "attachment"
    }
}
