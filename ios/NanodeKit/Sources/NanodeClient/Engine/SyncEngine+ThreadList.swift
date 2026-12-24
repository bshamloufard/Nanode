import Foundation
import NanodeProto
import NanodeSync

// The list of threads.

extension SyncEngine {
    /// The thread list: the server's (archived included, `deleting` left
    /// out), and threads created here and not yet acknowledged, newest
    /// activity first. One read here is read, though the server may not
    /// know it yet.
    public func currentThreads() -> [NanodeThread] {
        var all = threads
        for (tid, mark) in reads {
            if let known = all[tid]?.lastReadSeq, mark.highest > known { all[tid]?.lastReadSeq = mark.highest }
        }
        for row in outbox.rows {
            guard case .createThread(let body) = row.kind, all[row.threadID] == nil else { continue }
            let title =
                body.title ?? body.message.map { String($0.text.prefix(80)) }.flatMap { $0.isEmpty ? nil : $0 }
                ?? "New thread"
            all[row.threadID] = NanodeThread(
                id: row.threadID, title: title, repo: body.repo, model: body.model ?? "", state: .pendingCreate,
                rev: 0, lastSeq: 0, lastReadSeq: 0, lastActivityAt: row.createdAt, createdAt: row.createdAt)
        }
        return all.values.sorted {
            ($0.lastActivityAt, $0.id.rawValue) > ($1.lastActivityAt, $1.id.rawValue)
        }
    }

    /// Re-read the thread list now.
    public func refreshThreads() async {
        await refreshThreadList()
    }

    /// `GET /v1/threads` (archived included), applied by `rev`; threads the
    /// server no longer lists are removed with their events (their outbox
    /// rows stay: only `thread_not_found`, the deleted patch or `deleting`
    /// removes those). One read at a time: a caller during a read waits for
    /// it.
    /// With `newerThan`, a read that started at or before that read number
    /// does not do (the opening after `ready` needs one that started after
    /// it): wait for it, then read again.
    func refreshThreadList(newerThan floor: Int? = nil) async {
        while let running = listTask {
            let serial = listTaskSerial
            await running.value
            if floor.map({ serial > $0 }) ?? true { return }
        }
        listSerial += 1
        let serial = listSerial
        let task = Task {
            await self.readThreadList()
            if self.listTaskSerial == serial { self.listTask = nil }
        }
        listTask = task
        listTaskSerial = serial
        await task.value
    }

    private func readThreadList() async {
        listInFlight = true
        addedDuringList = []
        removedDuringList = []
        defer { listInFlight = false }
        let list: [(thread: NanodeThread, raw: Data)]
        do {
            list = try await api.threadsRaw(includeArchived: true)
        } catch let error as APIError {
            emit(.failure(context: "threads.refresh", error))
            return
        } catch {
            return
        }
        // A thread removed while the read was out (a deleted patch) stays
        // removed: the list is older than that.
        let fresh = list.filter { !removedDuringList.contains($0.thread.id) }
        let listed = Set(fresh.map(\.thread.id))
        for (thread, raw) in fresh { applyServerThread(thread, raw: raw) }
        for tid in Array(threads.keys) where !listed.contains(tid) && !addedDuringList.contains(tid) {
            removeThread(tid, emitList: false, keepOutbox: true)
        }
        emitThreads()
    }

    func onPatch(_ patch: ThreadPatch, raw: String) {
        switch patch {
        case .full(let thread):
            _ = openThreads[thread.id]?.log.apply(patch: patch)
            if applyServerThread(thread, raw: Self.rawThread(raw)) { emitThreads() }
        case .deleted(let tid, _):
            removeThread(tid)
        }
    }

    /// Keep `thread` if its `rev` is higher than the one held (a `deleting`
    /// one is removed). Returns whether the list changed.
    @discardableResult
    func applyServerThread(_ thread: NanodeThread, raw: @autoclosure () -> Data?) -> Bool {
        if thread.state == .deleting {
            let known = threads[thread.id] != nil || openThreads[thread.id] != nil
            removeThread(thread.id, emitList: false)
            return known
        }
        if let held = threads[thread.id], held.rev >= thread.rev { return false }
        threads[thread.id] = thread
        if listInFlight { addedDuringList.insert(thread.id) }
        do {
            try store.upsertThread(thread, raw: raw())
        } catch {
            emit(.failure(context: "store.thread", .store(error)))
        }
        return true
    }

    func removeThread(_ tid: UUIDString, emitList: Bool = true, keepOutbox: Bool = false) {
        if listInFlight { removedDuringList.insert(tid) }
        let known = threads.removeValue(forKey: tid) != nil
        let wasOpen = letGo(tid) != nil
        reads[tid]?.cancelTimer()
        reads[tid] = nil
        let rows = keepOutbox ? [] : outbox.rows(of: tid)
        for row in rows { outbox.remove(row.clientMsgID) }
        do {
            try store.deleteThread(tid, keepOutbox: keepOutbox)
        } catch {
            emit(.failure(context: "store.delete", .store(error)))
        }
        guard known || wasOpen || !rows.isEmpty else { return }
        emit(.threadRemoved(tid))
        if !rows.isEmpty { emitOutbox(tid) }
        if emitList { emitThreads() }
    }
}
