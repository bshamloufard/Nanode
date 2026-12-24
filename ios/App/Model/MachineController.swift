import Foundation
import NanodeClient
import NanodeProto
import OSLog
import UIKit

/// The machine panel's live view and control, against the backend.
///
/// - It asks for a live view (`POST …/desktop/live-view`) only while the
///   panel is on screen, the app is in the foreground and the thread is
///   `active`; again shortly before the URL expires; and again after the
///   thread wakes. Never on a timer while the panel is closed.
/// - The URL lives in `state.phase` (a ``LiveViewPage``) and nowhere else.
///   It is never logged: errors carry codes, and the page's description is
///   its id.
/// - Who holds control comes from the engine (`desktop.state`,
///   `caught_up.desktop`), not from what was last asked.
/// - Leaving (the panel closing, the app going to the background, another
///   thread, signing out) hands control back and drops the page, every time.
/// - While the user drives, the server cannot see that the machine is in
///   use: a keepalive every minute stops it pausing under their hands.
@MainActor
final class MachineController {
    private(set) var state = MachineViewState.idle {
        didSet {
            guard state != oldValue else { return }
            onChange(state)
            keepAlive()
        }
    }
    var onChange: (MachineViewState) -> Void = { _ in }
    var onMessage: (String) -> Void = { _ in }

    private var api: APIClient?
    private let defaults: UserDefaults
    private var threadID: UUIDString?
    private var thread: NanodeThread?
    private var visible = false
    private var foreground = true
    /// What was asked in this visit: decides what leaving must undo.
    private var shownPage = false
    private var askedForUser = false
    /// An error that waits for the user's Retry or a change of the thread's
    /// state rather than asking again by itself.
    private var parked = false
    private var requestTask: Task<Void, Never>?
    private var refreshTask: Task<Void, Never>?
    private var pendingTimeout: Task<Void, Never>?
    private var keepaliveTask: Task<Void, Never>?
    /// Bumped on every leave: an answer to an older ask is thrown away
    /// (its URL never reaches the screen).
    private var generation = 0
    /// Every control request, one after another: a hand-back waits for a
    /// take-control still in flight, so the last one asked is the one applied.
    private var controlChain: Task<Void, Never>?
    /// The thread whose hand-back is being retried.
    private var handingBack: UUIDString?
    /// The user tapped to start the machine and its `waking` has not come
    /// yet: the screen says it is starting rather than asleep meanwhile.
    private var wakeAsked = false

    /// "This device took control of thread X": the thread id only, kept
    /// until the hand-back is confirmed, so a kill or a lost request is
    /// handed back at the next launch or return to the foreground.
    private static let takenKey = "controlTakenThread"

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    func attach(api: APIClient?) {
        if api == nil { _ = leave() }
        self.api = api
        if api != nil { resumeHandBack() }
    }

    // MARK: Inputs

    /// The open thread changed, or something about it did. A different
    /// thread first leaves the old one.
    func update(threadID: UUIDString?, thread: NanodeThread?, desktop: DesktopInfo?,
                connection: ConnectionState)
    {
        if threadID != self.threadID {
            _ = leave()
            self.threadID = threadID
            visible = false
            wakeAsked = false
        }
        let wasActive = self.thread?.state == .active
        self.thread = thread
        var next = state
        next.offline = connection == .offline
        next.control = Self.control(desktop)
        // A request is settled when the backend says what was asked.
        if next.controlPending, askedForUser == (next.control == .user) { next.controlPending = false }
        // The backend says the agent has it again, and not because this
        // visit asked (another device handed back): the visit's ask is
        // over, so control taken elsewhere afterwards is not this visit's.
        if askedForUser, !next.controlPending, next.control == .agent { askedForUser = false }
        next.takenHere = askedForUser
        // The backend says the agent has it (or the desktop stopped): no
        // hand-back is owed for this thread any more.
        if next.control != .user, !askedForUser, let threadID, defaults.string(forKey: Self.takenKey) == threadID.rawValue,
           desktop != nil {
            defaults.removeObject(forKey: Self.takenKey)
            next.handBackPending = false
        }
        state = next
        if thread?.state == .active, !wasActive { parked = false }
        if let state = thread?.state, ![.pausing, .warm, .archiving, .cold].contains(state) { wakeAsked = false }
        evaluate()
    }

