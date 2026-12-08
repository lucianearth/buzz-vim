import Foundation
import MetricKit
import UIKit
import os

/// Crash self-reporting. Everything lives under Documents/crash, which the
/// Files app shows (On My iPhone › Buzz Vim), so a report can be shared by
/// hand when the app dies before it can post one. `live/` is this run's:
/// `running` (set in the foreground, so still there after a crash or kill),
/// `crumbs` (the last 60 breadcrumbs) and `panic.txt` (Rust). `pending/<uuid>/` holds reports waiting to be
/// posted. MetricKit hands over crash and hang diagnostics on the launch
/// after they happen, and exit-reason counts once a day; each payload
/// becomes its own report.
final class Crash: NSObject, MXMetricManagerSubscriber {
    static let shared = Crash()

    let root = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("crash", isDirectory: true)
    var pending: URL { root.appendingPathComponent("pending", isDirectory: true) }
    var live: URL { root.appendingPathComponent("live", isDirectory: true) }

    /// Once, first thing at launch.
    func start() {
        try? FileManager.default.createDirectory(at: live, withIntermediateDirectories: true)
        collect()
        installPanicHook(path: live.appendingPathComponent("panic.txt").path)
        MXMetricManager.shared.add(self)
        // A swipe away in the app switcher kills it from inactive, never
        // background: that isn't a crash either.
        NotificationCenter.default.addObserver(forName: UIApplication.willTerminateNotification,
                                               object: nil, queue: .main) { [weak self] _ in self?.background() }
        // The app only launches in the foreground; the first scene phase
        // change may not come.
        active()
    }

    /// Last run's files become a report when it ended in the foreground
    /// (the marker is still there) or panicked.
    private func collect() {
        let fm = FileManager.default
        let marks = ["running", "panic.txt"]
        guard marks.contains(where: { fm.fileExists(atPath: live.appendingPathComponent($0).path) }) else { return }
        // After a death, don't restore the last tab (Home falls back to the
        // first): if that tab is what kills the app, this launch lives long
        // enough to post the report, and the crumbs say which tab it was.
        // Nor the threads open in tabs: a tab draws its thread over it.
        let tab = UserDefaults.standard.string(forKey: "active")
        UserDefaults.standard.removeObject(forKey: "active")
        UserDefaults.standard.removeObject(forKey: "threads")
        lines.append("\(Crash.stamp()) safe start: last run died, tab \(tab ?? "none") and threads not restored")
        let dir = pending.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        for name in marks + ["crumbs"] {
            try? fm.moveItem(at: live.appendingPathComponent(name), to: dir.appendingPathComponent(name))
        }
        Crash.log("last run died; report \(dir.lastPathComponent) queued")
    }

    /// #buzz-vim-ios-crash. A logged-in member's send lands there; anyone
    /// else's fails, is logged, and the report stays for a later try.
    static let channel = "19701ec5-606d-46b9-a4e5-60605054c42a"
    /// Reports sent and not yet confirmed: message id -> folder, and the
    /// client that sent them (a new login's client doesn't know those ids).
    private var sending: [String: URL] = [:]
    private weak var sender: Client?
    /// Folders uploading or sent and unconfirmed: not picked again.
    private var busy: Set<String> = []
    /// Tries per folder this launch: a report the relay keeps refusing
    /// stops after 3 and waits for the next launch.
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

    private var pendingNames: [String] {
        ((try? FileManager.default.contentsOfDirectory(atPath: pending.path)) ?? []).sorted()
    }

    /// Folders `postFirst` has in hand: `post` leaves them alone.
    private var early: Set<String> = []

    var hasPending: Bool { !pendingNames.isEmpty }

    /// At launch, before the client starts (Model.launch): post the newest
    /// 3 reports straight over HTTP, one at a time, and remove each folder
    /// once the relay accepts its message. What fails stays for `post`.
    @MainActor
    func postFirst(relay: String, secret: String, authTag: String?) async {
        let made = { (u: URL) -> Date in
            (try? u.resourceValues(forKeys: [.creationDateKey]).creationDate) ?? .distantPast
        }
        let dirs = ((try? FileManager.default.contentsOfDirectory(at: pending, includingPropertiesForKeys: [.creationDateKey])) ?? [])
            .sorted { made($0) > made($1) }
            .filter { !busy.contains($0.lastPathComponent) }
            .prefix(3)
        // All of them now: a timeout may start the client (and `post`)
        // while the first is still uploading.
        early.formUnion(dirs.map(\.lastPathComponent))
        for dir in dirs {
            let name = dir.lastPathComponent
            guard let report = crashReport(dir: dir.path) else {
                Crash.log("report \(name) has nothing worth posting; removed")
                try? FileManager.default.removeItem(at: dir)
                early.remove(name)
                continue
            }
            Crash.log("posting report \(name) before the sync starts")
            do {
                let id = try await postCrashReport(relayUrl: relay, secret: secret, authTag: authTag,
                                                   channel: Crash.channel, report: report)
                Crash.log("report \(name) posted as \(id)")
                try? FileManager.default.removeItem(at: dir)
            } catch {
                Crash.log("report \(name) not sent at launch: \(error); kept on disk")
            }
            early.remove(name)
        }
    }

