import Foundation
import MetricKit
import UIKit
import os

/// Crash self-reporting. Everything lives under Documents/crash, which the
/// Files app shows (On My iPhone › Buzz Vim), so a report can be shared by
/// hand when the app dies before it can post one. `live/` is this run's:
/// `running` (set once active, so still there after a crash or kill),
/// `crumbs` (the last 60 breadcrumbs) and `panic.txt` (Rust). `pending/<uuid>/` holds reports waiting to be
/// posted. MetricKit hands over crash and hang diagnostics on the launch
/// after they happen, and exit-reason counts once a day; each payload
/// becomes its own report.
final class Crash: NSObject, MXMetricManagerSubscriber {
    static let shared = Crash()

    /// Under Documents, which the Files app shows (UIFileSharingEnabled in
    /// project.yml): anything written there, the user can see and share.
    /// Nothing secret goes in it.
    let root = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("crash", isDirectory: true)
    var pending: URL { root.appendingPathComponent("pending", isDirectory: true) }
    var live: URL { root.appendingPathComponent("live", isDirectory: true) }

    /// Once, first thing at launch.
    func start() {
        try? FileManager.default.createDirectory(at: live, withIntermediateDirectories: true)
        collect()
        // Here, not only once online: a crash loop that never gets online
        // leaves a folder per launch.
        prune()
        installPanicHook(path: live.appendingPathComponent("panic.txt").path)
        MXMetricManager.shared.add(self)
        // A swipe away in the app switcher kills it from inactive, never
        // background: that isn't a crash either.
        NotificationCenter.default.addObserver(forName: UIApplication.willTerminateNotification,
                                               object: nil, queue: .main) { [weak self] _ in self?.background() }
        // Every activation, the launch's included. Not at launch itself: a
        // push that starts the asks' Live Activity launches the app in the
        // background, where it never goes to the background, and iOS ending
        // it there is no crash. One before the app is active is MetricKit's
        // to report.
        NotificationCenter.default.addObserver(forName: UIApplication.didBecomeActiveNotification,
                                               object: nil, queue: .main) { [weak self] _ in self?.active() }
        // Over the last run's crumbs: a panic in the background reports these.
        crumb("launch")
    }

    /// Last run's files become a report when it ended in the foreground
    /// (the marker is still there) or panicked.
    private func collect() {
        let fm = FileManager.default
        let marks = ["running", "panic.txt"]
        let here = { (name: String) in fm.fileExists(atPath: self.live.appendingPathComponent(name).path) }
        guard marks.contains(where: here) else { return }
        // After a death, don't restore the last tab (Home falls back to the
        // first): if that tab is what kills the app, this launch lives long
        // enough to post the report, and the crumbs say which tab it was.
        // Nor the threads open in tabs: a tab draws its thread over it.
        // Only after a death: a panic the FFI caught, in a run that then
        // went to the background, keeps the tab.
        if here("running") {
            let tab = UserDefaults.standard.string(forKey: "active")
            UserDefaults.standard.removeObject(forKey: "active")
            UserDefaults.standard.removeObject(forKey: "threads")
            lines.append("\(Crash.stamp()) safe start: last run died, tab \(tab.map { Crash.tag($0, dm: nil) } ?? "none") and threads not restored")
        }
        let dir = pending.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        for name in marks + ["crumbs"] {
            try? fm.moveItem(at: live.appendingPathComponent(name), to: dir.appendingPathComponent(name))
        }
        Crash.log("last run died; report \(dir.lastPathComponent) queued")
    }

    /// #buzz-vim-ios-crash. A member's report lands there; anyone else's
    /// is refused, and theirs wait on disk.
    static let channel = "19701ec5-606d-46b9-a4e5-60605054c42a"

    /// Who posts reports, and to which relay: set by Model at login.
    private struct Login: Equatable {
        let relay: String
        let secret: String
        let authTag: String?
    }
    private var login: Login?
    /// The relay refused a report from this login (not a member of the
    /// channel): nothing more is posted until another login.
    private var refused = false
    /// For a retry 30 s after a failure.
    private weak var client: Client?
    /// Folders being read or posted: not picked again.
    private var busy: Set<String> = []
    /// Tries per folder this launch: one that keeps failing stops after 3
    /// and waits for the next launch.
    private var tries: [String: Int] = [:]
    /// Something to try now: launch, a MetricKit payload, a reconnect, or
    /// 30 s after a failure.
    private var fresh = true
    private var lastConn: Conn?

    /// Console line for macbot and Xcode (`simctl launch --console-pty`,
    /// `log stream`): why a report did or didn't post. Never the key.
    static func log(_ text: String) {
        NSLog("buzz-vim crash: %@", text)
    }

