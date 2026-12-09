import DeviceCheck
import Foundation
import Observation
import UIKit

/// Push to the closed app, on upstream Buzz's native push (see
/// `buzz_vim_core::push`). The APNs token is enrolled with the push gateway
/// under an App Attest key, delegated to the relay's push key, and the
/// relay gets a lease saying which events wake the phone. APNs carries no
/// content: the notification extension fetches it.
///
/// Renewal: the grant lasts 29 days and is renewed when a week is left,
/// whenever the app runs. The lease follows the subscriptions (the watcher)
/// and is published again when they change.
@Observable
final class Push {
    static let shared = Push()
    /// The push gateway this app enrolls with.
    static let gateway = "https://push.buzz.gitcoin.co"
    /// Inside the gateway's 30-day grant cap, with room for clock skew.
    private static let lifetime: Int64 = 29 * 86_400

    private var state = PushState.load()
    private var token: Data?
    private var busy = false
    /// A logout's stop is in flight.
    private var stopping = false
    private var checked = Date.distantPast
    /// Bumped on logout, so a lease already on its way isn't published after.
    private var session = 0
    /// The step a refresh is on, for the log when it fails.
    private var step = ""

    /// A lease the relay took is in force: the Notifier posts no local
    /// notifications then for watcher rows with a ping out, the push
    /// covers those.
    var live: Bool {
        state.leased != nil && state.leaseExpires > Self.now()
    }

    private static func now() -> Int64 { Int64(Date().timeIntervalSince1970) }

    /// From the app delegate (main thread).
    func registered(token: Data) {
        self.token = token
        checked = .distantPast
    }

    /// On sync pokes (main thread): lease, renew or re-lease when due. At
    /// most every 30 seconds, one attempt at a time.
    func refresh(_ client: Client, relay: String) {
        guard !busy, Date().timeIntervalSince(checked) > 30, let token,
              DCAppAttestService.shared.isSupported else { return }
        if state.stopPending == true {
            // A logout's revoke first: done later, it would revoke the
            // grant a new lease goes out on.
            checked = Date()
            retryStop()
            return
        }
        let subs: String
        do {
            guard let s = try client.pushSubscriptions() else { return }
            subs = s
        } catch {
            NSLog("push: subscriptions: \(error)")
            return
        }
        checked = Date()
        let now = Self.now()
        let endpoint = token.map { String(format: "%02x", $0) }.joined()
        let renew = state.grant == nil || state.endpoint != endpoint || state.grantExpires < now + 7 * 86_400
        guard renew || state.leased != subs || !live else { return }
        busy = true
        let session = self.session
        Task { @MainActor in
            defer { busy = false }
            do {
                step = "relay"
                let r = try await pushRelay(relayUrl: relay)
                if renew || state.relayPubkey != r.pubkey {
                    try await delegate(to: r, endpoint: endpoint)
                }
                guard let grant = state.grant, session == self.session else { return }
                let generation = max(state.leaseGeneration + 1, UInt64(Self.now()))
                step = "lease"
                try await client.pushLease(relay: r, installation: state.lease, generation: generation,
                                           grant: grant, grantExpires: UInt64(state.grantExpires),
                                           subscriptions: subs)
                state.leaseGeneration = generation
                guard session == self.session else { return }
                state.leased = subs
                state.leaseExpires = min(state.grantExpires, Self.now() + Int64(r.maxTtl))
                state.save()
            } catch {
                // Not again for ten minutes (a relay without push, no network).
                checked = Date().addingTimeInterval(600)
                NSLog("push: \(step): \(error)")
            }
        }
    }

    /// Logout: an inactive lease, then the gateway forgets the relay key.
    /// The App Attest key and installation stay for the next login. The
    /// stop stays pending (saved) until the gateway has revoked the relay
    /// key; one that failed (offline) is tried again at the next launch or
    /// foreground, and no lease goes out before it.
    func stop(_ client: Client, relay: String) {
        session += 1
        guard state.leased != nil || state.grant != nil else { return }
        state.stopPending = true
        state.save()
        let was = state
        stopping = true
        Task { @MainActor in
            defer { stopping = false }
            do {
                let r = try await pushRelay(relayUrl: relay)
                let generation = max(was.leaseGeneration + 1, UInt64(Self.now()))
                try await client.pushTombstone(relay: r, installation: was.lease, generation: generation)
                state.leaseGeneration = generation
                state.leased = nil
                state.save()
            } catch {
                // Signed with the account's key, which logout deletes: it
                // can't be retried. The revoke still stops the pushes.
                NSLog("push stop: tombstone: \(error)")
            }
            await revoke()
        }
    }

    /// At launch and on foreground: finish a logout's stop that failed.
    func retryStop() {
        guard state.stopPending == true, !stopping else { return }
        stopping = true
        Task { @MainActor in
            defer { stopping = false }
            await revoke()
        }
    }

