import Foundation
import NanodeProto

/// What the task watcher has seen of one running task. Only what a glance
/// needs: never its output, only the last visible line of it.
nonisolated struct TaskSample: Sendable, Equatable {
    /// How much it wrote in each of the last readings, oldest first, each
    /// 0...1 (see ``TaskSampler/activity(bytes:seconds:)``).
    var activity: [Double] = []
    /// The last visible line of its output, when its tail was read.
    var lastLine: String?
    /// When its output was last seen to grow.
    var lastOutputAt: Date?
    /// Since when it is known to have printed nothing: its last output, or,
    /// before any was seen, the first reading. Never later than the truth.
    var quietSince: Date?
}

/// The task watcher's decisions, apart from its timer and requests: what
/// each reading of a thread's tasks means, and when to read again. Pure,
/// so it is tested without a clock or a network.
nonisolated struct TaskSampler: Sendable {
    /// While something changes: every two seconds.
    static let fast: TimeInterval = 2
    /// After `roundsBeforeSlow` readings with no change: every five.
    static let slow: TimeInterval = 5
    static let roundsBeforeSlow = 3
    /// After a failed reading the wait doubles from `slow` up to this, so
    /// an unreachable machine is not asked every two seconds.
    static let longestWait: TimeInterval = 30
    /// The trace in a dock chip has this many bars.
    static let kept = 5

    /// By running task id.
    private(set) var samples: [String: TaskSample] = [:]
    /// Each running task's size and when it was read.
    private var seen: [String: (bytes: Int64, at: Date)] = [:]
    private(set) var unchangedRounds = 0
    private(set) var failures = 0

    init() {}

    /// How long to wait before the next reading.
    var delay: TimeInterval {
        if failures > 0 {
            return min(Self.longestWait, Self.slow * pow(2, Double(failures - 1)))
        }
        return unchangedRounds >= Self.roundsBeforeSlow ? Self.slow : Self.fast
    }

    /// One reading of the thread's tasks (`GET …/tasks`). Returns the ids of
    /// the running tasks whose output grew since the last reading, and of
    /// those seen for the first time with some output: the ones whose tail
    /// is worth reading.
    @discardableResult
    mutating func record(_ tasks: [TaskInfo], at now: Date) -> Set<String> {
        failures = 0
        let running = tasks.filter { $0.state == .running }
        var grew = Set<String>()
        // A task that came or went is a change, like output.
        var changed = Set(running.map(\.taskID)) != Set(seen.keys)
        var next: [String: TaskSample] = [:]
        for task in running {
            var sample = samples[task.taskID] ?? TaskSample()
            if let before = seen[task.taskID] {
                let bytes = task.outputBytes - before.bytes
                sample.activity = Array(
                    (sample.activity + [Self.activity(bytes: bytes, seconds: now.timeIntervalSince(before.at))])
                        .suffix(Self.kept))
                if bytes > 0 {
                    sample.lastOutputAt = now
                    sample.quietSince = now
                    grew.insert(task.taskID)
                    changed = true
                }
            } else {
                // Nothing is known of what it did before this reading.
                sample.quietSince = now
                if task.outputBytes > 0 { grew.insert(task.taskID) }
            }
            seen[task.taskID] = (task.outputBytes, now)
            next[task.taskID] = sample
        }
        seen = seen.filter { next[$0.key] != nil }
        samples = next
        unchangedRounds = changed ? 0 : unchangedRounds + 1
        return grew
    }

    /// A reading failed (the machine did not answer, the network is down).
    mutating func failed() {
        failures += 1
    }

    /// The last visible line of a task's tail. A tail with no visible line
    /// keeps the one before: it is still the last thing the task printed.
    mutating func setLastLine(_ line: String?, for taskID: String) {
        guard let line, samples[taskID] != nil else { return }
        samples[taskID]?.lastLine = line
    }

    /// How much a task wrote between two readings, as a bar from 0 to 1.
    ///
    /// Zero for nothing written. Otherwise the rate in bytes per second on
    /// a log scale, `0.15 + 0.85 × log10(1 + rate) / 6`, capped at 1: one
    /// byte a second still shows a bar (0.18), a few lines a second sit
    /// near the middle (100 B/s: 0.43; 10 KB/s: 0.72) and a megabyte a
    /// second fills it. A test runner's trickle and a build's flood both
    /// read, and neither flattens the other.
    static func activity(bytes: Int64, seconds: TimeInterval) -> Double {
        guard bytes > 0 else { return 0 }
        // Readings come at least a second or two apart; a shorter gap (a
        // reading right after a restart) must not make a few bytes a flood.
        let rate = Double(bytes) / max(seconds, 0.5)
        return min(1, 0.15 + 0.85 * log10(1 + rate) / 6)
    }
}