    /// The panel settled on screen, or left it.
    func setVisible(_ value: Bool) {
        guard value != visible else { return }
        visible = value
        if value {
            parked = false
            evaluate()
        } else {
            _ = leave()
        }
    }

    func setForeground(_ value: Bool) {
        guard value != foreground else { return }
        foreground = value
        if value {
            parked = false
            resumeHandBack()
            evaluate()
        } else {
            let keep = visible
            _ = leave()
            visible = keep
        }
    }

    // MARK: Actions

    /// Asked only from the warning's "Take control" (or "Continue" after
    /// it): this visit then drives, once the backend says the user has it.
    func takeControl() {
        guard let api, let threadID, case .showing = state.phase else { return }
        askedForUser = true
        state.takenHere = true
        state.controlPending = state.control != .user
        defaults.set(threadID.rawValue, forKey: Self.takenKey)
        let generation = self.generation
        enqueueControl { 
            do {
                try await api.desktopControl(threadID, holder: .user)
                self.expirePending(generation)
            } catch {
                guard generation == self.generation else { return }
                self.askedForUser = false
                self.state.takenHere = false
                self.state.controlPending = false
                if self.state.control != .user { self.defaults.removeObject(forKey: Self.takenKey) }
                self.onMessage(Self.controlMessage(error))
            }
        }
    }

    func handBack() {
        guard let threadID else { return }
        askedForUser = false
        state.takenHere = false
        state.controlPending = state.control == .user
        handBackUntilConfirmed(threadID)
    }

    /// The user's tap on the asleep screen (or the terminal's): the
    /// screen says it is starting at once; the thread's states follow.
    func setWakeAsked(_ value: Bool) {
        wakeAsked = value
        evaluate()
    }

    func retry() {
        parked = false
        if case .showing = state.phase { return }
        state.phase = .loading
        evaluate()
    }

    /// Hands control back if this visit may have taken it, and drops the
    /// page. Returns the first hand-back attempt, for a caller that must
    /// wait for it (signing out).
    @discardableResult
    func leave() -> Task<Void, Never>? {
        generation += 1
        requestTask?.cancel()
        requestTask = nil
        refreshTask?.cancel()
        refreshTask = nil
        pendingTimeout?.cancel()
        pendingTimeout = nil
        let mustHandBack = askedForUser || state.control == .user || shownPage
        shownPage = false
        askedForUser = false
        parked = false
        state.phase = restingPhase
        state.controlPending = false
        state.takenHere = false
        visible = false
        guard mustHandBack, let threadID else { return nil }
        return handBackUntilConfirmed(threadID)
    }

    // MARK: Control requests

    private func enqueueControl(_ body: @escaping @MainActor () async -> Void) {
        let previous = controlChain
        controlChain = Task {
            await previous?.value
            await body()
        }
    }

    /// `holder: agent`, after whatever is in flight, retried with backoff
    /// until it is accepted (about two minutes at most), under a background
    /// task so going to the background does not suspend it half-way. Stops
    /// when the session ends; a thread that is asleep or has no screen has
    /// given control back by itself. If it never gets through, the panel
    /// and a toast say so, and the next launch or return to the foreground
    /// tries again.
    @discardableResult
    private func handBackUntilConfirmed(_ threadID: UUIDString) -> Task<Void, Never>? {
        guard api != nil else { return nil }
        handingBack = threadID
        enqueueControl {
            let background = UIApplication.shared.beginBackgroundTask(withName: "nanode.handBack")
            defer { if background != .invalid { UIApplication.shared.endBackgroundTask(background) } }
            let delays: [Double] = [0, 1, 2, 4, 8, 15, 30, 60]
            for (attempt, delay) in delays.enumerated() {
                if delay > 0 { try? await Task.sleep(for: .seconds(delay)) }
                guard let api = self.api else { return }
                do {
                    try await api.desktopControl(threadID, holder: .agent)
                    self.handBackConfirmed(threadID)
                    return
                } catch let error as APIError where ["thread_not_active", "desktop_unavailable", "thread_not_found"]
                    .contains(error.code.rawValue) || error.code == .clientSignedOut
                {
                    // Asleep, no desktop, gone or signed out: nothing holds control.
                    if error.code != .clientSignedOut { self.handBackConfirmed(threadID) }
                    return
                } catch {
                    if attempt == 0, self.threadID == threadID { self.state.handBackPending = true }
                }
            }
            if self.threadID == threadID {
                self.state.handBackPending = true
                self.state.controlPending = false
            }
            self.onMessage("Control has not been handed back yet")
        }
        return controlChain
    }

