import Foundation
import NanodeProto
import NanodeSync

/// What one thread's screen shows of the thread list: the thread itself,
/// the one that started it, and those it started.
///
/// The list comes whole with every event of any thread, and mostly says
/// that there was one. A thread drawn from equal ones is the same screen,
/// so it is not drawn again for that.
nonisolated struct ThreadsNearby: Equatable {
    private let own: NanodeThread?
    private let others: [NanodeThread]
    /// How long ago something happened in those it started, as their cards
    /// say it: a quiet one's card grows old all the same.
    private let ages: [String]

    /// `timeline`: the thread's log, which names those it started.
    /// `answersPick`: a model picked here waits for the thread's `rev`.
    init(_ id: UUIDString, timeline: ThreadTimeline, in threads: [NanodeThread], answersPick: Bool, now: Date) {
        var started = Set<UUIDString>()
        for entry in timeline.entries {
            if case .threadSpawned(let spawned) = entry.kind { started.insert(spawned.threadID) }
        }
        var own = threads.first { $0.id == id }
        let wanted = own?.parentThreadID.map { started.union([$0]) } ?? started
        // Its row in the list says these; its own screen does not.
        own?.lastSeq = 0
        own?.lastReadSeq = 0
        own?.lastActivityAt = Timestamp(millisecondsSince1970: 0)
        if !answersPick { own?.rev = 0 }
        self.own = own
        let others = threads.filter { wanted.contains($0.id) }.sorted { $0.id.rawValue < $1.id.rawValue }
        ages = others.filter { started.contains($0.id) }.map { Formats.shortAgo($0.lastActivityAt.date, now: now) }
        self.others = others
    }
}
