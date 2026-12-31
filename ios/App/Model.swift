import Foundation
import SwiftUI
import UIKit
import Observation
import Security
import UserNotifications

/// The app's one piece of shared state: the Rust client and a version
/// counter. Views read snapshots from the client in `body` and touch
/// `version`, so every poke from Rust redraws whoever is on screen.
@Observable
final class Model {
    private(set) var client: Client?
    private(set) var version = 0
    var notice: String?
    var loginError: String?

    /// Compose boxes by conversation ("channel" or "channel/root"), kept
    /// across launches so nothing typed is lost.
    var drafts: [String: String] = UserDefaults.standard.dictionary(forKey: "drafts") as? [String: String] ?? [:] {
        didSet { UserDefaults.standard.set(drafts, forKey: "drafts") }
    }

    /// Sticky agents by conversation (same keys as drafts): pubkeys every
    /// send there goes to until you take them off. Mentioning an agent adds
    /// it. No entry yet means a thread starts with its root's agents.
    var sticky: [String: [String]] = UserDefaults.standard.dictionary(forKey: "sticky") as? [String: [String]] ?? [:] {
        didSet { UserDefaults.standard.set(sticky, forKey: "sticky") }
    }

    /// Sends the relay hasn't confirmed: message id -> [draft key, text].
    /// What is still here at launch never confirmed, so it goes back into
    /// its compose box rather than vanishing.
    private var outbox: [String: [String]] = UserDefaults.standard.dictionary(forKey: "outbox") as? [String: [String]] ?? [:] {
        didSet { UserDefaults.standard.set(outbox, forKey: "outbox") }
    }
    /// Ids sent since launch.
    private var mine: Set<String> = []

    /// A compose box (draft key) that should take the keyboard when it
    /// shows: tab moves from the key row keep you typing.
    var focusKey: String?
    /// The last box to claim it; a later claim cancels an earlier pending one.
    var focusClaim: String?
    /// A message to scroll to the top of its channel: (channel, id).
    var scrollTarget: (channel: String, id: String)?
    /// Where Home goes for a tapped channel or message link.
    @ObservationIgnored var follow: (Follow) -> Void = { _ in }
    /// Bumped by a tap on an ask's alert or the asks' Live Activity: Home
    /// goes to the Control tab, and Control back to its overview.
    var controlTaps = 0

    /// A tap on an ask's alert or card: the Control tab, where the open asks
    /// are (lucian 5a32d06c). Saved as the active tab too, so a tap that
    /// launched the app (Home not up yet, or still logging in) lands there.
    func openControl() {
        UserDefaults.standard.set(Control.id, forKey: "active")
        controlTaps += 1
    }
    /// Local notifications for new tab-0 rows.
    private let notifier = Notifier.shared
    /// The relay we're logged in to.
    private var relay = Model.defaultRelay

    static let defaultRelay = "wss://buzz.gitcoin.co"

    var relayHost: String {
        let r = UserDefaults.standard.string(forKey: "relay") ?? Model.defaultRelay
        return r.replacingOccurrences(of: "wss://", with: "https://")
            .replacingOccurrences(of: "ws://", with: "http://")
    }

    /// Crash reports are going out before the client starts (`launch`).
    private(set) var reporting = false

    init() {
        Crash.shared.start()
        // A logout's push stop that didn't get through.
        Push.shared.retryStop()
        let env = ProcessInfo.processInfo.environment
        if let secret = Keychain.read() {
            launch(relay: UserDefaults.standard.string(forKey: "relay") ?? Model.defaultRelay,
                   secret: secret, authTag: nil, what: "saved login")
        } else if let secret = env["BUZZ_VIM_NSEC"], !secret.isEmpty {
            // Simulator runs log in from the environment (SIMCTL_CHILD_BUZZ_VIM_*),
            // on every launch: it isn't saved. An agent's key also needs its NIP-OA tag.
            launch(relay: env["BUZZ_VIM_RELAY"] ?? Model.defaultRelay, secret: secret,
                   authTag: env["BUZZ_VIM_AUTH_TAG"], what: "BUZZ_VIM_NSEC login")
        } else {
            Crash.shared.notLoggedIn()
        }
        #if DEBUG
        // Simulator check of crash reporting only: a Rust panic 5 s in.
        if ProcessInfo.processInfo.environment["BUZZ_VIM_FORCE_PANIC"] == "1" {
            DispatchQueue.main.asyncAfter(deadline: .now() + 5) { forcePanic() }
        }
        #endif
    }