    private func handBackConfirmed(_ threadID: UUIDString) {
        if defaults.string(forKey: Self.takenKey) == threadID.rawValue {
            defaults.removeObject(forKey: Self.takenKey)
        }
        if handingBack == threadID { handingBack = nil }
        if self.threadID == threadID {
            state.handBackPending = false
            expirePending(generation)
        }
    }

    /// A hand-back owed from an earlier run or a lost request.
    private func resumeHandBack() {
        guard api != nil, let raw = defaults.string(forKey: Self.takenKey), let id = UUIDString(raw),
              handingBack != id, !(askedForUser && threadID == id && visible) else { return }
        handBackUntilConfirmed(id)
    }

    // MARK: Asking for the page

    private var wanted: Bool { visible && foreground && api != nil && threadID != nil }

    /// What the screen area says when there is no page: what the thread's
    /// state says, whether or not the panel is on screen, so it is drawn
    /// the same before, during and after a swipe. Only asking for the page
    /// waits for the panel to settle; an active thread's screen says it is
    /// opening until then.
    private var restingPhase: LiveViewPhase {
        guard threadID != nil else { return .idle }
        guard let thread else { return .starting }
        if thread.state == .failed { return .failed }
        if thread.waitingForSlot { return .waitingForMachine }
        if thread.state == .waking || thread.state == .pendingCreate { return .starting }
        if thread.state != .active { return wakeAsked ? .starting : .asleep }
        return .loading
    }

    private func evaluate() {
        if shouldAsk(), requestTask == nil { request() }
    }

    /// Brings the screen area to what the thread says now. Whether there is
    /// a page to ask for, and nothing in the way.
    private func shouldAsk() -> Bool {
        let resting = restingPhase
        guard wanted else {
            if case .showing = state.phase {} else { state.phase = resting }
            return false
        }
        if resting != .loading {
            dropPage(resting)
            return false
        }
        // Active.
        if case .showing = state.phase { return false }
        return !parked && !state.offline
    }

    /// The thread left `active`: its URL is revoked by the server, so the
    /// page goes too, and control is the agent's again by itself.
    private func dropPage(_ phase: LiveViewPhase) {
        if case .showing = state.phase {
            generation += 1
            requestTask?.cancel()
            requestTask = nil
            refreshTask?.cancel()
            refreshTask = nil
            askedForUser = false
        }
        state.phase = phase
    }

    /// Asks for the page, and again where that may help, all in one task:
    /// there is never a second request while one is on its way or waits.
    private func request() {
        guard let api, let threadID else { return }
        let generation = self.generation
        showLoading()
        requestTask = Task {
            while let wait = await self.ask(api, threadID, generation: generation) {
                try? await Task.sleep(for: wait)
                guard generation == self.generation, self.shouldAsk() else { break }
                self.showLoading()
            }
            if generation == self.generation { self.requestTask = nil }
        }
    }

    private func showLoading() {
        if case .showing = state.phase {} else { state.phase = .loading }
    }

