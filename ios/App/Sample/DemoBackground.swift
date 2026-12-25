import Foundation
import NanodeProto
import NanodeSync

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

// Background work in the demo: tasks that write, and a run that ends while
// a turn waits for it. No network; it exists so every state and every
// transition can be looked at.
extension DemoAppModel {
    var taskActions: TaskActions {
        TaskActions(
            read: { [weak self] threadID, taskID, offset, limit in
                try? await Task.sleep(for: .milliseconds(250))
                guard let self, let tasks = self.tasks(of: threadID) else { return .failure(.gone) }
                if tasks.reach == .asleep { return .failure(.asleep) }
                guard let task = tasks.task(taskID) else { return .failure(.gone) }
                if task.status == .lost { return .failure(.gone) }
                let data = self.demoLog(task)
                let total = data.count
                let start = min(total, Int(offset ?? Int64(max(0, total - limit))))
                let end = min(total, start + limit)
                return .success(
                    TaskOutputPage(
                        text: String(decoding: data[start..<end], as: UTF8.self), offset: Int64(start),
                        nextOffset: Int64(end), totalBytes: Int64(total), status: task.status))
            },
            stop: { [weak self] threadID, taskID in
                try? await Task.sleep(for: .milliseconds(500))
                self?.endTask(taskID, in: threadID) { $0.endTask(taskID, .stopped, by: .user) }
                return nil
            },
            watch: { _, _ in }
        )
    }

    /// A task's log: the end-to-end run's own, or a few lines made for the rest.
    private func demoLog(_ task: TaskRowState) -> Data {
        if let log = background.logs[task.id] { return log }
        let text =
            switch task.id {
            case SampleBackground.devTaskID:
                "▲ Next.js 15.1.2\n- Local: http://localhost:3000\n\n✓ Ready in 1.4s\n"
                    + (0..<40).map { "GET /checkout 200 in \(30 + $0 % 17)ms\n" }.joined()
            case SampleBackground.buildTaskID:
                "$ ANALYZE=1 pnpm build --filter=web\n\n▲ Next.js 15.1.2\n  Creating an optimized production build ...\n"
            default:
                "$ \(task.command)\n\nDone.\n"
            }
        return Data(text.utf8)
    }

    /// A task is over. A turn that was waiting for it carries on, briefly,
    /// and ends.
    private func endTask(_ taskID: String, in threadID: String, _ end: (inout DemoThread) -> Void) {
        let wasAwaited = threadID == "waiting" && taskID == SampleBackground.e2eTaskID
        var failed = false
        change(threadID) { thread in
            thread.wind(ago: 0)
            end(&thread)
            failed = thread.tasks.first { $0.id == taskID }?.info.exitCode.map { $0 != 0 } ?? false
        }
        if wasAwaited { player(for: threadID).play(DemoStories.suiteEnded(failed: failed)) }
    }

    /// The demo's clock: every second and a half the tasks write.
    func startBackgroundDemo() {
        background.running?.cancel()
        background.running = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(1500))
                guard let self else { return }
                self.background.tick += 1
                self.tickTasks()
            }
        }
    }

    private func tickTasks() {
        let tick = background.tick
        // The end-to-end run prints a test or two, then ends with one failed.
        if tasks(of: "waiting")?.running.contains(where: { $0.id == SampleBackground.e2eTaskID }) == true {
            if background.nextTest > 64 {
                endTask(SampleBackground.e2eTaskID, in: "waiting") {
                    $0.endTask(SampleBackground.e2eTaskID, .exited, exit: 1)
                }
            } else {
                let count = 1 + tick % 2
                var wrote = "", last = ""
                for _ in 0..<count where background.nextTest <= 64 {
                    wrote += SampleLog.passed(background.nextTest)
                    last = SampleLog.plain(background.nextTest)
                    background.nextTest += 1
                }
                background.logs[SampleBackground.e2eTaskID, default: Data()].append(Data(wrote.utf8))
                let bytes = Int64(background.logs[SampleBackground.e2eTaskID]?.count ?? 0)
                change("waiting") {
                    $0.prints(
                        SampleBackground.e2eTaskID, 0.35 * Double(count) + Double(tick % 3) * 0.1, line: last,
                        bytes: bytes)
                }
            }
        }
        for id in ["waiting", "tasks"] {
            change(id) { thread in
                // A server is mostly quiet; a build is busy.
                thread.prints(SampleBackground.devTaskID, tick % 5 == 0 ? 0.3 : 0)
                thread.prints(
                    SampleBackground.buildTaskID, [0.6, 0.9, 0.3, 0.8, 0.5][tick % 5],
                    line: [
                        "○ Compiling /product/[slug] ...", "✓ Compiled /product/[slug] in 4.1s",
                        "○ Collecting page data ...",
                        "○ Generating static pages (18/64)", "○ Generating static pages (41/64)",
                    ][tick % 5])
            }
        }
    }
}

private extension DemoThread {
    /// A running task wrote `amount` (0...1) since the last look.
    mutating func prints(_ task: String, _ amount: Double, line: String? = nil, bytes: Int64? = nil) {
        guard var sample = samples[task] else { return }
        sample.activity = Array((sample.activity + [min(1, amount)]).suffix(5))
        if amount > 0 { sample.lastOutputAt = .now }
        if let line { sample.lastLine = line }
        samples[task] = sample
        if let bytes, let i = tasks.firstIndex(where: { $0.id == task }) { tasks[i].info.outputBytes = bytes }
    }
}
