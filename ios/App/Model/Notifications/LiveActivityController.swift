import ActivityKit
import Foundation
import NanodeClient
import NanodeProto
import UIKit

/// The app's side of the Live Activity: puts it up, tells the control plane
/// where to send its news, does what its buttons ask, and takes it down
/// once the user has come and seen. All else it shows comes from the
/// control plane (docs/decisions/0036).
@MainActor
final class LiveActivityController {
    static let shared = LiveActivityController()

    private struct Server {
        var api: APIClient
        var deviceID: String
        var environment: APNSEnvironment
    }

    private typealias Shown = Activity<LiveAttributes>

    private var server: Server?
    private var watching: [String: Task<Void, Never>] = [:]

    /// Without news for this long the activity says so (`isStale`). The
    /// control plane sends some more often, whether or not anything happens.
    static let staleAfter: TimeInterval = 10 * 60

    // MARK: The app's life

    func configure() {
        LiveDeed.perform = { [weak self] deed in await self?.perform(deed) }
    }

    func attach(api: APIClient, deviceID: String, environment: APNSEnvironment) {
        server = Server(api: api, deviceID: deviceID, environment: environment)
        for activity in running { watch(activity) }
        takeDownIfSeen()
    }

    /// Signed out: nothing of this account stays on the Lock Screen, and
    /// the key to its news goes with it.
    func detach() {
        server = nil
        for task in watching.values { task.cancel() }
        watching = [:]
        LiveHand.current = nil
        for activity in Shown.activities { end(activity) }
    }

    func cameToForeground() {
        takeDownIfSeen()
    }

    /// The user gave a thread something to do.
    func began(_ thread: UUIDString, title: String) {
        guard running.isEmpty, server != nil, ActivityAuthorizationInfo().areActivitiesEnabled else { return }
        // One that is over may still be on the Lock Screen.
        for activity in Shown.activities { end(activity) }
        let now = Timestamp.now()
        let news = LiveNews(
            n: 0, at: now,
            threads: [
                LiveThread(
                    id: thread, title: String(title.split(whereSeparator: \.isNewline).first ?? ""), phase: .starting,
                    since: now)
            ])
        // Without one the app works as before: the activity is a convenience.
        guard let activity = try? show(news) else { return }
        watch(activity)
    }

    private var running: [Shown] {
        Shown.activities.filter { $0.activityState == .active || $0.activityState == .stale }
    }

    @discardableResult
    private func show(_ news: LiveNews) throws -> Shown {
        let attributes = LiveAttributes(began: news.at.date, key: LiveSeal.makeKey())
        let state = LiveAttributes.ContentState(sealed: try LiveSeal.seal(news, with: attributes.key))
        return try Shown.request(
            attributes: attributes,
            content: ActivityContent(state: state, staleDate: Date(timeIntervalSinceNow: Self.staleAfter)),
            pushType: .token)
    }

    // MARK: Its news

    /// Registers the activity's push token, again each time iOS changes it,
    /// and follows it until it is gone.
    private func watch(_ activity: Shown) {
        guard watching[activity.id] == nil else { return }
        watching[activity.id] = Task { [weak self] in
            let tokens = Task {
                for await token in activity.pushTokenUpdates { await self?.register(token, for: activity) }
            }
            let news = Task { for await _ in activity.contentUpdates { self?.takeDownIfSeen() } }
            for await state in activity.activityStateUpdates where state == .dismissed || state == .ended { break }
            tokens.cancel()
            news.cancel()
            guard !Task.isCancelled else { return }
            await self?.gone(activity)
        }
    }

    private func register(_ token: Data, for activity: Shown) async {
        guard let server else { return }
        let body = RegisterLiveActivityRequest(
            token: Secret(token.hex), key: Secret(activity.attributes.key.base64EncodedString()),
            environment: server.environment, bundleID: Bundle.main.bundleIdentifier ?? "dev.nanode.app",
            startedAt: Timestamp(activity.attributes.began))
        do {
            try await server.api.putLiveActivity(server.deviceID, body)
        } catch let error as APIError where (400..<500).contains(error.status) {
            // This server will never tell it anything.
            end(activity)
        } catch {
            // Unreached: it goes stale and says so, and the next launch tries again.
        }
    }

    private func gone(_ activity: Shown) async {
        watching[activity.id] = nil
        guard running.isEmpty, let server else { return }
        try? await server.api.deleteLiveActivity(server.deviceID)
    }

    /// In the app, the threads themselves say how they ended. What is over
    /// has been seen; what still runs stays for when the user leaves.
    private func takeDownIfSeen() {
        // Asked of iOS, as a button's tap also launches the app unseen.
        guard UIApplication.shared.applicationState == .active else { return }
        for activity in running {
            guard let news = LiveSeal.open(activity.content.state.sealed, with: activity.attributes.key),
                news.threads.allSatisfy({ $0.phase == .ended })
            else { continue }
            end(activity)
        }
    }

    private func end(_ activity: Shown) {
        let id = activity.id
        Task { @concurrent in
            for activity in Shown.activities where activity.id == id {
                await activity.end(nil, dismissalPolicy: .immediate)
            }
        }
    }

    // MARK: Its buttons

    private func perform(_ deed: LiveDeed) async {
        switch deed {
        case .askToStop(let thread, let turn):
            await setHand(.askedToStop(thread: thread, turn: turn, at: .now))
        case .keepGoing:
            await setHand(nil)
        case .stop(let thread, let turn):
            await setHand(.stopping(thread: thread, turn: turn))
            await ask { api in
                guard let id = UUIDString(thread) else { return }
                try await api.abort(id)
            }
        case .answer(let thread, let approval, let approve):
            await setHand(.answered(approval: approval, approved: approve))
            await ask { api in
                guard let id = UUIDString(thread), let approvalID = UUIDString(approval) else { return }
                try await api.decide(id, approvalID: approvalID, decision: approve ? .approved : .denied)
            }
        }
    }

    /// The activity shows at once what the user did, and takes it back if
    /// the control plane could not be told.
    private func ask(_ request: (APIClient) async throws -> Void) async {
        do {
            guard let server = await serverSoon() else { throw CancellationError() }
            try await request(server.api)
        } catch {
            await setHand(nil)
        }
    }

    private func setHand(_ hand: LiveHand?) async {
        LiveHand.current = hand
        await Self.redraw()
    }

    @concurrent
    private static func redraw() async {
        for activity in Shown.activities where activity.activityState == .active || activity.activityState == .stale {
            var state = activity.content.state
            state.touched = .now
            await activity.update(ActivityContent(state: state, staleDate: activity.content.staleDate))
        }
    }

    /// The session, which a launch made by a button's tap is still opening.
    private func serverSoon() async -> Server? {
        let limit = ContinuousClock.now + .seconds(10)
        while server == nil, .now < limit { try? await Task.sleep(for: .milliseconds(50)) }
        return server
    }
}
