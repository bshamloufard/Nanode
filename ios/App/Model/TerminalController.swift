import Foundation
import NanodeClient
import NanodeProto

/// The machine panel's terminal (handoff section 6, Terminal; section 8,
/// items 6 and 7), on the engine's terminal channels.
///
/// Attached only while the terminal area is on screen with an emulator,
/// the app active and a thread open; detached on every way out. Attaching
/// by itself never starts a machine (`no_wake`): asleep, it waits for the
/// user's tap or a message. Output
/// goes straight to the emulator through the pipe and is never kept.
/// Before every attach the emulator is emptied: the server replays the
/// terminal's scrollback from the start each time.
@MainActor
final class TerminalController {
    var onChange: (TerminalPanelState) -> Void = { _ in }
    let pipe = TerminalPipe()

    private(set) var state = TerminalPanelState.idle {
        didSet { if state != oldValue { onChange(state) } }
    }

    private var engine: SyncEngine?
    private var threadID: UUIDString?
    private var infos: [TerminalInfo] = []
    private var connected = false
    private var thread: NanodeThread?
    private var threadActive: Bool { thread?.state == .active }
    /// Its machine is not running and not starting: only the user (or a
    /// message) starts it.
    private var threadAsleep: Bool {
        guard let thread, !thread.archived else { return false }
        return [.pausing, .warm, .archiving, .cold].contains(thread.state)
    }
    /// The user asked for the machine; its `waking` has not come yet.
    private var wakeAsked = false

    /// What the terminal area says while nothing is attached: what the
    /// thread's state says, on screen or not, so the panel is drawn the
    /// same before, during and after a swipe. Only attaching waits for the
    /// panel to settle.
    private var restingPhase: TerminalPhase {
        guard threadID != nil, let thread, !thread.archived else { return .idle }
        if threadAsleep { return wakeAsked ? .opening(wakes: true) : .asleep }
        switch thread.state {
        case .active: return .opening(wakes: false)
        case .failed, .deleting: return .idle
        default: return .opening(wakes: true)
        }
    }
    private var areaVisible = false
    private var foreground = true

    /// The attach on screen; dead once its stream ends.
    private var handle: TerminalHandle?
    private var reader: Task<Void, Never>?
    private var opening: Task<Void, Never>?
    /// Bumped on every attach and every leave: a late answer of an old
    /// attach changes nothing.
    private var generation = 0
    /// One attach again after the server ended an attach by itself.
    private var reattachBudget = 1
    /// A new terminal whose answer was lost: the ids known before it, so
    /// the one `terminal.opened` announces is attached instead of asking again.
    private var newSince: Set<String>?
    /// Input and resizes, in order, one at a time.
    private var queue: AsyncStream<Op>.Continuation?
    private var queueTask: Task<Void, Never>?

    private enum Op {
        case input(TerminalChannel, Data)
        case resize(TerminalChannel, Int, Int)
    }

    init() {
        pipe.onSurfaceChange = { [weak self] in self?.reconsider() }
    }

    // MARK: What the model tells it

    func attach(engine: SyncEngine?) {
        leave()
        queue?.finish()
        queueTask?.cancel()
        self.engine = engine
        guard let engine else { return }
        let (stream, continuation) = AsyncStream<Op>.makeStream()
        queue = continuation
        queueTask = Task {
            for await op in stream {
                switch op {
                case .input(let channel, let data): await engine.sendInput(channel: channel, data)
                case .resize(let channel, let cols, let rows):
                    try? await engine.resizeTerminal(channel: channel, cols: cols, rows: rows)
                }
            }
        }
    }

    /// The open thread, its terminals and its state.
    func update(threadID: UUIDString?, terminals: [TerminalInfo]?, thread: NanodeThread?) {
        if threadID != self.threadID {
            leave()
            // The last thread's output does not stay under this one.
            pipe.reset()
            self.threadID = threadID
            infos = []
            newSince = nil
            state = TerminalPanelState(
                terminals: Self.tabs([]), selectedID: state.selectedID, phase: .idle,
                notice: nil, expandRequest: state.expandRequest)
            setSelected(TerminalPanelState.agentID)
            wakeAsked = false
        }
        let wasAsleep = threadAsleep
        self.thread = thread
        if !threadAsleep { wakeAsked = false }
        if let terminals {
            infos = terminals
            state.terminals = Self.tabs(terminals)
            adoptNewTerminal()
        }
        if case .opening = state.phase { state.phase = .opening(wakes: !threadActive) }
        // Off screen it says what the thread's state says.
        if handle == nil, opening == nil, !wanted { state.phase = restingPhase }
        // Started (by the user's tap or a message): attach now.
        if wasAsleep, !threadAsleep, handle == nil, opening == nil, wanted {
            switch state.phase {
            case .asleep, .opening:
                reattachBudget = 1
                attachSelected()
            default: break
            }
        }
    }