    /// Log in at launch. Pending crash reports go first, straight over
    /// HTTP with no sync running, so the report of a startup that kills the
    /// app still gets out; the client starts once they're sent, or after
    /// 10 s whatever happened (they stay on disk for `Crash.post`).
    private func launch(relay: String, secret: String, authTag: String?, what: String) {
        let go = { [weak self] in
            guard let self else { return }
            self.reporting = false
            do { try self.start(relay: relay, secret: secret, authTag: authTag) } catch {
                NSLog("buzz-vim: %@ failed: %@", what, "\(error)")
                Crash.shared.notLoggedIn()
                self.resetBadge()
            }
        }
        guard Crash.shared.hasPending else { return go() }
        reporting = true
        // Whichever comes first: the reports sent, or 10 s.
        let once = { [weak self] in if self?.reporting == true { go() } }
        DispatchQueue.main.asyncAfter(deadline: .now() + 10, execute: once)
        Task { @MainActor in
            await Crash.shared.postFirst(relay: relay, secret: secret, authTag: authTag)
            once()
        }
    }

    func login(relay: String, secret: String) {
        let relay = relay.trimmingCharacters(in: .whitespaces)
        do {
            _ = try pubkeyFor(secret: secret)
            try start(relay: relay.isEmpty ? Model.defaultRelay : relay, secret: secret)
            Keychain.save(secret.trimmingCharacters(in: .whitespacesAndNewlines))
            UserDefaults.standard.set(relay, forKey: "relay")
            loginError = nil
        } catch let BuzzError.Failed(message) {
            loginError = message
        } catch {
            loginError = error.localizedDescription
        }
    }

    func logout() {
        client?.flush()
        if let c = client { Push.shared.stop(c, relay: relay) }
        client = nil
        setBadge(0)
        Crash.shared.signOut()
        Keychain.delete()
        Keychain.delete(account: "relay")
        UserDefaults.standard.removeObject(forKey: "chosen")
        UserDefaults.standard.removeObject(forKey: "tabOrder")
        UserDefaults.standard.removeObject(forKey: "threads")
        UserDefaults.standard.removeObject(forKey: "agentContext")
        // The next login posts ask-push its tokens again (Tokens), signed by
        // whoever that is.
        UserDefaults.standard.removeObject(forKey: "tokens.sent")
        drafts = [:]
        sticky = [:]
        // Unsent text belongs to this account; the next one mustn't get it.
        outbox = [:]
        mine = []
    }

    private func start(relay: String, secret: String, authTag: String? = nil) throws {
        let d = UserDefaults.standard
        let slot = d.string(forKey: "readSlot") ?? newReadId()
        let cid = d.string(forKey: "readClient") ?? newReadId()
        d.set(slot, forKey: "readSlot")
        d.set(cid, forKey: "readClient")
        let chosen = d.stringArray(forKey: "chosen") ?? []
        client = try Client(relayUrl: relay, secret: secret, chosen: chosen,
                            readSlot: slot, readClient: cid, authTag: authTag, listener: Poke(model: self))
        self.relay = relay
        Crash.shared.signIn(relay: relay, secret: secret, authTag: authTag)
        // The notification extension reads the relay from here.
        Keychain.save(relay, account: "relay")
        // Tab order used to live only on this phone: send it up once, and
        // from then on it is synced (the terminal app shares it).
        if let old = d.dictionary(forKey: "tabOrder") as? [String: [String]] {
            for (section, ids) in old {
                client?.setOrder(section: section, ids: ids)
            }
            d.removeObject(forKey: "tabOrder")
        }
        restoreUnsent()
        notifier.model = self
        notifier.authorize()
        UIApplication.shared.registerForRemoteNotifications()
        if let saved = d.string(forKey: "agentContext") {
            client?.restoreContext(json: saved)
        }
    }

    /// Agents' last context counts, kept so the agents sheet has them
    /// before each agent next runs.
    func saveContext() {
        if let json = client?.savedContext() {
            UserDefaults.standard.set(json, forKey: "agentContext")
        }
    }

    /// Move the channel on screen into a section; the notice says how it went.
    func moveHere(_ section: String) {
        client?.moveHere(section: section)
        say("moving…")
    }

    func setChosen(_ ids: [String]) {
        UserDefaults.standard.set(ids, forKey: "chosen")
        client?.setChosen(ids: ids)
        bump()
    }

    /// Archive a channel for everyone; its tab goes at once, and the
    /// notice says if the relay refused.
    func archive(_ channel: String) {
        do {
            try client?.archiveChannel(channel: channel)
        } catch {
            say("not archived: \(error.localizedDescription)")
        }
        bump()
    }

    /// Save a section's whole tab order (synced with the terminal app).
    func order(_ section: String, _ ids: [String]) {
        client?.setOrder(section: section, ids: ids)
        bump()
    }