    /// The gateway forgets the relay key (App Attest only, no account key),
    /// so the relay can't push here whatever lease is left. Clears the
    /// pending stop once through, or when there is nothing left to revoke.
    @MainActor
    private func revoke() async {
        do {
            if let keyId = state.keyId, let installation = state.installation,
               let relayPubkey = state.relayPubkey {
                let d = PushDelegation(installation: installation, generation: state.generation,
                                       relayPubkey: relayPubkey, notBefore: 0, expiresAt: 0)
                let c = try await pushChallenge(gateway: Self.gateway)
                let assertion = try await DCAppAttestService.shared.generateAssertion(
                    keyId, clientDataHash: pushRevokeHash(challenge: c, delegation: d))
                try await pushRevoke(gateway: Self.gateway, challenge: c, delegation: d, assertion: assertion)
            }
        } catch let e where !Self.lost(e) {
            NSLog("push stop: revoke: \(e); trying again at the next launch")
            return
        } catch {
            // The installation is gone: nothing left that could push.
        }
        state.leased = nil
        state.grant = nil
        state.stopPending = nil
        state.save()
    }

    /// A fresh grant for the relay key, enrolling first when there is no
    /// installation for this token (or it is about to lapse, or the gateway
    /// forgot it).
    @MainActor
    private func delegate(to r: PushRelay, endpoint: String, again: Bool = true) async throws {
        if state.installation == nil || state.endpoint != endpoint || state.installationExpires <= Self.now() + 300 {
            try await enroll(endpoint)
        }
        guard let keyId = state.keyId, let installation = state.installation else { return }
        // Kept before asking: a delegation whose answer got lost still
        // used up its generation.
        state.generation += 1
        state.save()
        let now = Self.now()
        let d = PushDelegation(installation: installation, generation: state.generation,
                               relayPubkey: r.pubkey, notBefore: now, expiresAt: now + Self.lifetime)
        do {
            step = "delegate challenge"
            let c = try await pushChallenge(gateway: Self.gateway)
            step = "delegate assertion"
            let assertion = try await DCAppAttestService.shared.generateAssertion(
                keyId, clientDataHash: pushDelegateHash(challenge: c, delegation: d))
            step = "delegate"
            state.grant = try await pushDelegate(gateway: Self.gateway, challenge: c, delegation: d,
                                                 assertion: assertion)
        } catch let e where again && Self.lost(e) {
            NSLog("push: \(step): \(e), enrolling again")
            state.installation = nil
            try await delegate(to: r, endpoint: endpoint, again: false)
            return
        }
        state.grantExpires = d.expiresAt
        state.relayPubkey = r.pubkey
        // A delegation extends the installation to its own expiry.
        state.installationExpires = max(state.installationExpires, d.expiresAt)
        state.save()
    }

    /// The installation is no more: the gateway forgot it, or the App
    /// Attest key went with a reinstall.
    private static func lost(_ error: Error) -> Bool {
        if let e = error as? BuzzError, case .Gone(_) = e { return true }
        return (error as? DCError)?.code == .invalidKey
    }

    /// A new App Attest key, attested over the enrollment of `endpoint`.
    @MainActor
    private func enroll(_ endpoint: String) async throws {
        let service = DCAppAttestService.shared
        step = "enroll key"
        let keyId = try await service.generateKey()
        let expires = Self.now() + Self.lifetime
        step = "enroll challenge"
        let c = try await pushChallenge(gateway: Self.gateway)
        step = "enroll attest"
        let attestation = try await service.attestKey(
            keyId, clientDataHash: pushEnrollHash(challenge: c, keyId: keyId, endpoint: endpoint, expiresAt: expires))
        step = "enroll"
        let installation = try await pushEnroll(gateway: Self.gateway, challenge: c, keyId: keyId,
                                                attestation: attestation, endpoint: endpoint, expiresAt: expires)
        state.keyId = keyId
        state.installation = installation
        state.installationExpires = expires
        state.endpoint = endpoint
        state.generation = 0
        state.grant = nil
        state.save()
    }
}

/// Sets up the alert half at launch (`Alerts.launch`) and hands the APNs
/// token to `Push` (Buzz's gateway) and to `Tokens` (aei's ask-push): one
/// token, two senders.
final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        Alerts.launch()
        return true
    }

    func application(_ application: UIApplication,
                     didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        Push.shared.registered(token: deviceToken)
        Task { @MainActor in Tokens.shared.set(device: deviceToken) }
    }

    func application(_ application: UIApplication,
                     didFailToRegisterForRemoteNotificationsWithError error: Error) {
        NSLog("push: no APNs token: \(error)")
    }
}
