import Foundation
import NanodeProto
import NanodeSync

// What the user asks of a thread besides sending to it.

extension SyncEngine {
    /// Abort the thread's open turn (`POST …/abort`).
    public func abort(_ tid: UUIDString) async throws {
        try await api.abort(tid)
    }

    /// Pause an idle thread's machine now (`POST …/pause`); `thread.patch`
    /// follows with `pausing`, then `warm`.
    public func pause(_ tid: UUIDString) async throws {
        try await api.pause(tid)
    }

    /// Start a paused or shut-down thread's machine without a message
    /// (`POST …/wake`); `thread.patch` follows with `waking`, then `active`.
    public func wake(_ tid: UUIDString) async throws {
        try await api.wake(tid)
    }

    /// Approve or deny an approval (`POST …/approvals/{id}`);
    /// `approval.resolved` follows in the log.
    public func decide(threadID tid: UUIDString, approvalID: UUIDString, decision: ApprovalDecision) async throws {
        try await api.decide(tid, approvalID: approvalID, decision: decision)
    }

    /// Archive (or unarchive) a thread.
    public func archive(_ tid: UUIDString, archived: Bool = true) async throws {
        let thread = try await api.patchThread(tid, PatchThreadRequest(archived: archived))
        if applyServerThread(thread, raw: nil) { emitThreads() }
    }

    /// Change what the thread runs on from its next turn. No `effort` runs
    /// the model at its default. Returns the server's answer.
    @discardableResult
    public func changeModel(_ tid: UUIDString, model: String, effort: String?) async throws -> NanodeThread {
        let thread = try await api.patchThread(tid, PatchThreadRequest(model: model, effort: effort))
        if applyServerThread(thread, raw: nil) { emitThreads() }
        return thread
    }

    /// Delete a thread (`DELETE`); it leaves the list and the store at once.
    public func delete(_ tid: UUIDString) async throws {
        try await api.deleteThread(tid)
        removeThread(tid)
    }

    // MARK: - Background tasks

    // The routes need an `active` thread and never wake one: asleep they
    // answer 409 `thread_not_active`, an unknown task 404 `not_found`, a
    // machine that does not answer 503 `unavailable`. Each throws that
    // ``APIError``. Task output is never stored.

    /// Read an open thread's tasks again (`GET …/tasks`), for what only the
    /// machine knows: `output_bytes`, and tasks whose events were missed.
    /// What the events said is kept; ``EngineUpdate/live(threadID:terminals:desktop:tasks:)``
    /// follows. Returns the list as the engine now holds it.
    @discardableResult
    public func refreshTasks(_ tid: UUIDString) async throws -> [BackgroundTask] {
        let askedAfter = upToDate(tid)?.log.lastApplied
        let list = try await api.tasks(tid)
        guard let open = upToDate(tid) else { return list.tasks.map { BackgroundTask(info: $0) } }
        open.log.replaceTasks(list.tasks, askedAfter: askedAfter)
        emitLive(open)
        return open.log.tasks
    }

    /// A slice of a task's output (`GET …/tasks/{task_id}/output`). Without
    /// `offset`, the last `limit` bytes (``taskOutputDefaultBytes`` when nil):
    /// the first read. To follow a running task, read again from the
    /// answer's `nextOffset`; to read further back, from an earlier offset.
    public func taskOutput(
        threadID tid: UUIDString, taskID: String, offset: Int64? = nil, limit: Int64? = nil
    ) async throws -> TaskOutput {
        try await api.taskOutput(tid, taskID: taskID, offset: offset, limit: limit)
    }

    /// Stop a running task (`POST …/tasks/{task_id}/stop`); safe to repeat.
    /// The answer goes into the thread's list at once; the `task.ended` that
    /// follows adds who stopped it. Returns the task as the engine now holds it.
    @discardableResult
    public func stopTask(threadID tid: UUIDString, taskID: String) async throws -> BackgroundTask {
        let stopped = try await api.stopTask(tid, taskID: taskID)
        guard let open = upToDate(tid) else { return BackgroundTask(info: stopped.task) }
        open.log.updateTask(stopped.task)
        emitLive(open)
        return open.log.task(id: taskID) ?? BackgroundTask(info: stopped.task)
    }
}