    /// The user tapped to start the machine (here or on the screen): it
    /// says it is starting until the thread's states follow.
    func setWakeAsked(_ value: Bool) {
        wakeAsked = value
        guard handle == nil, opening == nil else { return }
        switch state.phase {
        case .asleep, .opening, .idle: state.phase = restingPhase
        default: break
        }
    }

    func setConnected(_ value: Bool) {
        guard value != connected else { return }
        connected = value
        if value, case .connecting = state.phase { attachSelected() }
    }

    func setForeground(_ value: Bool) {
        foreground = value
        reconsider()
    }

    /// The thread on screen asks for a terminal (a step's "Open in terminal").
    func show(_ terminalID: String) {
        state.expandRequest += 1
        select(terminalID)
    }

    // MARK: What the screen asks

    var actions: TerminalActions {
        TerminalActions(
            visible: { [weak self] value in
                self?.areaVisible = value
                self?.reconsider()
            },
            select: { [weak self] id in self?.select(id) },
            newTerminal: { [weak self] in self?.openNew() },
            retry: { [weak self] in
                self?.reattachBudget = 1
                self?.attachSelected(wake: true)
            },
            send: { [weak self] data in self?.send(data) },
            resize: { [weak self] cols, rows in self?.resize(cols: cols, rows: rows) }
        )
    }

    private var wanted: Bool { areaVisible && foreground && threadID != nil && engine != nil && pipe.hasSurface }

    private func reconsider() {
        if wanted {
            if handle == nil && opening == nil { attachSelected() }
        } else {
            leave()
        }
    }

    private func select(_ id: String) {
        guard id != state.selectedID || handle == nil else { return }
        leave()
        setSelected(id)
        state.notice = nil
        reattachBudget = 1
        if wanted { attachSelected() }
    }

    /// The only writer of the terminal on screen: a different terminal
    /// starts on an empty emulator, so no output of one shows under another.
    private func setSelected(_ id: String) {
        guard id != state.selectedID else { return }
        pipe.reset()
        state.selectedID = id
    }

    // MARK: Attaching

    /// `wake`: only for the user's own "Open again"; every attach the
    /// controller makes by itself leaves a sleeping machine asleep.
    private func attachSelected(wake: Bool = false) {
        guard wanted, let engine, let threadID else { return }
        leave(keepPhase: true)
        guard connected else {
            state.phase = .connecting
            return
        }
        if !wake, threadAsleep {
            state.phase = restingPhase
            return
        }
        generation += 1
        let mine = generation
        let target = state.selectedID
        let size = Self.clamped(pipe.gridSize)
        state.phase = .opening(wakes: !threadActive)
        opening = Task {
            do {
                let handle = try await engine.openTerminal(
                    threadID: threadID, terminalID: target, cols: size.cols, rows: size.rows, wake: wake)
                guard mine == self.generation else {
                    await engine.detachTerminal(channel: handle.channel)
                    return
                }
                self.opening = nil
                self.begin(handle, generation: mine)
            } catch {
                guard mine == self.generation else { return }
                self.opening = nil
                self.openFailed(error, target: target, woke: wake)
            }
        }
    }

    /// A new terminal of the user's own: `term.open` without an id, once.
    private func openNew() {
        guard wanted, let engine, let threadID else { return }
        guard connected else {
            state.phase = .stopped(message: "Not connected. A new terminal opens once the connection is back.", retry: false)
            return
        }
        leave(keepPhase: true)
        generation += 1
        let mine = generation
        let known = Set(infos.map(\.terminalID))
        let size = Self.clamped(pipe.gridSize)
        state.phase = .opening(wakes: !threadActive)
        state.notice = nil
        opening = Task {
            do {
                let handle = try await engine.openTerminal(
                    threadID: threadID, terminalID: nil, cols: size.cols, rows: size.rows)
                guard mine == self.generation else {
                    await engine.detachTerminal(channel: handle.channel)
                    return
                }
                self.opening = nil
                self.setSelected(handle.terminalID)
                self.begin(handle, generation: mine)
            } catch {
                guard mine == self.generation else { return }
                self.opening = nil
                if let api = error as? APIError, api.isNetwork || api.code == .unavailable {
                    // The answer may be lost while the terminal exists: never
                    // ask again; take the one `terminal.opened` announces.
                    self.newSince = known
                    self.state.phase = .connecting
                    self.adoptNewTerminal()
                } else {
                    self.openFailed(error, target: nil, woke: true)
                }
            }
        }
    }

    /// After a lost answer to a new terminal: the user terminal that
    /// appeared since is the one it made.
    private func adoptNewTerminal() {
        guard let known = newSince,
              let new = infos.first(where: { $0.owner == .user && !known.contains($0.terminalID) }) else { return }
        newSince = nil
        setSelected(new.terminalID)
        reattachBudget = 1
        if wanted { attachSelected() }
    }

