import Foundation
import NanodeProto
import Testing

@Suite("Sidebar sections")
struct SidebarStateTests {
    private let approval = ThreadLogBuilder.threadID
    private let failure: UUIDString = "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f02"
    private let paused: UUIDString = "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f03"
    private let running: UUIDString = "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f04"

    private func sidebar() -> SidebarState {
        let now = ThreadLogBuilder.start
        let rows = ThreadMapper.rows(
            [
                ThreadLogBuilder.thread(running, title: "Run tests", activeAt: now.addingTimeInterval(-30)),
                ThreadLogBuilder.thread(failure, title: "Build", state: .failed, activeAt: now.addingTimeInterval(-20)),
                ThreadLogBuilder.thread(approval, title: "Deploy"),
                ThreadLogBuilder.thread(
                    paused, title: "Review tests", state: .warm, activeAt: now.addingTimeInterval(-10)),
            ], needsDecision: [approval.rawValue], now: now)
        return SidebarState(
            rows: rows, selectedID: nil, accountName: "", spendText: "",
            budgetFraction: nil, connection: .live)
    }

    @Test func approvalsAndFailuresComeBeforeChatsInActivityOrder() {
        let sections = sidebar().sections(matching: "")
        #expect(sections.map(\.kind) == [.needsYou, .chats])
        #expect(sections.map { $0.rows.map(\.mark) } == [[.ask, .fail], [.rest, .work]])
    }

    @Test func pinsKeepTheirOrderAndMarksWithoutDuplicatingThreads() {
        var state = sidebar()
        state.setPinned(approval.rawValue, true)
        state.setPinned(running.rawValue, true)
        let sections = state.sections(matching: "")
        #expect(sections.map(\.kind) == [.pinned, .needsYou, .chats])
        #expect(sections.map { $0.rows.map(\.mark) } == [[.work, .ask], [.fail], [.rest]])

        state.setPinned(approval.rawValue, false)
        #expect(state.sections(matching: "").map { $0.rows.map(\.mark) } == [[.work], [.ask, .fail], [.rest]])
    }

    @Test func searchHidesEmptySectionsAndKeepsPinOrder() {
        var state = sidebar()
        state.setPinned(running.rawValue, true)
        let results = state.sections(matching: "TESTS")
        #expect(results.map(\.kind) == [.pinned, .chats])
        #expect(results.flatMap(\.rows).map(\.id) == [running.rawValue, paused.rawValue])
        #expect(state.sections(matching: "missing").isEmpty)
    }

    @Test func removedOrUnloadedThreadsNeverLeaveAnEmptyHeading() {
        var state = sidebar()
        state.setPinned(paused.rawValue, true)
        state.rows.removeAll { $0.id == paused.rawValue }
        #expect(state.sections(matching: "").map(\.kind) == [.needsYou, .chats])
        state.rows = []
        #expect(state.sections(matching: "").isEmpty)
    }
}