    /// From Model.init when nothing logged in: the reports wait on disk.
    func notLoggedIn() {
        let n = pendingNames.count
        if n > 0 {
            Crash.log("\(n) report(s) pending but not logged in (no saved login, no BUZZ_VIM_NSEC): nothing posts this launch")
        }
    }

    /// From Model.bump, on the main thread. Online, post each pending
    /// report (summary + its JSON attached); its folder goes only once the
    /// relay confirms the message. A failed upload or send is logged and
    /// tried again on the next reconnect or 30 s later, at most 3 times a
    /// launch; the folder stays until then.
    func post(_ client: Client) {
        if sender !== client {
            sending = [:]
            busy = []
            sender = client
            fresh = true
            lastConn = nil
        }
        let conn = client.conn()
        if conn != lastConn {
            if conn == .online, lastConn != nil { fresh = true }
            if !pendingNames.isEmpty || !sending.isEmpty {
                Crash.log("relay \(conn), \(pendingNames.count) report(s) pending, \(sending.count) sent unconfirmed")
            }
            lastConn = conn
        }
        if !sending.isEmpty {
            let open = Set(client.unconfirmed())
            for (id, dir) in sending {
                if let why = client.sendFailed(id: id) {
                    Crash.log("report \(dir.lastPathComponent) not sent: \(why); kept on disk")
                    _ = client.discard(id: id)
                    retryLater(dir)
                    sending[id] = nil
                } else if !open.contains(id) {
                    Crash.log("report \(dir.lastPathComponent) posted as \(id)")
                    try? FileManager.default.removeItem(at: dir)
                    busy.remove(dir.lastPathComponent)
                    sending[id] = nil
                }
            }
        }
        guard fresh, conn == .online else { return }
        fresh = false
        // Newest first, 3 at a time, 10 kept: a crash loop that never got
        // online leaves a folder per launch, and posting them all at once
        // is more memory on a phone that may be near its limit.
        let fm = FileManager.default
        let made = { (u: URL) -> Date in
            (try? u.resourceValues(forKeys: [.creationDateKey]).creationDate) ?? .distantPast
        }
        let all = ((try? fm.contentsOfDirectory(at: pending, includingPropertiesForKeys: [.creationDateKey])) ?? [])
            .sorted { made($0) > made($1) }
        for old in all.dropFirst(10) where !busy.contains(old.lastPathComponent) && !early.contains(old.lastPathComponent) {
            Crash.log("report \(old.lastPathComponent) dropped: more than 10 pending")
            try? fm.removeItem(at: old)
        }
        let next = all.prefix(10)
            .filter { !busy.contains($0.lastPathComponent) && !early.contains($0.lastPathComponent)
                && tries[$0.lastPathComponent, default: 0] < 3 }
            .prefix(3 - min(3, busy.count))
        for dir in next {
            let name = dir.lastPathComponent
            guard let report = crashReport(dir: dir.path) else {
                Crash.log("report \(name) has nothing worth posting; removed")
                try? fm.removeItem(at: dir)
                continue
            }
            busy.insert(name)
            tries[name, default: 0] += 1
            Crash.log("posting report \(name), try \(tries[name]!)")
            Task { @MainActor in
                do {
                    let file = try await client.upload(bytes: Data(report.json.utf8), mime: "application/json")
                    let id = try client.send(channel: Crash.channel, root: nil, text: report.summary,
                                             attachments: [file], to: [])
                    guard self.sender === client else { return }
                    self.sending[id] = dir
                } catch {
                    Crash.log("report \(name) not sent: \(error); kept on disk")
                    guard self.sender === client else { return }
                    self.retryLater(dir)
                }
            }
        }
    }

    /// A failed try: free the folder and look again in 30 s (a reconnect
    /// looks sooner).
    private func retryLater(_ dir: URL) {
        busy.remove(dir.lastPathComponent)
        DispatchQueue.main.asyncAfter(deadline: .now() + 30) {
            self.fresh = true
            if let c = self.sender { self.post(c) }
        }
    }

    /// The tab on screen, for breadcrumbs: its label, never message text.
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
