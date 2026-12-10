import Foundation

/// What the demo keeps for background work: each task's log as bytes (the
/// app reads it by byte offset, as it does from a machine) and a clock.
@MainActor
final class DemoBackgroundStore {
    var logs: [String: Data] = [SampleBackground.e2eTaskID: Data(SampleLog.e2e.utf8)]
    var tick = 0
    /// The next test the end-to-end run prints.
    var nextTest = 41
    var running: Task<Void, Never>?
}

// Background work in the demo: tasks that write, a run that ends while a
// turn waits for it, subagents that move along. No network; it exists so
// every state and every transition can be looked at.
extension DemoAppModel {
    var taskActions: TaskActions {
        TaskActions(
            read: { [weak self] threadID, taskID, offset, limit in
                try? await Task.sleep(for: .milliseconds(250))
                guard let self, let thread = self.state(of: threadID) else { return .failure(.gone) }
                if thread.tasks.reach == .asleep { return .failure(.asleep) }
                guard let task = thread.tasks.task(taskID) else { return .failure(.gone) }
                if task.status == .lost { return .failure(.gone) }
                let data = self.demoLog(task)
                let total = data.count
                let start = min(total, Int(offset ?? Int64(max(0, total - limit))))
                let end = min(total, start + limit)
                return .success(TaskOutputPage(
                    text: String(decoding: data[start..<end], as: UTF8.self), offset: Int64(start),
                    nextOffset: Int64(end), totalBytes: Int64(total), status: task.status))
            },
            stop: { [weak self] threadID, taskID in
                try? await Task.sleep(for: .milliseconds(500))
                self?.endTask(taskID, in: threadID, as: .stopped(by: .user))
                return nil
            },
            watch: { _, _ in }
        )
    }

    /// A task's log: what the demo has written for it, or a few lines made
    /// from its command.
    private func demoLog(_ task: TaskRowState) -> Data {
        if let data = background.logs[task.id] { return data }
        var text = "\u{1B}[2m$ \(task.command)\u{1B}[0m\n"
        switch task.status {
        case .failed:
            text += " \u{1B}[32m✓\u{1B}[0m resize.test.ts (18 tests) 412ms\n"
            text += " \u{1B}[31m✘\u{1B}[0m avif.test.ts (6 tests | 2 failed) 3301ms\n"
            text += "   \u{1B}[31m×\u{1B}[0m keeps the alpha channel\n     AssertionError: expected 3 channels to be 4\n"
            text += "   \u{1B}[31m×\u{1B}[0m encodes a 10-bit source\n     Error: heif: Unsupported bit depth\n\n"
            text += " Test Files  \u{1B}[31m1 failed\u{1B}[0m | 1 passed (2)\n      Tests  \u{1B}[31m2 failed\u{1B}[0m | 22 passed (24)\n"
        case .finished where task.id == "t-ok":
            break
        default:
            text += "ready in 812 ms\n\n  ➜  Local:   http://localhost:3000/\n  ➜  Network: use --host to expose\n"
        }
        return Data(text.utf8)
    }

