import Foundation

/// Plays the prototype's flow on one thread so motion can be judged:
/// send → thinking → streamed text → steps landing → a decision springs up →
/// approve → push → done. Timings follow the prototype (700 ms, 1.9 s,
/// 3.6 s, 6.2 s …); text streams 3 characters every 40 ms.
@MainActor
final class DemoScript {
    enum Phase: Int, Comparable {
        case sent, thinking, writing, step1, step2, step3, step4, proposal, decision
        case pushing, pushed, artifacts, summary, done

        static func < (a: Phase, b: Phase) -> Bool { a.rawValue < b.rawValue }
    }

    let threadID: String
    private weak var model: DemoAppModel?
    private let userText: String
    private let repo: String
    private var task: Task<Void, Never>?
    private var entries: [TimelineEntry] = []
    private var startedAt = Date.now
    /// Phases before this one apply instantly (for jumping into the middle).
    private var fastForward: Phase = .sent
    private(set) var finished = false

    static let approvalID = "ap-push-main"

    init(model: DemoAppModel, threadID: String, userText: String, repo: String) {
        self.model = model
        self.threadID = threadID
        self.userText = userText
        self.repo = repo
    }

    // MARK: Control

    /// Runs from the start, or jumps to `phase` and plays live from there.
    func start(jumpTo phase: Phase = .sent) {
        fastForward = phase
        startedAt = phase == .sent ? .now : Date.now.addingTimeInterval(-74)
        task?.cancel()
        task = Task { [weak self] in await self?.firstHalf() }
    }

    func decide(approve: Bool) {
        task?.cancel()
        resolveApproval(approve ? .approved : .denied)
        task = Task { [weak self] in
            guard let self else { return }
            if approve { await self.secondHalf() } else { await self.denied() }
        }
    }

    /// Jumps straight to the finished state.
    func finishInstantly() {
        task?.cancel()
        fastForward = .done
        startedAt = Date.now.addingTimeInterval(-118)
        task = Task { [weak self] in
            guard let self else { return }
            await self.firstHalf()
            self.resolveApproval(.approved)
            await self.secondHalf()
        }
    }

    func stop() {
        task?.cancel()
        guard !finished else { return }
        finished = true
        entries = entries.map { entry in
            guard case .steps(var s) = entry else { return entry }
            s.steps = s.steps.map { var st = $0; if st.status == .running { st.status = .interrupted }; return st }
            return .steps(s)
        }
        if case .approval(var a)? = entries.first(where: { if case .approval(let a) = $0 { a.resolution == .pending } else { false } }) {
            a.resolution = .cancelled(by: "you stopped the turn")
            replace(.approval(a))
        }
        // Inputs still queued are dropped with the turn.
        entries = entries.map { entry in
            guard case .userMessage(var m) = entry, m.fate == .waiting else { return entry }
            m.fate = .cancelled(reason: "you stopped the turn")
            return .userMessage(m)
        }
        stopStreaming()
        entries.append(.turnEnd(TurnEndState(id: "end", outcome: .stopped(reason: "Stopped by you"), detail: elapsedText)))
        push { t in
            t.status = ThreadStatusState(tone: .idle, mark: .stop, text: "Stopped", since: nil)
            t.pendingApproval = nil
            t.turnOpen = false
            t.tone = .idle
            // Still on: it pauses after the idle time, as a real one does.
            t.machine.status = .agentDriving
            t.machine.detail = nil
        }
        model?.updateRow(threadID) { $0.group = .earlier; $0.tone = .idle; $0.pulsing = false; $0.subtitle = "Stopped by you · now" }
    }

