import Foundation
import NanodeProto

// The rows of the thread list, and the threads near one of them.

nonisolated extension ThreadMapper {
    /// The thread list: newest activity first, a thread another thread's
    /// agent started marked with that thread's title while it is listed.
    static func rows(_ threads: [NanodeThread], needsDecision: Set<String>, now: Date = Date()) -> [ThreadRowState] {
        let listed = threadsByID(threads)
        return
            threads
            .sorted { $0.lastActivityAt.millisecondsSince1970 > $1.lastActivityAt.millisecondsSince1970 }
            .compactMap { listedRow($0, listed: listed, needsDecision: needsDecision, now: now) }
    }

    static func threadsByID(_ threads: [NanodeThread]) -> [UUIDString: NanodeThread] {
        Dictionary(threads.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
    }

    /// A row as the thread list shows it, with its origin.
    static func listedRow(
        _ thread: NanodeThread, listed: [UUIDString: NanodeThread], needsDecision: Set<String>, now: Date
    ) -> ThreadRowState? {
        guard var row = row(thread, needsDecision: needsDecision.contains(thread.id.rawValue), now: now) else {
            return nil
        }
        row.origin = parentRow(of: thread, listed: listed, needsDecision: needsDecision, now: now)?.title
        return row
    }

    /// The row of the thread that started this one, while the list shows
    /// it. A deleted parent leaves the list (and a patch takes
    /// `parent_thread_id` away); an archived one has no row either.
    private static func parentRow(
        of thread: NanodeThread, listed: [UUIDString: NanodeThread], needsDecision: Set<String>, now: Date
    ) -> ThreadRowState? {
        guard let id = thread.parentThreadID, let parent = listed[id] else { return nil }
        return row(parent, needsDecision: needsDecision.contains(id.rawValue), now: now)
    }

    static func origin(
        of thread: NanodeThread?, listed: [UUIDString: NanodeThread], needsDecision: Set<String>, now: Date
    ) -> ThreadOriginState? {
        guard let thread, let parent = parentRow(of: thread, listed: listed, needsDecision: needsDecision, now: now)
        else { return nil }
        return ThreadOriginState(threadID: parent.id, title: parent.title)
    }

    /// One row of the thread list, or nil for a thread that is not shown.
    static func row(_ thread: NanodeThread, needsDecision: Bool, now: Date = Date()) -> ThreadRowState? {
        if thread.state == .deleting || thread.archived { return nil }
        let ago = Formats.shortAgo(thread.lastActivityAt.date, now: now)
        let phase = phase(of: thread, working: false, needsDecision: needsDecision)
        let group: ThreadGroup
        let mark: StatusMarkState
        let subtitle: String
        let running: Bool
        switch phase {
        // One with a time to pause at has nothing left to do.
        case .running: running = thread.pausesAt == nil
        case .starting, .waitingForMachine, .working, .pausing: running = true
        case .paused, .shuttingDown, .shutDown, .failed, .refused: running = false
        }
        if phase == .failed {
            group = .needsYou; mark = .fail
            subtitle = "Failed · reply to retry"
        } else if needsDecision {
            group = .needsYou; mark = .ask
            subtitle = "Needs your decision · \(ago)"
        } else if phase == .starting {
            group = .running; mark = .boot
            subtitle = "Starting…"
        } else if running {
            group = .running
            let what: String
            switch phase {
            case .waitingForMachine: what = "Waiting for a machine"; mark = .boot
            case .pausing: what = "Pausing"; mark = .rest
            default: what = "Running"; mark = .work
            }
            subtitle = "\(what) · \(ago)"
        } else {
            group = .earlier; mark = .rest
            let cost = Formats.money(thread.usage.modelCostUSDMicros + thread.usage.sandboxCostUSDMicros)
            let repo = thread.repo.map { "\($0.owner)/\($0.name)" }
            subtitle = [repo, cost, ago].compactMap { $0 }.joined(separator: " · ")
        }
        return ThreadRowState(
            id: thread.id.rawValue, title: thread.title.isEmpty ? "New thread" : thread.title,
            subtitle: subtitle, mark: mark,
            unread: thread.lastSeq > thread.lastReadSeq, group: group)
    }
}
