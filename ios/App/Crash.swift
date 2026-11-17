import Foundation
import MetricKit
import UIKit
import os

/// Crash self-reporting. Everything lives under Application Support/crash:
/// `live/` is this run's: `running` (set in the foreground, so still there
/// after a crash or kill), `crumbs` (the last 60 breadcrumbs) and
/// `panic.txt` (Rust). `pending/<uuid>/` holds reports waiting to be
/// posted. MetricKit hands
/// over crash and hang diagnostics on the launch after they happen, and
/// exit-reason counts once a day; each payload becomes its own report.
final class Crash: NSObject, MXMetricManagerSubscriber {
    static let shared = Crash()

    let root = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("crash", isDirectory: true)
    var pending: URL { root.appendingPathComponent("pending", isDirectory: true) }
    var live: URL { root.appendingPathComponent("live", isDirectory: true) }

    /// Once, first thing at launch.
    func start() {
        try? FileManager.default.createDirectory(at: live, withIntermediateDirectories: true)
        installPanicHook(path: live.appendingPathComponent("panic.txt").path)
        MXMetricManager.shared.add(self)
        // The app only launches in the foreground; the first scene phase
        // change may not come.
        active()
    }

    /// The tab on screen, for breadcrumbs: its label, never message text.
    var tab = ""
    private var lines: [String] = []
    private var timer: Timer?

    /// Foreground: set the running marker, and crumb every 5 s.
    func active() {
        try? about().write(to: live.appendingPathComponent("running"), atomically: true, encoding: .utf8)
        crumb("foreground")
        timer?.invalidate()
        timer = Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            self?.crumb("tick")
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

    /// A new report folder holding one file.
    private func save(_ data: Data, as name: String) {
        let dir = newReport()
        try? data.write(to: dir.appendingPathComponent(name))
    }

    private func newReport() -> URL {
        let dir = pending.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }
}