    private func begin(_ handle: TerminalHandle, generation mine: Int) {
        self.handle = handle
        // The scrollback comes again from the start: an empty screen first.
        pipe.reset()
        state.phase = .live
        let output = handle.output
        reader = Task {
            for await event in output {
                guard mine == self.generation else { return }
                switch event {
                case .output(let data): self.pipe.feed(data)
                case .ended(let end): self.ended(end, generation: mine)
                }
            }
        }
        // The grid may have changed while the attach was on its way.
        resize(cols: pipe.gridSize.cols, rows: pipe.gridSize.rows)
    }

    private func ended(_ end: TerminalEnd, generation mine: Int) {
        guard mine == generation else { return }
        handle = nil
        reader = nil
        switch end {
        case .exited(let code):
            let id = state.selectedID
            infos.removeAll { $0.terminalID == id }
            state.terminals = Self.tabs(infos)
            state.notice = "\(id == TerminalPanelState.agentID ? "The agent's terminal" : "The terminal") exited with code \(code)."
            state.phase = .stopped(message: "Exited with code \(code).", retry: id == TerminalPanelState.agentID)
            setSelected(TerminalPanelState.agentID)
        case .detached:
            // Not by us (ours change the generation first): the thread went
            // to sleep or its machine's connection was lost. Once more,
            // then say so.
            guard wanted else { return }
            if reattachBudget > 0 {
                reattachBudget -= 1
                attachSelected()
            } else {
                state.phase = .stopped(
                    message: "The terminal closed. The machine may be paused: typing a message wakes it, and so does opening the terminal again.",
                    retry: true)
            }
        case .connectionLost:
            guard wanted else { return }
            if connected { attachSelected() } else { state.phase = .connecting }
        }
    }

    private func openFailed(_ error: any Error, target: String?, woke: Bool) {
        if error is CancellationError { return }
        guard let api = error as? APIError else {
            state.phase = .stopped(message: "The terminal did not open.", retry: true)
            return
        }
        if api.isNetwork || api.code == .clientNotConnected {
            state.phase = .connecting
            if connected { Task { try? await Task.sleep(for: .seconds(1)); if case .connecting = self.state.phase { self.attachSelected(wake: woke) } } }
            return
        }
        switch api.code {
        case .terminalNotFound:
            // Gone: the list is refreshed by its events; the agent's is the fallback.
            if let target, target != TerminalPanelState.agentID {
                infos.removeAll { $0.terminalID == target }
                state.terminals = Self.tabs(infos)
                state.notice = "That terminal has ended."
                setSelected(TerminalPanelState.agentID)
                attachSelected()
            } else {
                state.phase = .stopped(message: "The agent's terminal is not there.", retry: true)
            }
        case .terminalLimit:
            state.phase = .stopped(
                message: "Too many terminals are open. Close one by typing exit in it, or switch to one that is open.",
                retry: false)
        case .threadNotActive where !woke && thread?.state != .failed && thread?.archived != true:
            // Refused for being asleep (it paused before its state came).
            state.phase = wakeAsked ? .opening(wakes: true) : .asleep
        case .threadNotActive:
            state.phase = .stopped(message: "This thread cannot run (it failed or is archived).", retry: false)
        case .unavailable:
            state.phase = .stopped(message: "The machine did not wake in time.", retry: true)
        default:
            state.phase = .stopped(message: api.message.isEmpty ? "The terminal did not open." : api.message, retry: true)
        }
    }

    // MARK: Input

    private func send(_ data: Data) {
        guard let handle, !data.isEmpty else { return }
        queue?.yield(.input(handle.channel, data))
    }

    private func resize(cols: Int, rows: Int) {
        guard let handle else { return }
        let size = Self.clamped((cols, rows))
        queue?.yield(.resize(handle.channel, size.cols, size.rows))
    }

    // MARK: Leaving

    /// Detaches what is attached and stops waiting for an attach.
    func leave(keepPhase: Bool = false) {
        generation += 1
        opening?.cancel()
        opening = nil
        reader?.cancel()
        reader = nil
        if let handle, let engine {
            let channel = handle.channel
            Task { await engine.detachTerminal(channel: channel) }
        }
        handle = nil
        if !keepPhase { state.phase = restingPhase }
    }

    // MARK: Small things

    static func clamped(_ size: (cols: Int, rows: Int)) -> (cols: Int, rows: Int) {
        (min(500, max(2, size.cols)), min(200, max(1, size.rows)))
    }

    /// The agent's first, then the user's in the order the server made them.
    static func tabs(_ infos: [TerminalInfo]) -> [TerminalTabState] {
        var tabs = [TerminalTabState(id: TerminalPanelState.agentID, title: "Agent's terminal", isAgent: true)]
        let users = infos.filter { $0.terminalID != TerminalPanelState.agentID }
        for (index, info) in users.enumerated() {
            let title = info.title.isEmpty || info.title == info.terminalID ? "Terminal \(index + 1)" : info.title
            tabs.append(TerminalTabState(id: info.terminalID, title: title, isAgent: false))
        }
        return tabs
    }
}
