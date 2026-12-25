import Foundation
import Testing

@testable import NanodeProto

/// Every client op and request body, built in Swift, encodes to its fixture.
@Suite("Encoding requests and ops")
struct EncodeTests {
    let thread2: UUIDString = "0193a1f0-55aa-7c3a-9f00-0000000000b2"

    @Test func clientOps() throws {
        let dir = "client/ws/client"
        try expectEncodes(ClientMessage.abort(ThreadRef(threadID: threadID)), as: "\(dir)/abort.json")
        try expectEncodes(
            ClientMessage.approve(
                Approve(threadID: threadID, approvalID: "0193a6c5-0f00-7a1b-9c2d-4e5f6a7b8c01", decision: .approved)),
            as: "\(dir)/approve.json")
        try expectEncodes(
            ClientMessage.approve(
                Approve(threadID: threadID, approvalID: "0193a6c5-0f00-7a1b-9c2d-4e5f6a7b8c02", decision: .denied)),
            as: "\(dir)/approve__denied.json")
        try expectEncodes(ClientMessage.auth(Auth(token: "nanode-dummy-supabase-access-token")), as: "\(dir)/auth.json")
        try expectEncodes(ClientMessage.ping(Ping(t: .int(1_764_723_723_123))), as: "\(dir)/ping.json")
        try expectEncodes(ClientMessage.ping(Ping()), as: "\(dir)/ping__no_t.json")
        try expectEncodes(ClientMessage.presence(Presence(state: .background)), as: "\(dir)/presence__background.json")
        try expectEncodes(
            ClientMessage.presence(Presence(state: .foreground, threadID: threadID)),
            as: "\(dir)/presence__foreground.json")
        try expectEncodes(
            ClientMessage.send(
                SendMessage(
                    threadID: threadID, clientMsgID: "ios-6f1c2a91",
                    text: "Also look at the retry helper in src/auth/retry.ts — it may be the culprit.", mode: .steer)),
            as: "\(dir)/send.json")
        try expectEncodes(
            ClientMessage.send(
                SendMessage(threadID: threadID, clientMsgID: "ios-6f1c2a92", text: "Thanks! Now open a PR. 🙏")),
            as: "\(dir)/send__default_mode.json")
        try expectEncodes(
            ClientMessage.subscribe(Subscribe(threadID: threadID, afterSeq: 96)), as: "\(dir)/subscribe.json")
        try expectEncodes(ClientMessage.subscribe(Subscribe(threadID: thread2)), as: "\(dir)/subscribe__latest.json")
        try expectEncodes(ClientMessage.termDetach(TermDetach(channel: 1)), as: "\(dir)/term.detach.json")
        try expectEncodes(
            ClientMessage.termOpen(
                TermOpen(threadID: threadID, terminalID: agentTerminalID, cols: 120, rows: 32, reqID: "r1")),
            as: "\(dir)/term.open__attach_agent.json")
        try expectEncodes(
            ClientMessage.termOpen(TermOpen(threadID: threadID, cols: 80, rows: 24, reqID: "r2")),
            as: "\(dir)/term.open__new.json")
        try expectEncodes(
            ClientMessage.termOpen(
                TermOpen(threadID: threadID, terminalID: agentTerminalID, cols: 80, rows: 24, reqID: "r3", noWake: true)
            ),
            as: "\(dir)/term.open__no_wake.json")
        try expectEncodes(
            ClientMessage.termResize(TermResize(channel: 1, cols: 100, rows: 40)), as: "\(dir)/term.resize.json")
        try expectEncodes(ClientMessage.unsubscribe(ThreadRef(threadID: thread2)), as: "\(dir)/unsubscribe.json")
        try expectEncodes(
            ClientMessage.unknown(op: "typing", fields: ["thread_id": .string(threadID.rawValue), "active": true]),
            as: "\(dir)/zz_unknown.typing.json")
    }

    @Test func jsonStringIsTheTextFrame() throws {
        let text = try ClientMessage.subscribe(Subscribe(threadID: threadID, afterSeq: 96)).jsonString()
        #expect(text == #"{"after_seq":96,"op":"subscribe","thread_id":"0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01"}"#)
    }

