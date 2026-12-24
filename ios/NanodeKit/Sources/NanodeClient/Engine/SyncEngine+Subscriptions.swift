import Foundation
import NanodeProto
import NanodeSync

// What an open thread is sent: its events, stored before they are applied, and
// the text of messages being written (docs/contracts/events.md).

extension SyncEngine {
    /// Ask for the thread's events after those applied. Nothing when it was
    /// closed, or a wait to ask again is running.
    func subscribe(_ open: OpenThread) {
        guard live, conn != nil, isOpen(open), open.resubscribeTimer == nil, applyReplayed(open) else { return }
        sendOp(open.log.subscribeMessage())
    }

    /// Subscribe again after a gap, a failed resync or `rate_limited`. The
    /// first since the last good `caught_up` goes at once (unless `always`
    /// waits); each later one waits `backoff(n)`, so none can loop.
    func resubscribe(_ open: OpenThread, always: Bool = false, atLeast: Duration = .zero) {
        guard open.resubscribeTimer == nil else { return }
        let n = open.resubscriptions
        open.resubscriptions += 1
        let wait = Swift.max(atLeast, (n == 0 && !always) ? .zero : backoff(always ? n : n - 1))
        guard wait > .zero else {
            subscribe(open)
            return
        }
        let clock = clock
        open.resubscribeTimer = Task {
            do { try await clock.sleep(for: wait) } catch { return }
            open.resubscribeTimer = nil
            self.subscribe(open)
        }
    }

    /// An event is stored, then applied, then shown: the interface never has
    /// what a relaunch would not. During a replay that is done for a batch.
    func onEvent(_ event: Event) {
        guard let open = openThreads[event.threadID] else { return }
        if open.holdReplayed(event) {
            if open.replayed.count >= options.replayBatch { applyReplayed(open) }
            return
        }
        guard applyReplayed(open) else { return }
        switch open.log.outcome(of: event) {
        case .applied: apply([event], to: open)
        case .gap: resubscribe(open)
        case .duplicate, .ignored: break
        }
    }

    /// Store, apply and show the part of a replay received so far. False
    /// when the store did not take it (``apply(_:to:)``).
    @discardableResult
    func applyReplayed(_ open: OpenThread) -> Bool {
        let events = open.takeReplayed()
        return events.isEmpty || apply(events, to: open)
    }

    /// Store events that continue the thread's log, in one transaction, then
    /// apply and show them. When the store does not take them nothing is
    /// applied, and the socket is closed: connecting again replays them.
    @discardableResult
    func apply(_ events: [Event], to open: OpenThread) -> Bool {
        do {
            try store.apply(events: events, threadID: open.id)
        } catch {
            emit(.failure(context: "store.apply", .store(error)))
            conn?.close(code: CloseCode.normal)
            connectionLost(connID)
            return false
        }
        open.log.applyPage(events)
        for case .itemCompleted(let item) in events.lazy.map(\.body) {
            open.changedTexts = open.changedTexts.filter { $0.itemID != item.id }
        }
        emit(.eventsAppended(threadID: open.id, events: events))
        if events.contains(where: { Self.liveTypes.contains($0.type) }) { emitLive(open) }
        return true
    }

    /// The event types that change what ``EngineUpdate/live(threadID:terminals:desktop:tasks:)`` carries.
    private static let liveTypes: Set<String> = [
        "terminal.opened", "terminal.closed", "desktop.state", "task.started", "task.ended",
    ]

    func emitLive(_ open: OpenThread) {
        let log = open.log
        emit(.live(threadID: open.id, terminals: log.terminals, desktop: log.desktop, tasks: log.tasks))
    }

