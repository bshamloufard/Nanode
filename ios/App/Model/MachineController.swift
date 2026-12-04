import Foundation
import NanodeClient
import NanodeProto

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
@MainActor
final class MachineController {
    private(set) var state = MachineViewState.idle {
        didSet { if state != oldValue { onChange(state) } }
    }
    var onChange: (MachineViewState) -> Void = { _ in }
    var onMessage: (String) -> Void = { _ in }

    private var api: APIClient?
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
    /// Bumped on every leave: an answer to an older ask is thrown away
    /// (its URL never reaches the screen).
    private var generation = 0

    func attach(api: APIClient?) {
        if api == nil { _ = leave() }
        self.api = api
    }

    // MARK: Inputs

    /// The open thread changed, or something about it did. A different
    /// thread first leaves the old one.
    func update(threadID: UUIDString?, thread: NanodeThread?, desktop: DesktopInfo?,
                connection: ConnectionState, lastToolLine: String?)
    {
        if threadID != self.threadID {
            _ = leave()
            self.threadID = threadID
            visible = false
            state.lastToolLine = nil
        }
        let wasActive = self.thread?.state == .active
        self.thread = thread
        var next = state
        next.offline = connection == .offline
        // The newest tool line stays while the user drives (the thread's
        // detail is only given while the agent does).
        if let lastToolLine { next.lastToolLine = lastToolLine }
        next.control = Self.control(desktop)
        // A request is settled when the backend says what was asked.
        if next.controlPending, askedForUser == (next.control == .user) { next.controlPending = false }
        state = next
        if thread?.state == .active, !wasActive { parked = false }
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
            evaluate()
        } else {
            let keep = visible
            _ = leave()
            visible = keep
        }
    }

    // MARK: Actions

    func takeControl() {
        guard let api, let threadID, case .showing = state.phase, state.control != .user else { return }
        askedForUser = true
        state.controlPending = true
        let generation = self.generation
        Task {
            do {
                try await api.desktopControl(threadID, holder: .user)
                self.expirePending(generation)
            } catch {
                guard generation == self.generation else { return }
                self.askedForUser = false
                self.state.controlPending = false
                self.onMessage(Self.controlMessage(error))
            }
        }
    }

    func handBack() {
        guard let api, let threadID else { return }
        askedForUser = false
        state.controlPending = state.control == .user
        let generation = self.generation
        Task {
            do {
                try await api.desktopControl(threadID, holder: .agent)
                self.expirePending(generation)
            } catch {
                guard generation == self.generation else { return }
                self.state.controlPending = false
                self.onMessage(Self.controlMessage(error))
            }
        }
    }

    func retry() {
        parked = false
        if case .showing = state.phase { return }
        state.phase = .loading
        evaluate()
    }

    /// Hands control back if this visit may have taken it, and drops the
    /// page. Returns the hand-back request, for a caller that must wait for
    /// it (signing out).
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
        state.phase = .idle
        state.controlPending = false
        visible = false
        guard mustHandBack, let api, let threadID else { return nil }
        return Task { try? await api.desktopControl(threadID, holder: .agent) }
    }

    // MARK: Asking for the page

    private var wanted: Bool { visible && foreground && api != nil && threadID != nil }

    private func evaluate() {
        guard wanted else {
            if state.phase != .idle, !visible { state.phase = .idle }
            return
        }
        guard let thread else {
            dropPage(.waking)
            return
        }
        if thread.state == .failed { return dropPage(.failed) }
        if thread.waitingForSlot { return dropPage(.waitingForMachine) }
        if thread.state == .waking || thread.state == .pendingCreate { return dropPage(.waking) }
        if thread.state != .active { return dropPage(.asleep) }
        // Active.
        if case .showing = state.phase { return }
        if parked || requestTask != nil { return }
        if state.offline { return }
        request()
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

    private func request() {
        guard let api, let threadID else { return }
        let generation = self.generation
        if case .showing = state.phase {} else { state.phase = .loading }
        requestTask = Task {
            defer { if generation == self.generation { self.requestTask = nil } }
            do {
                let view = try await api.liveView(threadID)
                guard generation == self.generation, self.wanted else { return }
                guard view.kind == .novncPage, let url = URL(string: view.url.value),
                      let page = LiveViewPage(url: url) else {
                    self.parked = true
                    self.state.phase = .error("This machine's screen can't be shown in this version of Nanode.")
                    return
                }
                self.shownPage = true
                self.state.phase = .showing(page)
                self.scheduleRefresh(before: view.expiresAt.date, generation: generation)
            } catch {
                guard generation == self.generation, !Task.isCancelled else { return }
                await self.failed(error, generation: generation)
            }
        }
    }

    private func failed(_ error: any Error, generation: Int) async {
        guard let api = error as? APIError else {
            parked = true
            state.phase = .error("The machine's screen could not be opened.")
            return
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
            let wait = api.retryAfter ?? .seconds(10)
            try? await Task.sleep(for: wait)
            guard generation == self.generation, wanted else { return }
            requestTask = nil
            evaluate()
        default:
            if api.isNetwork {
                // The connection pill says so; try again once it is back.
                try? await Task.sleep(for: .seconds(5))
                guard generation == self.generation, wanted else { return }
                requestTask = nil
                evaluate()
            } else {
                parked = true
                state.phase = .error(api.message.isEmpty ? api.code.rawValue : api.message)
            }
        }
    }

    /// Asks again a minute before the URL expires while the panel stays open.
    private func scheduleRefresh(before expiry: Date, generation: Int) {
        refreshTask?.cancel()
        let delay = max(30, expiry.timeIntervalSinceNow - 60)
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

    // MARK: Small things

    private static func control(_ desktop: DesktopInfo?) -> ControlState {
        guard let desktop, desktop.running else { return .none }
        return desktop.control == .user ? .user : .agent
    }

    private static func controlMessage(_ error: any Error) -> String {
        guard let api = error as? APIError else { return "Control could not be changed" }
        switch api.code.rawValue {
        case "desktop_unavailable": return "The machine has no screen right now"
        case "thread_not_active": return "The thread is asleep"
        case "rate_limited": return "Too many requests; try again in a moment"
        default: return api.isNetwork ? "Can't reach the server" : (api.message.isEmpty ? api.code.rawValue : api.message)
        }
    }
}