    /// A message sent while the turn is open: queued (or steered), then taken,
    /// then answered.
    func received(text: String, mode: SendMode) {
        let id = "m-\(UUID().uuidString.prefix(6))"
        entries.append(.userMessage(UserMessageState(id: id, text: text, isSteer: mode == .steer, fate: .waiting)))
        push()
        Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(mode == .steer ? 900 : 1600))
            guard let self, !self.finished else { return }
            self.updateMessage(id) { $0.fate = .taken }
            let replyID = "steer-reply-\(id)"
            self.entries.append(.agentText(AgentTextState(id: replyID, text: "", streaming: true)))
            self.push()
            await self.stream("Got it. I'll fold that into the next step.", into: replyID, phase: .done)
        }
    }

    // MARK: The run

    private func firstHalf() async {
        entries = [.userMessage(UserMessageState(id: "m1", text: userText, isSteer: false, fate: .waiting))]
        push { t in
            t.status = ThreadStatusState(tone: .agent, mark: .work, text: "Working", since: self.startedAt)
            t.turnOpen = true
            t.tone = .agent
            t.machine.status = .waking
            t.machine.detail = "Starting the machine"
        }
        model?.updateRow(threadID) { $0.group = .running; $0.tone = .agent; $0.pulsing = true; $0.subtitle = "Starting · now" }

        guard await pause(0.4, .sent) else { return }
        updateMessage("m1") { $0.fate = .taken }
        push { t in
            t.machine.status = .agentDriving
            t.machine.detail = "Planning"
        }

        guard await pause(0.3, .thinking) else { return }
        entries.append(.reasoning(ReasoningState(id: "r1", text: "", streaming: true)))
        push { t in
            t.status?.mark = .think
            t.status?.text = "Thinking"
        }

        guard await pause(1.2, .writing) else { return }
        replace(.reasoning(ReasoningState(
            id: "r1",
            text: "A flake that only shows on WebKit is usually timing. Reproduce first, then find what sets the total and what it races with.",
            streaming: false, durationText: "4s"
        )))
        entries.append(.agentText(AgentTextState(id: "a1", text: "", streaming: true)))
        push { t in
            t.status?.mark = .work
            t.status?.text = "Writing"
        }
        await stream(Self.t1, into: "a1", phase: .writing)

        guard await pause(max(0, 3.6 - 1.9 - Double(Self.t1.count) / 75), .step1) else { return }
        entries.append(.steps(StepsState(id: "s1", steps: [Self.step(1, .running)])))
        push { t in t.machine.detail = "Reproduce on WebKit — pnpm test:e2e --project=webkit" }
        model?.updateRow(threadID) { $0.subtitle = "Reproduce on WebKit · now" }

        guard await pause(2.6, .step2) else { return }
        setSteps("s1", [Self.step(1, .ok), Self.step(2, .running)])
        push { t in t.machine.detail = "Trace the cart total — rg \"promoTotal\" src/" }
        model?.updateRow(threadID) { $0.subtitle = "Trace the cart total · 1m" }

        guard await pause(1.4, .step3) else { return }
        setSteps("s1", [Self.step(1, .ok), Self.step(2, .ok), Self.step(3, .running)])
        push { t in t.machine.detail = "Await the promo request — edit src/cart/useCart.ts" }

        guard await pause(1.4, .step4) else { return }
        setSteps("s1", [Self.step(1, .ok), Self.step(2, .ok), Self.step(3, .ok), Self.step(4, .running)])
        push { t in t.machine.detail = "Re-run WebKit 20 times" }

        guard await pause(2.0, .proposal) else { return }
        setSteps("s1", [Self.step(1, .ok), Self.step(2, .ok), Self.step(3, .ok), Self.step(4, .ok)])
        entries.append(.agentText(AgentTextState(id: "a2", text: "", streaming: true)))
        push()
        await stream(Self.t2, into: "a2", phase: .proposal)

        guard await pause(0.8, .decision) else { return }
        let approval = Self.approval(.pending, repo: repo)
        entries.append(.approval(approval))
        push { t in
            t.pendingApproval = approval
            t.status = ThreadStatusState(tone: .user, mark: .ask, text: "Needs your decision", since: nil)
            t.tone = .user
            t.machine.detail = "Waiting for you"
        }
        model?.updateRow(threadID) { $0.group = .needsYou; $0.tone = .user; $0.pulsing = false; $0.subtitle = "Wants to push to main · now" }
    }

    private func secondHalf() async {
        push { t in
            t.pendingApproval = nil
            t.status = ThreadStatusState(tone: .agent, mark: .work, text: "Working", since: self.startedAt)
            t.tone = .agent
            t.machine.detail = "Pushing to main"
        }
        model?.updateRow(threadID) { $0.group = .running; $0.tone = .agent; $0.pulsing = true; $0.subtitle = "Pushing to main · now" }
        guard await pause(0.5, .pushing) else { return }
        entries.append(.steps(StepsState(id: "s2", steps: [Self.step(5, .running)])))
        push()

        guard await pause(2.2, .pushed) else { return }
        setSteps("s2", [Self.step(5, .ok)])
        entries.append(.quiet(QuietState(id: "q-push", text: "pushed main in \(repo) 4e1c9a2→9b07d3f", mono: true)))
        push()

        guard await pause(0.8, .artifacts) else { return }
        entries.append(.artifact(ArtifactState(id: "art-run", kind: .video, title: "WebKit, 20 of 20 runs", detail: "0:42 · 3.1 MB", expired: false, link: nil)))
        push()
        guard await pause(0.35, .artifacts) else { return }
        entries.append(.artifact(ArtifactState(id: "art-diff", kind: .diff, title: "Changes", detail: "+14 −6 · 2 files", expired: false, link: nil)))
        push()

        guard await pause(0.6, .summary) else { return }
        entries.append(.agentText(AgentTextState(id: "a3", text: "", streaming: true)))
        push()
        await stream(Self.t3, into: "a3", phase: .summary)

        guard await pause(0.5, .done) else { return }
        finish(subtitle: "Pushed to main · now")
    }

    private func denied() async {
        push { t in
            t.pendingApproval = nil
            t.status = ThreadStatusState(tone: .agent, mark: .work, text: "Working", since: self.startedAt)
            t.tone = .agent
        }
        guard await pause(0.6, .summary) else { return }
        entries.append(.agentText(AgentTextState(id: "a3", text: "", streaming: true)))
        push()
        await stream("Understood, I won't push to `main`. The fix stays on `fix/safari-flake` for you to merge.", into: "a3", phase: .summary)
        guard await pause(0.5, .done) else { return }
        finish(subtitle: "Fix on fix/safari-flake · now")
    }

    private func finish(subtitle: String) {
        finished = true
        entries.append(.turnEnd(TurnEndState(id: "end", outcome: .completed, detail: "\(elapsedText) · $0.34")))
        entries.append(.changes(ChangesState(id: "end", files: nil)))
        push { t in
            t.status = ThreadStatusState(tone: .done, mark: .done, text: "Done in \(Formats.clock(Date.now.timeIntervalSince(self.startedAt)))", since: nil)
            t.turnOpen = false
            t.tone = .done
            // Still on: it pauses after the idle time, as a real one does.
            t.machine.status = .agentDriving
            t.machine.detail = nil
        }
        model?.updateRow(threadID) { $0.group = .earlier; $0.tone = .done; $0.pulsing = false; $0.subtitle = subtitle }
    }

    // MARK: Helpers

    private var elapsedText: String {
        let s = Int(Date.now.timeIntervalSince(startedAt))
        return s >= 60 ? "\(s / 60)m \(s % 60)s" : "\(s)s"
    }

    /// Waits, unless this phase is being fast-forwarded. False when cancelled.
    private func pause(_ seconds: Double, _ phase: Phase) async -> Bool {
        if phase < fastForward { return !Task.isCancelled }
        do { try await Task.sleep(for: .seconds(seconds)) } catch { return false }
        return !Task.isCancelled
    }

    private func stream(_ text: String, into id: String, phase: Phase) async {
        if phase < fastForward {
            setText(id, text, streaming: false)
            push()
            return
        }
        var count = 0
        while count < text.count {
            count = min(text.count, count + 3)
            setText(id, String(text.prefix(count)), streaming: true)
            push()
            do { try await Task.sleep(for: .milliseconds(40)) } catch { break }
        }
        setText(id, text, streaming: false)
        push()
    }

    private func stopStreaming() {
        entries = entries.map { e in
            switch e {
            case .agentText(var a): a.streaming = false; return .agentText(a)
            case .reasoning(var r): r.streaming = false; return .reasoning(r)
            default: return e
            }
        }
    }

    private func setText(_ id: String, _ text: String, streaming: Bool) {
        if let i = entries.firstIndex(where: { $0.id == "text:\(id)" }), case .agentText(var a) = entries[i] {
            a.text = text
            a.streaming = streaming
            entries[i] = .agentText(a)
        }
    }

    private func setSteps(_ id: String, _ steps: [StepState]) {
        replace(.steps(StepsState(id: id, steps: steps)))
    }

    private func updateMessage(_ id: String, _ body: (inout UserMessageState) -> Void) {
        if let i = entries.firstIndex(where: { $0.id == "user:\(id)" }), case .userMessage(var m) = entries[i] {
            body(&m)
            entries[i] = .userMessage(m)
        }
    }

    private func resolveApproval(_ resolution: ApprovalResolution) {
        replace(.approval(Self.approval(resolution, repo: repo)))
        push { t in t.pendingApproval = nil }
    }

    private func replace(_ entry: TimelineEntry) {
        if let i = entries.firstIndex(where: { $0.id == entry.id }) { entries[i] = entry }
    }

    private func push(_ body: ((inout ThreadScreenState) -> Void)? = nil) {
        let snapshot = entries
        model?.mutate(threadID) { t in
            t.entries = snapshot
            body?(&t)
        }
    }

    // MARK: Content

    static let t1 = "I'll reproduce the flake on WebKit first, then trace where the cart total gets set. I won't change code until I know which request is racing."
    static let t2 = "Found it: the total renders before the promo request resolves, and WebKit answers later, so the test reads the old total. `useCart` now waits for the promo request; **20 of 20** WebKit runs pass. I'd like to push the fix straight to `main`."
    static let t3 = "Pushed. The cart waits for the promo request before rendering the total, and all 20 WebKit runs pass. The recording shows the last run."

    static func approval(_ resolution: ApprovalResolution, repo: String) -> ApprovalState {
        ApprovalState(
            id: approvalID,
            kind: .pushDefaultBranch,
            summary: "Push to main in \(repo)",
            details: [
                ApprovalDetail(label: "Repository", value: repo, mono: true),
                ApprovalDetail(label: "Branch", value: "main", mono: true),
                ApprovalDetail(label: "Commits", value: "4e1c9a2 → 9b07d3f", mono: true),
            ],
            resolution: resolution,
            enforced: true
        )
    }

    static func step(_ n: Int, _ status: StepStatus) -> StepState {
        let done = status == .ok
        switch n {
        case 1:
            return StepState(id: "st1", title: "Reproduce on WebKit", status: status,
                             detail: "pnpm test:e2e --project=webkit --repeat-each=20",
                             output: done ? "  ✓ cart.spec.ts:12 adds item (1.2s)\n  ✘ cart.spec.ts:31 applies promo total (3.0s)\n    Expected \"$75.60\"  Received \"$84.00\"\n  3 failed · 17 passed (41s)" : "Running 20 tests using 4 workers",
                             outputTruncated: done, durationText: done ? "41s" : nil, exitCode: nil, terminalID: "agent")
        case 2:
            return StepState(id: "st2", title: "Trace the cart total", status: status,
                             detail: "rg \"promoTotal\" src/",
                             output: done ? "src/cart/useCart.ts:48  setTotal(promoTotal ?? subtotal)\nsrc/cart/CartSummary.tsx:22  {total}" : nil,
                             outputTruncated: false, durationText: done ? "0.3s" : nil, exitCode: done ? 0 : nil, terminalID: "agent")
        case 3:
            return StepState(id: "st3", title: "Await the promo request in useCart", status: status,
                             detail: "edit src/cart/useCart.ts  +12 −4", output: nil,
                             outputTruncated: false, durationText: done ? "1.8s" : nil, exitCode: nil, terminalID: nil)
        case 4:
            return StepState(id: "st4", title: "Re-run WebKit 20 times", status: status,
                             detail: "pnpm test:e2e --project=webkit --repeat-each=20",
                             output: done ? "  20 passed (39s)" : "Running 20 tests using 4 workers",
                             outputTruncated: false, durationText: done ? "39s" : nil, exitCode: done ? 0 : nil, terminalID: "agent")
        default:
            return StepState(id: "st5", title: "Push to main", status: status,
                             detail: "git push origin HEAD:main",
                             output: done ? "To github.com:northwind/checkout-web.git\n   4e1c9a2..9b07d3f  HEAD -> main" : nil,
                             outputTruncated: false, durationText: done ? "2.2s" : nil, exitCode: done ? 0 : nil, terminalID: "agent")
        }
    }
}