    /// Report folders, newest first.
    private func newest() -> [URL] {
        let made = { (u: URL) -> Date in
            (try? u.resourceValues(forKeys: [.creationDateKey]).creationDate) ?? .distantPast
        }
        return ((try? FileManager.default.contentsOfDirectory(at: pending, includingPropertiesForKeys: [.creationDateKey])) ?? [])
            .sorted { made($0) > made($1) }
    }

    private var pendingNames: [String] {
        ((try? FileManager.default.contentsOfDirectory(atPath: pending.path)) ?? []).sorted()
    }

    var hasPending: Bool { !pendingNames.isEmpty }

    /// 10 kept, the newest.
    private func prune() {
        for old in newest().dropFirst(10) where !busy.contains(old.lastPathComponent) {
            Crash.log("report \(old.lastPathComponent) dropped: more than 10 pending")
            try? FileManager.default.removeItem(at: old)
        }
    }

    /// Up to `n` folders to post now, newest first: 3 at a time, as posting
    /// them all at once is more memory on a phone that may be near its limit.
    private func next(_ n: Int) -> [URL] {
        Array(newest().prefix(10)
            .filter { !busy.contains($0.lastPathComponent) && tries[$0.lastPathComponent, default: 0] < 3 }
            .prefix(n))
    }

    /// Model.start (and `postFirst`): this login posts the reports. A new
    /// login may be a member, so a refusal is forgotten.
    func signIn(relay: String, secret: String, authTag: String?) {
        let l = Login(relay: relay, secret: secret, authTag: authTag)
        guard l != login else { return }
        login = l
        refused = false
        tries = [:]
        fresh = true
    }

    func signOut() {
        login = nil
    }

    /// At launch, before the client starts (Model.launch): the newest 3
    /// reports, one at a time. What fails stays for `post`.
    @MainActor
    func postFirst(relay: String, secret: String, authTag: String?) async {
        signIn(relay: relay, secret: secret, authTag: authTag)
        let dirs = next(3)
        guard !dirs.isEmpty else { return }
        // All of them now: a timeout may start the client (and `post`)
        // while the first is still uploading.
        busy.formUnion(dirs.map(\.lastPathComponent))
        Crash.log("posting \(dirs.count) report(s) before the sync starts")
        for dir in dirs { await send(dir) }
    }

    /// From Model.init when nothing logged in: the reports wait on disk.
    func notLoggedIn() {
        let n = pendingNames.count
        if n > 0 {
            Crash.log("\(n) report(s) pending but not logged in (no saved login, no BUZZ_VIM_NSEC): nothing posts this launch")
        }
    }

    /// From Model.bump, on the main thread: online, post what is pending.
    /// A failure is tried again on the next reconnect or 30 s later, at
    /// most 3 times a launch.
    func post(_ client: Client) {
        if self.client !== client {
            self.client = client
            fresh = true
            lastConn = nil
        }
        let conn = client.conn()
        if conn != lastConn {
            if conn == .online, lastConn != nil { fresh = true }
            if hasPending {
                Crash.log("relay \(conn), \(pendingNames.count) report(s) pending, \(busy.count) posting")
            }
            lastConn = conn
        }
        guard fresh, conn == .online, login != nil, !refused else { return }
        fresh = false
        prune()
        let dirs = next(3 - min(3, busy.count))
        busy.formUnion(dirs.map(\.lastPathComponent))
        for dir in dirs {
            Task { @MainActor in await self.send(dir) }
        }
    }

    /// One report: read off the main thread, then the summary with its JSON
    /// attached, straight over HTTP (`postCrashReport`). Not `client.send`:
    /// a refused send there is a "not sent" toast and an upload per try.
    /// The folder goes once the relay accepts the message. One in flight
    /// at a logout still finishes, under the login it started with.
    @MainActor
    private func send(_ dir: URL) async {
        let name = dir.lastPathComponent
        defer { busy.remove(name) }
        guard let who = login, !refused else { return }
        let path = dir.path
        let read = Task.detached(priority: .utility, operation: { crashReport(dir: path) })
        guard let report = await read.value else {
            Crash.log("report \(name) has nothing worth posting; removed")
            try? FileManager.default.removeItem(at: dir)
            return
        }
        tries[name, default: 0] += 1
        Crash.log("posting report \(name), try \(tries[name] ?? 0)")
        do {
            let id = try await postCrashReport(relayUrl: who.relay, secret: who.secret, authTag: who.authTag,
                                               channel: Crash.channel, report: report)
            Crash.log("report \(name) posted as \(id)")
            try? FileManager.default.removeItem(at: dir)
            // More waiting: `post` may have found every slot busy (the
            // client started while `postFirst` was sending) and won't look
            // again until a reconnect.
            if hasPending {
                fresh = true
                if let c = client { post(c) }
            }
        } catch {
            if Crash.isRefusal(error) {
                if login == who { refused = true }
                Crash.log("report \(name) refused: \(error); kept on disk, no more posts this session")
            } else {
                Crash.log("report \(name) not sent: \(error); kept on disk")
                retryLater()
            }
        }
    }