    @Test func requestBodies() throws {
        let dir = "client/http"
        try expectEncodes(DecideApprovalRequest(decision: .approved), as: "\(dir)/approvals.decide.request.json")
        try expectEncodes(DecideApprovalRequest(decision: .denied), as: "\(dir)/approvals.decide.request__denied.json")
        try expectEncodes(DesktopControlRequest(holder: .user), as: "\(dir)/desktop.control.request.json")
        try expectEncodes(DesktopControlRequest(holder: .agent), as: "\(dir)/desktop.control.request__agent.json")
        try expectEncodes(
            RegisterDeviceRequest(
                apnsToken: "nanode-dummy-apns-token-0000000000000000", environment: .sandbox, bundleID: "dev.nanode.app"
            ),
            as: "\(dir)/devices.register.request.json")
        try expectEncodes(
            RegisterDeviceRequest(
                apnsToken: "nanode-dummy-apns-token-1111111111111111", environment: .production,
                bundleID: "dev.nanode.app"),
            as: "\(dir)/devices.register.request__production.json")
        try expectEncodes(
            RegisterLiveActivityRequest(
                token: "nanode-dummy-activity-token-0000000000000000", key: "nanode-dummy-key-0000000000000000",
                environment: .sandbox, bundleID: "dev.nanode.app",
                startedAt: Timestamp(millisecondsSince1970: 1_796_248_820_000)),
            as: "\(dir)/devices.activity.request.json")
        try expectEncodes(EventsQuery.after(96, limit: 100), as: "\(dir)/events.query__after.json")
        try expectEncodes(EventsQuery.before(97), as: "\(dir)/events.query__before.json")
        try expectEncodes(EventsQuery(), as: "\(dir)/events.query__default.json")
        try expectEncodes(FilesQuery(path: "web/src/auth"), as: "\(dir)/files.query.json")
        try expectEncodes(GitHubLinkRequest(code: "link-code-1"), as: "\(dir)/github.link.request.json")
        try expectEncodes(
            NewMessage(
                clientMsgID: "ios-6f1c2a91",
                text: "Also look at the retry helper in src/auth/retry.ts — it may be the culprit.",
                mode: .steer),
            as: "\(dir)/messages.post.request.json")
        try expectEncodes(
            NewMessage(clientMsgID: "cli-0002", text: "Now open a pull request."),
            as: "\(dir)/messages.post.request__default_mode.json")
        try expectEncodes(PutSecretRequest(value: "nanode-dummy-npm-token"), as: "\(dir)/secrets.put.request.json")
        try expectEncodes(
            SettingsPatch(
                idleToWarmSecs: 900, warmToColdSecs: 604_800, maxActiveThreads: 3, maxTurnSecs: 3600,
                threadBudgetUSDMicros: 20_000_000, monthlyBudgetUSDMicros: 200_000_000, defaultModel: "claude-opus-5-5",
                notify: NotifyPatch(turnDone: true, needsInput: true, artifact: false)),
            as: "\(dir)/settings.patch.request.json")
        try expectEncodes(
            SettingsPatch(maxTurnSecs: 1800, notify: NotifyPatch(artifact: true)),
            as: "\(dir)/settings.patch.request__partial.json")
        try expectEncodes(
            CreateThreadRequest(
                id: threadID, title: "Fix flaky login test",
                repo: RepoRef(owner: "acme", name: "web", baseBranch: "main"), model: "claude-opus-5-5", effort: "high",
                message: NewMessage(
                    clientMsgID: "ios-6f1c2a90",
                    text: "The login test fails about one run in five. Find out why and fix it.",
                    mode: .queue)),
            as: "\(dir)/threads.create.request.json")
        try expectEncodes(
            CreateThreadRequest(
                id: "0193A6F0-1111-7ABC-8DEF-0123456789AB",  // upper case in, lower case out
                repo: RepoRef(owner: "acme", name: "api"),
                message: NewMessage(clientMsgID: "cli-0001", text: "Upgrade axum to 0.8 and make the tests pass.")),
            as: "\(dir)/threads.create.request__default_branch_and_mode.json")
        try expectEncodes(CreateThreadRequest(id: thread2), as: "\(dir)/threads.create.request__minimal.json")
        try expectEncodes(
            CreateThreadRequest(
                id: "0193b7d1-2c40-7a1e-9b22-6d7e8f9a0b12", title: "Upgrade the date library",
                repo: RepoRef(owner: "acme", name: "web", baseBranch: "main"), model: "claude-opus-5-5",
                parentThreadID: threadID),
            as: "\(dir)/threads.create.request__parent.json")
        try expectEncodes(TaskOutputQuery(offset: 0, limit: 65536), as: "\(dir)/tasks.output.query.json")
        try expectEncodes(TaskOutputQuery(), as: "\(dir)/tasks.output.query__default.json")
        try expectEncodes(ListThreadsQuery(includeArchived: true), as: "\(dir)/threads.list.query.json")
        try expectEncodes(ListThreadsQuery(), as: "\(dir)/threads.list.query__default.json")
        try expectEncodes(
            PatchThreadRequest(title: "Fix flaky login test (Safari too)", archived: false),
            as: "\(dir)/threads.patch.request.json")
        try expectEncodes(PatchThreadRequest(archived: true), as: "\(dir)/threads.patch.request__archive.json")
        // A model change names both; a model alone runs at its default.
        #expect(
            try JSONValue(encoding: PatchThreadRequest(model: "claude-opus-5-5", effort: "high"))
                == ["model": "claude-opus-5-5", "effort": "high"])
        #expect(try JSONValue(encoding: PatchThreadRequest(model: "claude-opus-5-5")) == ["model": "claude-opus-5-5"])
        try expectEncodes(MarkReadRequest(seq: 118), as: "\(dir)/threads.read.request.json")
        try expectEncodes(
            UsageQuery(
                from: Timestamp(rfc3339: "2026-12-01T00:00:00Z"), to: Timestamp(rfc3339: "2027-01-01T00:00:00.000Z")),
            as: "\(dir)/usage.query.json")
        try expectEncodes(UsageQuery(), as: "\(dir)/usage.query__default.json")
    }

    @Test func queryItems() {
        #expect(
            EventsQuery.after(96, limit: 100).queryItems.map { "\($0.name)=\($0.value!)" } == [
                "after_seq=96", "limit=100",
            ])
        #expect(EventsQuery.before(97).queryItems.map(\.name) == ["before_seq"])
        #expect(ListThreadsQuery(includeArchived: true).queryItems.first?.value == "true")
        #expect(ListThreadsQuery().queryItems.isEmpty)
        #expect(
            UsageQuery(from: Timestamp(millisecondsSince1970: 0)).queryItems.first?.value == "1970-01-01T00:00:00.000Z")
        #expect(FilesQuery(path: "a b").queryItems.first?.value == "a b")
        #expect(TaskOutputQuery().queryItems.isEmpty)
        #expect(TaskOutputQuery(limit: 4096).queryItems.map { "\($0.name)=\($0.value!)" } == ["limit=4096"])
        #expect(
            TaskOutputQuery(offset: 18_283, limit: 65_536).queryItems.map { "\($0.name)=\($0.value!)" }
                == ["offset=18283", "limit=65536"])
    }
}
