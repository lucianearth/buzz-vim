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
        let tab = UserDefaults.standard.string(forKey: "active")
        UserDefaults.standard.removeObject(forKey: "active")
        lines.append("\(Crash.stamp()) safe start: last run died, tab \(tab ?? "none") not restored")
        let dir = pending.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        for name in marks + ["crumbs"] {
            try? fm.moveItem(at: live.appendingPathComponent(name), to: dir.appendingPathComponent(name))
        }
    }

    /// #buzz-vim-ios-crash. A logged-in member's send lands there; anyone
    /// else's fails and the report stays for the next launch.
    static let channel = "19701ec5-606d-46b9-a4e5-60605054c42a"
    /// Reports sent and not yet confirmed: message id -> folder, and the
    /// client that sent them (a new login's client doesn't know those ids).
    private var sending: [String: URL] = [:]
    private weak var sender: Client?
    /// Folders tried this run: one try per launch.
    private var tried: Set<String> = []
    /// Something new may be pending (launch, a MetricKit payload).
    private var fresh = true

    /// From Model.bump, on the main thread. Online, post each pending
    /// report (summary + its JSON attached); its folder goes once the relay
    /// confirms the message. A failed send leaves it for the next launch.
    func post(_ client: Client) {
        if sender !== client {
            sending = [:]
            sender = client
        }
        if !sending.isEmpty {
            let open = Set(client.unconfirmed())
            for (id, dir) in sending where !open.contains(id) {
                try? FileManager.default.removeItem(at: dir)
                sending[id] = nil
            }
        }
        guard fresh, client.conn() == .online else { return }
        fresh = false
        // Newest first, 3 a launch, 10 kept: a crash loop that never got
        // online leaves a folder per launch, and posting them all at once
        // is more memory on a phone that may be near its limit.
        let fm = FileManager.default
        let made = { (u: URL) -> Date in
            (try? u.resourceValues(forKeys: [.creationDateKey]).creationDate) ?? .distantPast
        }
        let all = ((try? fm.contentsOfDirectory(at: pending, includingPropertiesForKeys: [.creationDateKey])) ?? [])
            .sorted { made($0) > made($1) }
        for old in all.dropFirst(10) where !sending.values.contains(old) { try? fm.removeItem(at: old) }
        let next = all.prefix(10).filter { !tried.contains($0.lastPathComponent) }.prefix(3)
        for dir in next {
            tried.insert(dir.lastPathComponent)
            guard let report = crashReport(dir: dir.path) else {
                try? FileManager.default.removeItem(at: dir)
                continue
            }
            Task { @MainActor in
                do {
                    let file = try await client.upload(bytes: Data(report.json.utf8), mime: "application/json")
                    let id = try client.send(channel: Crash.channel, root: nil, text: report.summary,
                                             attachments: [file], to: [])
                    self.sending[id] = dir
                } catch {
                    NSLog("crash report not sent: \(error)")
                }
            }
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