    /// Moves a running task to the ended ones and says so in the timeline.
    /// A turn that was waiting for it carries on, briefly, and ends.
    func endTask(_ taskID: String, in threadID: String, as status: TaskStatus) {
        var wasAwaited = false
        mutate(threadID) { t in
            guard let i = t.tasks.running.firstIndex(where: { $0.id == taskID }) else { return }
            var task = t.tasks.running.remove(at: i)
            task.status = status
            task.durationText = Self.spent(since: task.startedAt)
            task.activity = []
            t.tasks.ended.insert(task, at: 0)
            t.entries.append(.taskMoment(TaskMomentState(
                id: "tm-\(taskID)-\(UUID().uuidString.prefix(4))", taskID: taskID, title: task.title,
                kind: .ended(status), durationText: task.durationText)))
            if t.status?.taskID == taskID {
                wasAwaited = true
                t.status = StatusPillState(tone: .agent, pulsing: true, text: "Working", since: t.status?.since, action: .stop)
            }
        }
        guard wasAwaited else { return }
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(2.5))
            self?.mutate(threadID) { t in
                let text = status == .failed(exitCode: 1)
                    ? "The suite finished: **63 passed, 1 failed**. The saved-card test still times out, on a different locator this time. The output has the trace."
                    : "The run was stopped before it finished, so I can't say the suite passes."
                t.entries.append(.agentText(AgentTextState(id: "after-\(taskID)", text: text, streaming: false)))
                t.entries.append(.turnEnd(TurnEndState(id: "end-\(taskID)", outcome: .completed, detail: "7m 4s · $0.41")))
                t.status = StatusPillState(tone: .done, pulsing: false, text: "Done", since: nil, action: nil)
                t.tone = .done
                t.turnOpen = false
            }
            self?.updateRow(threadID) { $0.group = .earlier; $0.tone = .done; $0.pulsing = false; $0.subtitle = "Done · now" }
        }
    }

    private static func spent(since start: Date) -> String {
        let s = max(0, Int(Date.now.timeIntervalSince(start)))
        if s < 60 { return "\(s)s" }
        if s < 3600 { return "\(s / 60)m \(s % 60)s" }
        return "\(s / 3600)h \(s / 60 % 60)m"
    }

    /// The demo's clock: every second and a half the tasks write and the
    /// subagents take a step.
    func startBackgroundDemo() {
        background.running?.cancel()
        background.running = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(1500))
                guard let self else { return }
                self.background.tick += 1
                self.tickTasks()
                self.tickAgents()
            }
        }
    }

    private func tickTasks() {
        let tick = background.tick
        // The end-to-end run prints a test or two, then ends with one failed.
        if state(of: "waiting")?.tasks.running.contains(where: { $0.id == SampleBackground.e2eTaskID }) == true {
            if background.nextTest > 64 {
                endTask(SampleBackground.e2eTaskID, in: "waiting", as: .failed(exitCode: 1))
            } else {
                let count = 1 + tick % 2
                var wrote = ""
                var last = ""
                for _ in 0..<count where background.nextTest <= 64 {
                    wrote += SampleLog.passed(background.nextTest)
                    last = SampleLog.plain(background.nextTest)
                    background.nextTest += 1
                }
                background.logs[SampleBackground.e2eTaskID, default: Data()].append(Data(wrote.utf8))
                let bytes = Int64(background.logs[SampleBackground.e2eTaskID]?.count ?? 0)
                mutate("waiting") { t in
                    Self.sample(&t, SampleBackground.e2eTaskID, 0.35 * Double(count) + Double(tick % 3) * 0.1, bytes: bytes, line: last)
                }
            }
        }
        for id in ["waiting", "tasks"] {
            mutate(id) { t in
                // A server is mostly quiet; a build is busy.
                Self.sample(&t, SampleBackground.devTaskID, tick % 5 == 0 ? 0.3 : 0, bytes: nil, line: nil)
                Self.sample(&t, SampleBackground.buildTaskID, [0.6, 0.9, 0.3, 0.8, 0.5][tick % 5], bytes: nil,
                            line: ["○ Compiling /product/[slug] ...", "✓ Compiled /product/[slug] in 4.1s", "○ Collecting page data ...",
                                   "○ Generating static pages (18/64)", "○ Generating static pages (41/64)"][tick % 5])
            }
        }
    }

    private static func sample(_ t: inout ThreadScreenState, _ taskID: String, _ value: Double, bytes: Int64?, line: String?) {
        guard let i = t.tasks.running.firstIndex(where: { $0.id == taskID }) else { return }
        t.tasks.running[i].activity = Array((t.tasks.running[i].activity + [min(1, value)]).suffix(5))
        if let bytes { t.tasks.running[i].outputBytes = bytes }
        if value > 0 { t.tasks.running[i].lastOutputAt = .now }
        if let line {
            t.tasks.running[i].lastLine = line
            if t.status?.taskID == taskID { t.status?.line = .output(line) }
        }
    }

    private func tickAgents() {
        let tick = background.tick
        guard let thread = state(of: "agents"), thread.turnOpen else { return }
        let calls = [
            "Read the refund handler", "Search for Math.round", "Read the ledger writer", "Run the refund tests",
            "Read packages/money/src/round.ts", "Check the currency table", "Compare with the order builder",
        ]
        mutate("agents") { t in
            guard let e = t.entries.firstIndex(where: { $0.id == "agents:ag" }), case .agents(var card) = t.entries[e] else { return }
            for i in card.agents.indices where card.agents[i].status == .running {
                // The two that are still working take turns, so their
                // calls interleave as they do for real.
                guard (tick + i) % 2 == 0 else { continue }
                var agent = card.agents[i]
                if let last = agent.steps.indices.last, agent.steps[last].status == .running {
                    agent.steps[last].status = .ok
                    agent.steps[last].durationText = "1.5s"
                }
                let limit = agent.id == "ag-3" ? 5 : 9
                if agent.steps.count >= limit {
                    agent.status = .ok
                    agent.durationText = Self.spent(since: agent.startedAt ?? .now)
                    agent.result = agent.id == "ag-3"
                        ? "Refunds round on the sum, like the cart. They are not where the cent goes."
                        : "The smallest cart is three of one item at $33.35 with a 15% promo: the API rounds each line, the app rounds the sum. Test added in `packages/money/test/total.prop.test.ts`."
                } else {
                    let n = agent.steps.count
                    agent.steps.append(StepState(
                        id: "\(agent.id)-live-\(n)", title: calls[(n + i * 3) % calls.count], status: .running,
                        detail: "read api/src/refunds/\(n).ts", output: nil, outputTruncated: false, durationText: nil,
                        exitCode: nil, terminalID: nil))
                }
                card.agents[i] = agent
            }
            t.entries[e] = .agents(card)
            guard card.working == 0 else { return }
            t.entries.append(.agentText(AgentTextState(
                id: "ag-summary",
                text: "Found it. The order builder rounds **each line**; the cart and the receipt round **the sum**. Three of an item at $33.35 with 15% off is $85.04 one way and $85.05 the other. Refunds are not involved.",
                streaming: false)))
            t.entries.append(.turnEnd(TurnEndState(id: "ag-end", outcome: .completed, detail: "2m 9s · $0.52")))
            t.status = StatusPillState(tone: .done, pulsing: false, text: "Done", since: nil, action: nil)
            t.tone = .done
            t.turnOpen = false
        }
    }
}
