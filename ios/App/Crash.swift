import Foundation
import MetricKit

/// Crash self-reporting. Everything lives under Application Support/crash:
/// `live/` is this run's (Rust panics), `pending/<uuid>/` holds reports
/// waiting to be posted. MetricKit hands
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