    func onCaughtUp(_ caughtUp: CaughtUp) {
        // While a new `subscribe` is out (or about to go), a `caught_up` is
        // the old subscription's: the new one sends its own.
        guard let open = openThreads[caughtUp.threadID], open.log.phase != .subscribing, open.resubscribeTimer == nil,
            applyReplayed(open)
        else { return }
        let outcome = open.log.onCaughtUp(caughtUp)
        if case .gap = outcome {
            resubscribe(open)
            return
        }
        open.resubscriptions = 0
        emitLive(open)
        open.changedTexts = Set(open.log.heldTexts.keys)
        flushStreaming(open)
        // A thread opened with nothing stored: fetch its newest page.
        if open.log.events.isEmpty, let last = open.log.lastApplied, last > 0, !open.askedForNewest {
            open.askedForNewest = true
            Task { await self.loadOlder(open.id) }
        }
    }

    func onDelta(_ delta: Delta) {
        guard let open = openThreads[delta.threadID] else { return }
        switch open.log.onDelta(delta) {
        case .appended, .rewound:
            open.changedTexts.insert(HeldKey(itemID: delta.itemID, kind: delta.kind))
            scheduleStreaming(open)
        case .gap, .ignored:
            break
        }
    }

    private func scheduleStreaming(_ open: OpenThread) {
        guard open.streamingTimer == nil else { return }
        let interval = options.streamingInterval
        let now = clock.uptime()
        let wait = (open.streamedAt.map { $0 + interval } ?? now) - now
        guard interval > .zero, wait > .zero else {
            flushStreaming(open)
            return
        }
        let clock = clock
        open.streamingTimer = Task {
            do { try await clock.sleep(for: wait) } catch { return }
            self.flushStreaming(open)
        }
    }

    private func flushStreaming(_ open: OpenThread) {
        open.streamingTimer?.cancel()
        open.streamingTimer = nil
        let texts = open.texts(open.changedTexts)
        open.changedTexts.removeAll()
        guard let first = texts.first else { return }
        open.streamedAt = clock.uptime()
        emit(texts.count == 1 ? .streaming(threadID: open.id, first) : .streamingTexts(threadID: open.id, texts))
    }

    func onResync(_ resync: Resync, connection id: Int) {
        guard let open = openThreads[resync.threadID], applyReplayed(open) else { return }
        let plan = open.log.onResync(resync)
        if plan.missing > options.resyncDropThreshold {
            // Too many to fetch: start again from the latest event.
            open.log.resetToLatest()
            do { try store.dropEvents(open.id) } catch { emit(.failure(context: "store.drop", .store(error))) }
            open.askedForNewest = false
            emit(.threadOpened(snapshot(of: open)))
            subscribe(open)
            return
        }
        open.isResyncing = true
        Task { await self.pageResync(open, lastSeq: plan.lastSeq) }
    }

    /// After `resync`: page `GET …/events?after_seq=` up to `lastSeq`,
    /// storing and applying each page, then subscribe again.
    private func pageResync(_ open: OpenThread, lastSeq: Int64) async {
        let start = open.log.lastApplied
        let succeeded = await fetchPages(of: open, upTo: lastSeq)
        open.isResyncing = false
        guard isOpen(open) else { return }
        // A failed page, or one that moved nothing, waits before the next
        // subscribe (which would answer `resync` again at once).
        if succeeded && open.log.lastApplied != start {
            subscribe(open)
        } else {
            resubscribe(open, always: true)
        }
    }

    /// Whether every page that was asked for came and was stored.
    private func fetchPages(of open: OpenThread, upTo lastSeq: Int64) async -> Bool {
        while true {
            let after = open.log.lastApplied ?? 0
            guard isOpen(open), after < lastSeq else { return true }
            let page: EventsPage
            do {
                page = try await api.events(open.id, .after(after, limit: options.resyncPageSize))
            } catch {
                if let error = error as? APIError { emit(.failure(context: "events.resync", error)) }
                return false
            }
            guard isOpen(open), !page.events.isEmpty else { return true }
            let result = open.log.result(ofPage: page.events)
            guard !result.applied.isEmpty else { return true }
            do {
                try store.apply(events: result.applied, threadID: open.id)
            } catch {
                emit(.failure(context: "store.apply", .store(error)))
                return false
            }
            open.log.applyPage(result.applied)
            emit(.eventsAppended(threadID: open.id, events: result.applied))
            if result.gap != nil || result.positionUnknown { return true }
        }
    }
}
