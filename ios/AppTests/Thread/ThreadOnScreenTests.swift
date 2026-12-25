import Foundation
import NanodeClient
import NanodeProto
import NanodeSync
import Testing

/// What the thread on screen makes of the engine's updates.
@Suite("The open thread")
struct ThreadOnScreenTests {
    private static let other: UUIDString = "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f99"

    /// Opened, and holding what `log` does.
    private func opened(_ log: Log, hasOlder: Bool = false) -> ThreadOnScreen {
        var open = ThreadOnScreen(id: Log.threadID)
        #expect(open.apply(.eventsAppended(threadID: Log.threadID, events: log.events)) == .screen)
        #expect(open.apply(.eventsPrepended(threadID: Log.threadID, events: [], hasOlder: hasOlder)) == .screen)
        return open
    }

    @Test func eventsJoinTheLogInOrder() throws {
        var log = Log()
        try log.startTurn()
        var open = opened(log)
        let held = log.events.count
        try log.say("m1", "Hello")
        #expect(open.apply(.eventsAppended(threadID: Log.threadID, events: Array(log.events[held...]))) == .screen)
        #expect(open.timeline == log.timeline)

        var tail = ThreadOnScreen(id: Log.threadID)
        #expect(tail.apply(.eventsAppended(threadID: Log.threadID, events: Array(log.events[2...]))) == .screen)
        #expect(
            tail.apply(.eventsPrepended(threadID: Log.threadID, events: Array(log.events[..<2]), hasOlder: false))
                == .screen)
        #expect(tail.timeline == log.timeline)
    }

    @Test func anotherThreadsUpdatesAreNotItsOwn() throws {
        var log = Log()
        try log.startTurn()
        var open = opened(log, hasOlder: true)
        let before = open.timeline
        let text = StreamingText(itemID: "m1", kind: .text, text: "Hi", base: 0)
        #expect(open.apply(.streaming(threadID: Self.other, text)) == .nothing)
        #expect(open.apply(.eventsAppended(threadID: Self.other, events: log.events)) == .nothing)
        #expect(open.apply(.olderEventsFailed(threadID: Self.other)) == .nothing)
        #expect(open.apply(.threads([])) == .nothing)
        #expect(open.timeline == before && open.streaming.isEmpty && open.older == .more)
    }

    @Test func textIsHeldUntilItsItemIsOver() throws {
        var log = Log()
        try log.startTurn()
        try log.add(.itemStarted(Item(id: "m1", title: "Message", detail: .agentMessage(text: ""))))
        var open = opened(log)
        #expect(
            open.apply(
                .streaming(threadID: Log.threadID, StreamingText(itemID: "m1", kind: .text, text: "He", base: 0)))
                == .screen)
        #expect(open.streaming == ["m1": [.text: "He"]])
        #expect(
            open.apply(
                .streamingTexts(
                    threadID: Log.threadID,
                    [
                        StreamingText(itemID: "m1", kind: .text, text: "Hello", base: 0),
                        // Nothing knows of it yet.
                        StreamingText(itemID: "c1", kind: .toolOutput, text: "1 passed", base: 0),
                    ])) == .screen)
        #expect(open.streaming == ["m1": [.text: "Hello"], "c1": [.toolOutput: "1 passed"]])
        let held = log.events.count
        try log.add(.itemCompleted(Item(id: "m1", title: "Message", detail: .agentMessage(text: "Hello."))))
        #expect(open.apply(.eventsAppended(threadID: Log.threadID, events: Array(log.events[held...]))) == .screen)
        #expect(open.streaming == ["c1": [.toolOutput: "1 passed"]])
    }

    // MARK: Older events

    @Test func olderEventsAreAskedForOnce() throws {
        var log = Log()
        try log.startTurn()
        var open = opened(log, hasOlder: true)
        #expect(open.older == .more)
        #expect(open.startLoadingOlder() == true)
        #expect(open.startLoadingOlder() == false)
        #expect(open.apply(.eventsPrepended(threadID: Log.threadID, events: [], hasOlder: true)) == .screen)
        #expect(open.startLoadingOlder() == true)
        #expect(open.apply(.eventsPrepended(threadID: Log.threadID, events: [], hasOlder: false)) == .screen)
        #expect(open.older == .none)
        #expect(open.startLoadingOlder() == false)
    }

    @Test func thatOlderEventsDidNotComeIsNotTheEndOfAsking() throws {
        var log = Log()
        try log.startTurn()
        var open = opened(log, hasOlder: true)
        #expect(open.startLoadingOlder() == true)
        #expect(open.apply(.olderEventsFailed(threadID: Log.threadID)) == .screen)
        // The spinner stops, and a scroll up to them asks again.
        #expect(open.older == .failed)
        #expect(open.startLoadingOlder() == true)
        // One that comes late, after they did, changes nothing.
        #expect(open.apply(.eventsPrepended(threadID: Log.threadID, events: [], hasOlder: true)) == .screen)
        #expect(open.apply(.olderEventsFailed(threadID: Log.threadID)) == .nothing)
        #expect(open.older == .more)
    }

    /// The run's panel asks by itself, each time it may.
    @Test func whileTheyDoNotComeNothingAsksByItself() throws {
        var log = Log()
        try log.startTurn()
        var open = opened(log, hasOlder: true)
        var asked = 0
        func offerToPanel() {
            for _ in 0..<5 {
                var inputs = log.inputs()
                inputs.hasOlder = open.older != .none
                inputs.isLoadingOlder = open.older == .loading
                inputs.olderFailed = open.older == .failed
                guard ThreadMapper.screen(inputs, now: log.now).mayAskForOlder, open.startLoadingOlder() else { return }
                asked += 1
                #expect(open.apply(.olderEventsFailed(threadID: Log.threadID)) == .screen)
            }
        }
        offerToPanel()
        #expect(asked == 1)
        // A new connection is worth another try, and only one.
        #expect(open.apply(.connection(.connecting)) == .nothing)
        offerToPanel()
        #expect(asked == 1)
        #expect(open.apply(.connection(.connected)) == .screen)
        offerToPanel()
        #expect(asked == 2)
    }
}
