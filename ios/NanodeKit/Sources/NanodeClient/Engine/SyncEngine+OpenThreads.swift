import Foundation
import NanodeProto
import NanodeSync

// The threads the interface has open.

extension SyncEngine {
    /// Open a thread: load the stored thread and its newest stored events
    /// into a log, emit ``EngineUpdate/threadOpened(_:)`` at once, then
    /// subscribe when connected. A thread with nothing stored subscribes
    /// from the latest event and fetches its newest page by itself once
    /// caught up; older ones come with ``loadOlder(_:)``.
    public func open(_ tid: UUIDString) {
        let open: OpenThread
        if let held = openThreads[tid] {
            open = held
        } else {
            openedCount += 1
            open = OpenThread(log: storedLog(tid), ordinal: openedCount)
            openThreads[tid] = open
            if !outbox.isCreating(tid) { subscribe(open) }
        }
        emit(.threadOpened(snapshot(of: open)))
    }

    /// The log a thread opens with: what the store has of it.
    private func storedLog(_ tid: UUIDString) -> ThreadLog {
        let stored = (try? store.thread(tid)) ?? nil
        let hasEvents = stored?.lastApplied != nil
        if !hasEvents && outbox.isCreating(tid) {
            // Created here: its history starts at 1.
            return ThreadLog(threadID: tid, afterSeq: 0)
        }
        let events = hasEvents ? (try? store.events(tid, limit: options.openEventsLimit)) ?? [] : []
        let completed = (try? store.completedItemIDs(tid)) ?? []
        return ThreadLog(
            threadID: tid,
            seed: ThreadLogSeed(
                lastApplied: stored?.lastApplied, lowSeq: stored?.lowSeq, thread: stored?.thread ?? threads[tid],
                completedItemIDs: completed, events: events))
    }

    /// Close a thread: unsubscribe and drop it from memory.
    public func close(_ tid: UUIDString) {
        guard let open = openThreads[tid] else { return }
        applyReplayed(open)
        letGo(tid)
        if live { sendOp(.unsubscribe(ThreadRef(threadID: tid))) }
        leaveRead(tid)
    }

    /// Whether `open` is still the open thread of its id: one can be closed,
    /// and opened again, while work for it waits.
    func isOpen(_ open: OpenThread) -> Bool {
        openThreads[open.id] === open
    }

    /// An open thread with everything received applied, also what a replay
    /// has brought and ``onEvent(_:)`` has not stored yet.
    func upToDate(_ tid: UUIDString) -> OpenThread? {
        guard let open = openThreads[tid] else { return nil }
        applyReplayed(open)
        return open
    }

    /// Forget an open thread and stop its timers; nil when it was not open.
    @discardableResult
    func letGo(_ tid: UUIDString) -> OpenThread? {
        let open = openThreads.removeValue(forKey: tid)
        open?.cancelTimers()
        return open
    }

    /// Older events of an open thread: from the store first, then from
    /// `GET …/events?before_seq=` (stored as they come). Emits
    /// ``EngineUpdate/eventsPrepended(threadID:events:hasOlder:)``, or
    /// ``EngineUpdate/olderEventsFailed(threadID:)`` when none came.
    public func loadOlder(_ tid: UUIDString) async {
        guard let open = openThreads[tid], !open.isLoadingOlder else { return }
        guard let boundary = open.olderBoundary, boundary > 1 else {
            emit(.eventsPrepended(threadID: tid, events: [], hasOlder: false))
            return
        }
        open.isLoadingOlder = true
        defer { open.isLoadingOlder = false }
        let stored = (try? store.events(tid, before: boundary, limit: options.olderPageSize)) ?? []
        if prepend(stored, to: open) { return }
        let page: EventsPage
        do {
            page = try await api.events(tid, .before(boundary, limit: options.olderPageSize))
        } catch {
            guard isOpen(open) else { return }
            if let error = error as? APIError { emit(.failure(context: "events.older", error)) }
            emit(.olderEventsFailed(threadID: tid))
            return
        }
        guard isOpen(open) else { return }
        if !prepend(page.events, to: open, storing: true) {
            emit(.eventsPrepended(threadID: tid, events: [], hasOlder: open.hasOlder))
        }
    }

    /// Put older events in front of those in memory and say so; false when
    /// none of them end right below the first one held.
    private func prepend(_ events: [Event], to open: OpenThread, storing: Bool = false) -> Bool {
        guard !events.isEmpty else { return false }
        let tasksBefore = open.log.tasks
        let prepended = open.log.prepend(events).prepended
        guard !prepended.isEmpty else { return false }
        if storing {
            do {
                try store.prepend(threadID: open.id, events: prepended, positionIfEmpty: open.log.lastApplied)
            } catch {
                emit(.failure(context: "store.prepend", .store(error)))
            }
        }
        emit(.eventsPrepended(threadID: open.id, events: prepended, hasOlder: open.hasOlder))
        // An older page can say what started a listed task and how it ended.
        if open.log.tasks != tasksBefore { emitLive(open) }
        return true
    }

    /// An open thread as the engine holds it now (`nil` when not open).
    public func snapshot(threadID tid: UUIDString) -> ThreadSnapshot? {
        guard let open = upToDate(tid) else { return nil }
        return snapshot(of: open)
    }

    func snapshot(of open: OpenThread) -> ThreadSnapshot {
        let log = open.log
        return ThreadSnapshot(
            threadID: open.id, thread: [log.thread, threads[open.id]].compactMap { $0 }.max { $0.rev < $1.rev },
            events: log.events, hasOlder: open.hasOlder, outbox: outbox.rows(of: open.id),
            streaming: open.texts(log.heldTexts.keys), terminals: log.terminals, desktop: log.desktop,
            tasks: log.tasks, phase: log.phase, lastApplied: log.lastApplied)
    }
}
