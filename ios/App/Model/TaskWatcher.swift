import Foundation
import NanodeClient
import NanodeProto
import NanodeSync

/// Samples the open thread's running tasks while someone looks at them:
/// how much each one writes (the dock's traces) and, for the task a turn
/// waits for, the last line it printed (the second line of the live row).
///
/// It reads `GET …/tasks` only while all of these hold: the screens say
/// the tasks are on screen, the thread is active, the app is in the
/// foreground and a task runs. One more reading is made when the open
/// thread wakes, to learn what its machine still runs. The routes never wake a thread, but a
/// sleeping one is not asked at all. What each reading means and when to
/// read again is ``TaskSampler``'s; this class only keeps the timer.
/// Output is read into memory for its last line and dropped: never stored,
/// never logged.
@MainActor
final class TaskWatcher {
    /// New samples for a thread's running tasks.
    var onChange: ((_ threadID: UUIDString, _ samples: [String: TaskSample]) -> Void)?

    private var engine: SyncEngine?
    /// The open thread, as the model last said.
    private var threadID: UUIDString?
    private var active = false
    private var running = false
    private var awaited: String?
    private var foreground = true
    /// The thread whose tasks the screens show.
    private var watched: UUIDString?
    /// The machine said `thread_not_active` while the list still said
    /// active: no more readings until the list catches up or the screens
    /// look again.
    private var refused = false
    /// The open thread woke: what its machine remembers is read once,
    /// whether or not anyone looks. Nothing on the stream says a frozen
    /// task runs again, and a client that connected while the thread slept
    /// was told of no tasks (`caught_up` lists none for a sleeping thread).
    private var woke = false
    private var sampler = TaskSampler()
    private var published: [String: TaskSample] = [:]
    private var loop: Task<Void, Never>?

    /// The samples of a thread's running tasks: only the open thread has any.
    func samples(for threadID: UUIDString) -> [String: TaskSample] {
        threadID == self.threadID ? published : [:]
    }

    func attach(engine: SyncEngine?) {
        if engine == nil { stop() }
        self.engine = engine
        reconsider()
    }

    /// What the open thread is now, after every redraw. `awaited` is the
    /// task the turn waits for, whose tail is read for its last line.
    func update(threadID: UUIDString?, active: Bool, running: Bool, awaited: String?) {
        if threadID != self.threadID {
            stop()
            refused = false
            woke = false
        } else if active, !self.active {
            woke = true
        }
        // Asleep, then awake again: the machine may be asked again.
        if !active { refused = false }
        self.threadID = threadID
        self.active = active
        self.running = running
        self.awaited = awaited
        reconsider()
    }

    func setForeground(_ value: Bool) {
        foreground = value
        reconsider()
    }

    /// The screens show (or stop showing) a thread's running tasks.
    func watch(_ threadID: String, _ watching: Bool) {
        guard let id = UUIDString(threadID) else { return }
        if watching {
            watched = id
            refused = false
        } else if watched == id {
            watched = nil
        }
        reconsider()
    }

    private var shouldRun: Bool {
        engine != nil && threadID != nil && active && foreground && !refused
            && (woke || (watched == threadID && running))
    }

    private func reconsider() {
        if shouldRun {
            guard loop == nil, let engine, let threadID else { return }
            loop = Task { [weak self] in await self?.run(engine: engine, threadID: threadID) }
        } else {
            stop()
        }
    }

    private func stop() {
        loop?.cancel()
        loop = nil
        // Old traces would claim a liveness nobody saw: start over next time.
        sampler = TaskSampler()
        if !published.isEmpty, let threadID {
            published = [:]
            onChange?(threadID, [:])
        }
        published = [:]
    }

    private func run(engine: SyncEngine, threadID: UUIDString) async {
        while !Task.isCancelled, self.threadID == threadID {
            do {
                let tasks = try await engine.refreshTasks(threadID)
                guard !Task.isCancelled, self.threadID == threadID else { return }
                if woke {
                    woke = false
                    // Nothing runs, or nobody looks: that one reading was all.
                    guard shouldRun else { return reconsider() }
                }
                let grew = sampler.record(tasks.map(\.info), at: Date())
                if let awaited, grew.contains(awaited) {
                    await readLastLine(engine: engine, threadID: threadID, taskID: awaited)
                    guard !Task.isCancelled, self.threadID == threadID else { return }
                }
                publish(threadID)
            } catch let error as APIError where error.code == .threadNotActive {
                // The machine is asleep, whatever the list says yet.
                refused = true
                reconsider()
                return
            } catch {
                guard !Task.isCancelled else { return }
                sampler.failed()
            }
            try? await Task.sleep(for: .seconds(sampler.delay))
        }
    }

    /// The last 2 KiB of the task's output, for its last visible line.
    private func readLastLine(engine: SyncEngine, threadID: UUIDString, taskID: String) async {
        guard let tail = try? await engine.taskOutput(threadID: threadID, taskID: taskID, offset: nil, limit: 2048)
        else { return }
        sampler.setLastLine(TaskLog.lastLine(of: tail.text), for: taskID)
    }

    private func publish(_ threadID: UUIDString) {
        guard sampler.samples != published else { return }
        published = sampler.samples
        onChange?(threadID, published)
    }
}