    private var pending = false

    /// From any thread: redraw soon, at most every 50 ms.
    func changed() {
        DispatchQueue.main.async {
            if self.pending { return }
            self.pending = true
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) {
                self.pending = false
                self.bump()
            }
        }
    }

    /// The icon's badge as this app last set it since it came to the front.
    @ObservationIgnored private var badge: UInt32?

    /// The app is in front (BuzzVimApp): only then does it set the badge; a
    /// background wake leaves it to ask-push.
    @ObservationIgnored var inFront = false

    /// Set the badge anew at the next count, as ask-push may have moved it.
    /// Logged out there is none, and ask-push doesn't know we are.
    func resetBadge() {
        badge = nil
        if client == nil && !reporting { setBadge(0) }
    }

    /// The OPEN REQUESTS count on the icon; nil (closed, offline, reading)
    /// leaves the one ask-push set.
    private func setBadge(_ n: UInt32?) {
        guard let n, n != badge else { return }
        badge = n
        UNUserNotificationCenter.current().setBadgeCount(Int(n)) { e in
            if let e { NSLog("buzz-vim: badge: %@", "\(e)") }
        }
    }

    func bump() {
        version &+= 1
        if inFront { setBadge(client?.openRequestCount()) }
        if let c = client, !mine.isEmpty {
            let pending = Set(c.unconfirmed())
            for id in mine where !pending.contains(id) {
                mine.remove(id)
                outbox[id] = nil
            }
        }
        if let n = client?.takeNotices(), let last = n.last {
            say(last)
        }
        if let c = client {
            Crash.shared.post(c)
            Push.shared.refresh(c, relay: relay)
        }
    }

    func sent(id: String, key: String, text: String) {
        guard !id.isEmpty else { return }
        mine.insert(id)
        outbox[id] = [key, text]
    }

    /// A failed message taken back: its text returns to its compose box.
    func takeBack(id: String, text: String) {
        let key = outbox[id]?.first
        mine.remove(id)
        outbox[id] = nil
        if let key {
            drafts[key] = [drafts[key], text].compactMap { $0 }.joined(separator: "\n")
            say("the message is back in its compose box")
        } else {
            UIPasteboard.general.string = text
            say("discarded. The text is on your clipboard.")
        }
    }

    private func restoreUnsent() {
        let left = outbox.filter { !mine.contains($0.key) }
        guard !left.isEmpty else { return }
        for (id, kt) in left where kt.count == 2 {
            drafts[kt[0]] = [drafts[kt[0]], kt[1]].compactMap { $0 }.joined(separator: "\n")
            outbox[id] = nil
        }
        say("a message from last time may not have sent. It's back in its compose box.")
    }

    /// A tapped link. A channel or message link opens here. Files on our
    /// relay need our auth, which Safari doesn't have: download them
    /// ourselves and offer the share sheet (Save to Files, AirDrop, another
    /// app). Anything else opens as usual.
    func open(_ url: URL, client: Client) -> OpenURLAction.Result {
        if let f = client.follow(url: url.absoluteString) {
            follow(f)
            return .handled
        }
        guard client.isFile(url: url.absoluteString) else { return .systemAction }
        say("downloading…")
        // A folder of its own, so the file keeps the name it was sent with.
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("downloads", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        Task { @MainActor in
            do {
                let path = try await client.saveFile(url: url.absoluteString, dir: dir.path)
                notice = nil
                share(URL(fileURLWithPath: path))
            } catch let BuzzError.Failed(message) {
                say("download failed: \(message)")
            } catch {
                say("download failed: \(error.localizedDescription)")
            }
        }
        return .handled
    }

    /// The share sheet for `file`; `closed` runs when it goes away.
    func share(_ file: URL, closed: (() -> Void)? = nil) {
        let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        guard var top = scene?.keyWindow?.rootViewController else { closed?(); return }
        while let p = top.presentedViewController { top = p }
        let sheet = UIActivityViewController(activityItems: [file], applicationActivities: nil)
        sheet.completionWithItemsHandler = { _, _, _, _ in closed?() }
        sheet.popoverPresentationController?.sourceView = top.view
        top.present(sheet, animated: true)
    }

    func say(_ s: String) {
        notice = s
        DispatchQueue.main.asyncAfter(deadline: .now() + 3.5) {
            if self.notice == s { self.notice = nil }
        }
    }
}

/// Rust calls this from its background loop.
final class Poke: Listener, @unchecked Sendable {
    weak var model: Model?
    init(model: Model) { self.model = model }
    func changed() { model?.changed() }
}