    /// One request. Returns how long to wait before the next, if it failed
    /// in a way that passes by itself.
    private func ask(_ api: APIClient, _ threadID: UUIDString, generation: Int) async -> Duration? {
        do {
            let view = try await api.liveView(threadID)
            guard generation == self.generation, wanted else { return nil }
            guard view.kind == .novncPage, let url = URL(string: view.url.value),
                  let page = LiveViewPage(url: url) else {
                parked = true
                state.phase = .error("This machine's screen can't be shown in this version of Nanode.")
                return nil
            }
            shownPage = true
            state.phase = .showing(page)
            scheduleRefresh(before: view.expiresAt.date, generation: generation)
            return nil
        } catch {
            guard generation == self.generation, !Task.isCancelled else { return nil }
            return failed(error)
        }
    }

    /// Says what went wrong, and waits for the user or the thread; or
    /// returns how long to wait before asking again.
    private func failed(_ error: any Error) -> Duration? {
        guard let api = error as? APIError else {
            parked = true
            state.phase = .error("The machine's screen could not be opened.")
            return nil
        }
        switch api.code.rawValue {
        case "thread_not_active":
            parked = true
            state.phase = .asleep
        case "desktop_unavailable":
            parked = true
            state.phase = .unavailable
        case "rate_limited":
            // Six a minute per user: wait as told, and show nothing alarming.
            return api.retryAfter ?? .seconds(10)
        default:
            // The connection pill says so; try again once it is back.
            if api.isNetwork { return .seconds(5) }
            parked = true
            state.phase = .error(api.message.isEmpty ? api.code.rawValue : api.message)
        }
        return nil
    }

    /// Asks again a minute before the URL expires while the panel stays open.
    private func scheduleRefresh(before expiry: Date, generation: Int) {
        refreshTask?.cancel()
        // A minute before it expires, by the device's clock, but between 5
        // and 14 minutes: a clock that is ahead or behind can neither make
        // it ask every few seconds nor wait past the usual 15-minute life.
        let delay = min(14 * 60, max(5 * 60, expiry.timeIntervalSinceNow - 60))
        refreshTask = Task {
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled, generation == self.generation, self.wanted else { return }
            self.refreshTask = nil
            self.request()
        }
    }

    /// A control request was accepted; the event that confirms it normally
    /// follows within a second. Stop showing "pending" if it never comes.
    private func expirePending(_ generation: Int) {
        pendingTimeout?.cancel()
        pendingTimeout = Task {
            try? await Task.sleep(for: .seconds(15))
            guard !Task.isCancelled, generation == self.generation else { return }
            self.state.controlPending = false
        }
    }

    // MARK: Keepalive

    /// While the user drives, `POST …/desktop/keepalive` every minute. The
    /// first waits a minute: taking control already counted as use. Stops
    /// with control (hand back, leave, background, another thread). A
    /// failure is not shown and the next minute tries again: if control is
    /// gone, `desktop.state` says so and ends this.
    private func keepAlive() {
        guard state.userInControl, let api, let threadID else {
            keepaliveTask?.cancel()
            keepaliveTask = nil
            return
        }
        guard keepaliveTask == nil else { return }
        let generation = self.generation
        keepaliveTask = Task {
            while true {
                try? await Task.sleep(for: .seconds(60))
                guard !Task.isCancelled, generation == self.generation, self.state.userInControl else { return }
                do {
                    try await api.desktopKeepalive(threadID)
                } catch {
                    let code = (error as? APIError)?.code.rawValue ?? "failed"
                    Self.logger.debug("keepalive not sent: \(code, privacy: .public)")
                }
            }
        }
    }

    // MARK: Small things

    private static let logger = Logger(subsystem: "dev.nanode.app", category: "machine")

    private static func control(_ desktop: DesktopInfo?) -> ControlState {
        guard let desktop, desktop.running else { return .none }
        return desktop.control == .user ? .user : .agent
    }

    private static func controlMessage(_ error: any Error) -> String {
        guard let api = error as? APIError else { return "Control could not be changed" }
        switch api.code.rawValue {
        case "desktop_unavailable": return "The machine has no screen right now"
        case "thread_not_active": return "The machine isn't running"
        case "rate_limited": return "Too many requests; try again in a moment"
        default: return api.isNetwork ? "Can't reach the server" : (api.message.isEmpty ? api.code.rawValue : api.message)
        }
    }
}