    /// The relay said no (not a member, not allowed to upload): asking
    /// again this session gets the same answer. A relay error (5xx), a
    /// rate limit (429) or no connection may not.
    private static func isRefusal(_ error: Error) -> Bool {
        guard case let .Failed(m)? = error as? BuzzError, !m.contains("(429") else { return false }
        return m.contains("relay rejected") || m.contains("upload failed (401") || m.contains("upload failed (403")
    }

    /// Look again in 30 s (a reconnect looks sooner).
    private func retryLater() {
        DispatchQueue.main.asyncAfter(deadline: .now() + 30) {
            self.fresh = true
            if let c = self.client { self.post(c) }
        }
    }

    /// A tab for the crumbs, never its name: the crumbs post to a shared
    /// channel, and a private channel's or a DM partner's name isn't for
    /// it. The tab's kind and the start of its id (a channel's uuid), or
    /// the page's id (routing, control). `dm` nil: not known.
    static func tag(_ id: String?, dm: Bool?) -> String {
        guard let id, !id.isEmpty else { return "" }
        guard channelPage(id) != nil else { return id }
        let kind = dm.map { $0 ? "dm" : "ch" } ?? "tab"
        return "\(kind):\(id.prefix(6))"
    }

    /// The tab on screen, for breadcrumbs: its `tag`, never its name or
    /// message text.
    var tab = ""
    private var lines: [String] = []
    private var timer: Timer?
    private var ticks = 0

    /// Foreground: set the running marker, and crumb every second for the
    /// first 30 s (the launch crash comes a few seconds in), then every 5 s.
    func active() {
        try? about().write(to: live.appendingPathComponent("running"), atomically: true, encoding: .utf8)
        crumb("foreground")
        timer?.invalidate()
        ticks = 0
        timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
            guard let self else { return }
            self.ticks += 1
            if self.ticks <= 30 || self.ticks % 5 == 0 { self.crumb("tick") }
        }
    }

    /// Background is a clean stop: clear the marker.
    func background() {
        timer?.invalidate()
        timer = nil
        crumb("background")
        try? FileManager.default.removeItem(at: live.appendingPathComponent("running"))
    }

    /// One line: time, memory in MB, the tab, what just happened. Main thread.
    func crumb(_ action: String) {
        let avail = UInt64(os_proc_available_memory()) >> 20
        lines.append("\(Crash.stamp()) foot=\(footprint() >> 20) avail=\(avail) tab=\(tab) \(action)")
        if lines.count > 60 { lines.removeFirst(lines.count - 60) }
        try? lines.joined(separator: "\n")
            .write(to: live.appendingPathComponent("crumbs"), atomically: true, encoding: .utf8)
    }

    /// What the marker says: which build on which phone, since when.
    private func about() -> String {
        let build = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "?"
        var u = utsname()
        uname(&u)
        let machine = withUnsafeBytes(of: &u.machine) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
        return "build \(build), iOS \(UIDevice.current.systemVersion), \(machine), foreground since \(Crash.stamp())"
    }

    /// phys_footprint, the number jetsam kills on.
    private func footprint() -> UInt64 {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
        let kr = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        return kr == KERN_SUCCESS ? info.phys_footprint : 0
    }

    static func stamp() -> String {
        ISO8601DateFormatter().string(from: Date())
    }

    func didReceive(_ payloads: [MXDiagnosticPayload]) {
        for p in payloads { save(p.jsonRepresentation(), as: "diagnostic.json") }
    }

    func didReceive(_ payloads: [MXMetricPayload]) {
        for p in payloads { save(p.jsonRepresentation(), as: "metrics.json") }
    }

    /// A new report folder holding one file. MetricKit calls in off the
    /// main thread; writing on main means `post` never sees it half made.
    private func save(_ data: Data, as name: String) {
        DispatchQueue.main.async {
            let dir = self.pending.appendingPathComponent(UUID().uuidString, isDirectory: true)
            try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            try? data.write(to: dir.appendingPathComponent(name))
            self.fresh = true
        }
    }
}
