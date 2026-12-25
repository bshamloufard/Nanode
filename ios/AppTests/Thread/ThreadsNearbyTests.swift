import Foundation
import NanodeProto
import NanodeSync
import Testing

/// When a new thread list is a reason to draw the open thread again.
@Suite("The threads near the open one")
struct ThreadsNearbyTests {
    private static let parent: UUIDString = "0193a6c2-7b1e-7c3a-9f00-0000000000a1"
    private static let child: UUIDString = "0193a6c2-7b1e-7c3a-9f00-0000000000b1"
    private static let stranger: UUIDString = "0193a6c2-7b1e-7c3a-9f00-0000000000c1"

    private static func threads() -> [NanodeThread] {
        [
            Log.thread(parent: parent), Log.thread(parent, title: "Parent"),
            Log.thread(child, title: "Child", parent: Log.threadID),
            Log.thread(stranger, title: "Another"),
        ]
    }

    private static func log() throws -> Log {
        var log = Log()
        try log.startTurn()
        try log.add(.threadSpawned(ThreadSpawned(threadID: child, title: "Child", itemID: nil)))
        return log
    }

    private static func nearby(
        _ threads: [NanodeThread], _ log: Log, answersPick: Bool = false, after: TimeInterval = 0
    ) -> ThreadsNearby {
        ThreadsNearby(
            Log.threadID, timeline: log.timeline, in: threads, answersPick: answersPick,
            now: log.now.addingTimeInterval(after))
    }

    @Test func thatThereWasAnEventIsNoReason() throws {
        let log = try Self.log()
        var threads = Self.threads()
        let before = Self.nearby(threads, log),
            drawn = ThreadMapper.screen(log.inputs(thread: threads[0], threads: threads), now: log.now)
        threads[0].lastSeq += 5
        threads[0].lastReadSeq += 5
        threads[0].lastActivityAt = Timestamp(log.now)
        threads[0].rev += 1
        threads[3].title = "Renamed"
        threads.reverse()
        #expect(Self.nearby(threads, log) == before)
        #expect(ThreadMapper.screen(log.inputs(thread: threads[3], threads: threads), now: log.now) == drawn)
        // But the answer to a model picked here is known by its `rev`.
        #expect(Self.nearby(threads, log, answersPick: true) != Self.nearby(Self.threads(), log, answersPick: true))
    }

    /// Its card says how long ago something happened there.
    @Test func aStartedThreadThatIsQuietGrowsOld() throws {
        let log = try Self.log()
        var threads = Self.threads()
        threads[2].lastActivityAt = Timestamp(log.now)
        let before = Self.nearby(threads, log)
        #expect(Self.nearby(threads, log, after: 50) == before)
        #expect(Self.nearby(threads, log, after: 190) != before)
        // The others' ages are not on this screen.
        threads.remove(at: 2)
        #expect(Self.nearby(threads, log) == Self.nearby(threads, log, after: 190))
    }

    @Test func whatTheScreenShowsOfThemIs() throws {
        let log = try Self.log()
        let before = Self.nearby(Self.threads(), log)
        let changes: [(inout [NanodeThread]) -> Void] = [
            { $0[0].title = "Renamed" }, { $0[0].state = .warm }, { $0[0].model = "other" }, { $0[0].effort = "high" },
            { $0[0].waitingForSlot = true }, { $0[0].pausesAt = Timestamp(Log.start) }, { $0[0].archived = true },
            { $0[1].title = "Renamed" }, { $0.remove(at: 1) },
            { $0[2].state = .failed }, { $0[2].lastSeq += 1 }, { $0[2].lastActivityAt = Timestamp(log.now) },
            { $0.remove(at: 2) },
        ]
        for (i, change) in changes.enumerated() {
            var threads = Self.threads()
            change(&threads)
            #expect(Self.nearby(threads, log) != before, "change \(i)")
        }
    }
}
