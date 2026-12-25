import Foundation
import Testing

@testable import NanodeProto

let threadID: UUIDString = "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01"

/// Meaningful fields of a representative set of fixtures.
@Suite("Decoding fixtures")
struct DecodeTests {
    @Test func thread() throws {
        let t = try Fixtures.decode(NanodeThread.self, "client/http/thread.json")
        #expect(t.id == threadID)
        #expect(t.title == "Fix flaky login test")
        #expect(t.repo == RepoRef(provider: .github, owner: "acme", name: "web", baseBranch: "main"))
        #expect(t.repo?.fullName == "acme/web")
        #expect(t.state == .active && t.state.summary == .active)
        #expect(t.rev == 311 && t.lastSeq == 118 && t.lastReadSeq == 112 && t.isUnread)
        #expect(t.lastActivityAt.rfc3339 == "2026-12-03T01:02:03.123Z")
        #expect(t.createdAt == Timestamp(rfc3339: "2026-12-02T22:00:00Z"))
        #expect(t.usage.modelCostUSDMicros == 6_120_440)
        #expect(t.usage.storedBytes == 63_110_211)
        #expect(!t.archived && !t.waitingForSlot)
        #expect(t.pausesAt?.rfc3339 == "2026-12-03T01:07:03.123Z" && t.shutsDownAt == nil)

        let claudeCode = try Fixtures.decode(NanodeThread.self, "client/http/thread__claude_code.json")
        #expect(claudeCode.runsOn == .claudeCode)
        let claude = try Fixtures.decode(
            ProviderAccount.self, "client/http/model_accounts.account__anthropic_plan_limited_and_key.json")
        #expect(claude.plan?.kind == .claudePlan && claude.plan?.status == .limited)
        #expect(claude.plan?.resetsAt != nil && claude.key?.status == .ok)
        let chatgpt = try Fixtures.decode(
            ProviderAccount.self, "client/http/model_accounts.account__openai_chatgpt_limited.json")
        #expect(chatgpt.plan?.kind == .chatgpt && chatgpt.plan?.name == "plus")
        #expect(chatgpt.plan?.resetsAt?.rfc3339 == "2026-12-11T14:00:00.000Z" && chatgpt.key == nil)
        let none = try Fixtures.decode(ProviderAccount.self, "client/http/model_accounts.account__none.json")
        #expect(none.plan == nil && none.key == nil)
        let warm = try Fixtures.decode(NanodeThread.self, "client/http/thread__warm.json")
        #expect(warm.state == .warm && warm.pausesAt == nil)
        #expect(warm.shutsDownAt?.rfc3339 == "2026-12-06T01:08:10.400Z")

        let unknown = try Fixtures.decode(NanodeThread.self, "client/http/thread__unknown_state.json")
        #expect(unknown.state.rawValue == "hibernating")
        #expect(!unknown.state.isKnown && unknown.state.summary == nil)

        let noRepo = try Fixtures.decode(NanodeThread.self, "client/http/thread__no_repo_cold_waiting.json")
        #expect(noRepo.repo == nil)
        #expect(noRepo.state == .cold && noRepo.waitingForSlot)
        #expect(noRepo.pausesAt == nil && noRepo.shutsDownAt == nil)
    }

    @Test func meAndSettings() throws {
        let me = try Fixtures.decode(Me.self, "client/http/me.json")
        #expect(me.userID == "7c0f5a9e-2d4b-4e8a-9c1f-6b3e2a1d0c55")
        #expect(me.settings.idleToWarmSecs == 300 && me.settings.maxActiveThreads == 5)
        #expect(me.settings.notify == Notify())
        #expect(me.limits == Limits(maxActiveThreads: 10, deletesSignIn: true))
        let models = try Fixtures.decode(ModelList.self, "client/http/models.response.json")
        #expect(!models.models.isEmpty)
    }

    @Test func eventsPage() throws {
        let page = try Fixtures.decode(EventsPage.self, "client/http/events.page.json")
        #expect(page.lastSeq == 118 && page.reachesStart)
        #expect(page.events.map(\.seq) == [1, 2, 3])
        guard case .threadCreated(let created) = page.events[0].body else { Issue.record("not thread.created"); return }
        #expect(created.repo?.baseBranch == "main" && created.model == "claude-opus-5-5")
        guard case .messageUser(let m) = page.events[1].body else { Issue.record("not message.user"); return }
        #expect(m.clientMsgID == "ios-6f1c2a90" && m.mode == .queue)
        #expect(page.events[1].isInput)
        guard case .threadState(let s) = page.events[2].body else { Issue.record("not thread.state"); return }
        #expect(s.state == .waking && s.reason == .userMessage && s.detail == nil)
        let empty = try Fixtures.decode(EventsPage.self, "client/http/events.page__empty.json")
        #expect(empty.events.isEmpty)
    }

    @Test func filesAreToldApartByEntries() throws {
        let dir = try Fixtures.decode(FilesResponse.self, "client/http/files.response__directory.json")
        guard case .directory(let listing) = dir else { Issue.record("not a directory"); return }
        #expect(listing.entries.count == 5 && !listing.truncated)
        #expect(listing.entries[2] == DirEntry(name: "__tests__", kind: .directory, bytes: nil))
        #expect(listing.entries[3].kind == .symlink && listing.entries[4].kind == .other)

        let binary = try Fixtures.decode(FilesResponse.self, "client/http/files.response__binary_file.json")
        #expect(binary == .file(FileContents(path: "web/public/logo.png", bytes: 18211, text: nil, truncated: false)))
        let text = try Fixtures.decode(FilesResponse.self, "client/http/files.response__text_file.json")
        guard case .file(let f) = text else { Issue.record("not a file"); return }
        #expect(f.text != nil)
        let cut = try Fixtures.decode(FilesResponse.self, "client/http/files.response__truncated_file.json")
        guard case .file(let c) = cut else { Issue.record("not a file"); return }
        #expect(c.truncated)

        // files_result_is_told_apart_by_entries (http.rs)
        #expect(
            try NanodeJSON.decode(FilesResponse.self, from: Data(#"{"entries": []}"#.utf8))
                == .directory(.init(entries: [])))
        let file = try NanodeJSON.decode(
            FilesResponse.self, from: Data(#"{"path": "a", "bytes": 1, "truncated": false}"#.utf8))
        #expect(file == .file(FileContents(path: "a", bytes: 1)))
    }

    @Test func otherResponses() throws {
        let diff = try Fixtures.decode(DiffResponse.self, "client/http/diff.response.json")
        #expect(!diff.repos.isEmpty && !diff.repos[0].diff.isEmpty)
        #expect(try Fixtures.decode(DiffResponse.self, "client/http/diff.response__empty.json").repos.isEmpty)

        let live = try Fixtures.decode(LiveView.self, "client/http/desktop.live_view.response.json")
        #expect(live.kind == .novncPage && live.url.value.hasPrefix("https://"))
        #expect("\(live.url)" == "[redacted]")
        #expect(
            try Fixtures.decode(LiveView.self, "client/http/desktop.live_view.response__vnc_websocket.json").kind
                == .vncWebsocket)

        let repos = try Fixtures.decode(GitHubRepos.self, "client/http/github.repos.response.json")
        #expect(repos.githubLogin == "octo-sam" && repos.installations[0].installationID == 58_102_233)
        #expect(repos.installations[0].repos[1] == GitHubRepo(owner: "acme", name: "api", defaultBranch: "trunk"))
        let none = try Fixtures.decode(GitHubRepos.self, "client/http/github.repos.response__not_linked.json")
        #expect(none.githubLogin == nil)

        let push = try Fixtures.decode(PushPayload.self, "client/http/push.payload__artifact.json")
        #expect(push == PushPayload(threadID: threadID, seq: 36, kind: .artifact))
        #expect(
            PushPayload(userInfo: ["thread_id": threadID.rawValue, "seq": 36, "kind": "artifact", "aps": [:]]) == push)

        let health = try Fixtures.decode(Health.self, "client/http/healthz.response.json")
        #expect(health.ok)
        let secrets = try Fixtures.decode(SecretList.self, "client/http/secrets.list.response.json")
        #expect(!secrets.secrets.isEmpty)
        let report = try Fixtures.decode(UsageReport.self, "client/http/usage.report.json")
        #expect(report.total.modelCostUSDMicros >= report.threads.map(\.usage.modelCostUSDMicros).reduce(0, +))
        let url = try Fixtures.decode(SignedURL.self, "client/http/artifacts.url.response.json")
        #expect(url.expiresAt.millisecondsSince1970 > 0)
        let install = try Fixtures.decode(InstallURL.self, "client/http/github.install_url.response.json")
        #expect(!install.authorizeURL.value.isEmpty)
    }

    @Test func errorBodies() throws {
        let body = try Fixtures.decode(ErrorResponse.self, "client/errors/thread_not_found.json")
        #expect(body.error.code == .threadNotFound && body.error.code.httpStatus == 404)
        #expect(try Fixtures.decode(ErrorResponse.self, "client/errors/internal.json").error.code == .internal)
        let future = try NanodeJSON.decode(
            ErrorResponse.self, from: Data(#"{"error":{"code":"future_code","message":"x"}}"#.utf8))
        #expect(future.error.code.rawValue == "future_code" && !future.error.code.isKnown)
        #expect(future.error.code.httpStatus == nil)
    }

    @Test func serverMessages() throws {
        let ready = try ServerMessage(jsonData: try Fixtures.data("client/ws/server/ready.json"))
        #expect(
            ready
                == .ready(
                    Ready(
                        protocolVersion: 1, userID: "7c0f5a9e-2d4b-4e8a-9c1f-6b3e2a1d0c55",
                        deviceID: "5d3e8f21-9a7b-4c6d-8e2f-1a0b9c8d7e6f",
                        serverTime: Timestamp(rfc3339: "2026-12-03T01:02:03.456Z")!)))

        guard case .caughtUp(let c) = try Fixtures.decode(ServerMessage.self, "client/ws/server/caught_up.json") else {
            Issue.record("not caught_up")
            return
        }
        #expect(c.seq == 118 && c.openItems.count == 3)
        #expect(
            c.openItems[2]
                == OpenItem(
                    itemID: "toolu_01ZzQ1", kind: .toolOutput, text: "…\n✓ 812 tests passed\n", textOffset: 40211))
        #expect(c.terminals[0].terminalID == agentTerminalID && c.terminals[1].owner == .user)
        #expect(c.desktop == DesktopInfo(running: true, control: .user))

        guard case .delta(let d) = try Fixtures.decode(ServerMessage.self, "client/ws/server/delta__text.json") else {
            Issue.record("not delta")
            return
        }
        #expect(d.kind == .text && d.offset == 13 && d.itemID == "msg_01J9AB:1")

        guard case .event(let e) = try Fixtures.decode(ServerMessage.self, "client/ws/server/event.json") else {
            Issue.record("not event")
            return
        }
        #expect(e.seq == 97 && e.turnID == "0193a6c4-6f00-7d2e-8b11-3c4d5e6f7a06")
        #expect(e.body == .turnStarted(TurnStarted(trigger: .user, inputSeqs: [97])))

        let patch = try Fixtures.decode(ServerMessage.self, "client/ws/server/thread.patch.json")
        guard case .threadPatch(.full(let t)) = patch else { Issue.record("not a full patch"); return }
        #expect(t.state == .pausing && t.rev == 312 && patch.threadID == threadID)
        let deleted = try Fixtures.decode(ServerMessage.self, "client/ws/server/thread.patch__deleted.json")
        #expect(deleted == .threadPatch(.deleted(threadID: "0193a1f0-55aa-7c3a-9f00-0000000000b2", rev: 19)))

        #expect(
            try Fixtures.decode(ServerMessage.self, "client/ws/server/resync.json")
                == .resync(Resync(threadID: threadID, lastSeq: 4118)))
        #expect(
            try Fixtures.decode(ServerMessage.self, "client/ws/server/ack.json")
                == .ack(Ack(clientMsgID: "ios-6f1c2a91", threadID: threadID, seq: 20)))
        #expect(
            try Fixtures.decode(ServerMessage.self, "client/ws/server/error__terminal_limit.json")
                == .error(
                    ServerError(code: .terminalLimit, message: "This socket already holds 8 terminals.", ref: "r4")))
        #expect(
            try Fixtures.decode(ServerMessage.self, "client/ws/server/error__no_ref.json")
                == .error(ServerError(code: .rateLimited, message: "Too many ops. Slow down.")))
        #expect(
            try Fixtures.decode(ServerMessage.self, "client/ws/server/pong.json")
                == .pong(Ping(t: .int(1_764_723_723_123))))
        #expect(try Fixtures.decode(ServerMessage.self, "client/ws/server/pong__no_t.json") == .pong(Ping()))
        #expect(
            try Fixtures.decode(ServerMessage.self, "client/ws/server/term.closed.json")
                == .termClosed(TermClosed(channel: 2, exitCode: 130)))
        #expect(
            try Fixtures.decode(ServerMessage.self, "client/ws/server/term.closed__no_exit.json")
                == .termClosed(TermClosed(channel: 1)))
        #expect(
            try Fixtures.decode(ServerMessage.self, "client/ws/server/term.attached.json")
                == .termAttached(
                    TermAttached(reqID: "r1", threadID: threadID, terminalID: "agent", channel: 1, cols: 120, rows: 32))
        )
        guard case .authOK(let ok) = try Fixtures.decode(ServerMessage.self, "client/ws/server/auth.ok.json") else {
            Issue.record("not auth.ok")
            return
        }
        #expect(ok.expiresAt.rfc3339 == "2026-12-03T02:02:03.000Z")
        guard case .baseline(let b) = try Fixtures.decode(ServerMessage.self, "client/ws/server/baseline.json") else {
            Issue.record("not baseline")
            return
        }
        #expect(b.thread.id == b.threadID)

        let unknown = try Fixtures.decode(ServerMessage.self, "client/ws/server/zz_unknown.presence_of_others.json")
        #expect(unknown == .unknown(op: "viewers", fields: ["thread_id": .string(threadID.rawValue), "count": 2]))
    }

    @Test func unknownClientOp() throws {
        let op = try Fixtures.decode(ClientMessage.self, "client/ws/client/zz_unknown.typing.json")
        #expect(op == .unknown(op: "typing", fields: ["thread_id": .string(threadID.rawValue), "active": true]))
    }

    @Test func items() throws {
        func item(_ name: String) throws -> (Event, Item) {
            let e = try Fixtures.decode(Event.self, "events/\(name).json")
            switch e.body {
            case .itemStarted(let i), .itemCompleted(let i): return (e, i)
            default: throw FixtureError("\(name) is not an item event")
            }
        }
        let (_, message) = try item("item.completed__agent_message")
        #expect(message.kind == "agent_message" && message.title == "Message")
        guard case .agentMessage(let text) = message.detail else { Issue.record("not agent_message"); return }
        #expect(text.hasSuffix("🔍"))
        #expect(message.detail.finalText?.kind == .text)

        let (_, started) = try item("item.started__tool_call_shell")
        guard case .toolCall(let running) = started.detail else { Issue.record("not tool_call"); return }
        #expect(running.status == .running && running.output == nil && running.terminalID == "agent")
        #expect(running.input["command"]?.stringValue?.hasPrefix("for i in") == true)

        let (_, failed) = try item("item.completed__tool_call_shell_failed")
        guard case .toolCall(let call) = failed.detail else { Issue.record("not tool_call"); return }
        #expect(call.status == .error && call.exitCode == 1 && call.channel == .shell && call.durationMs == 4120)
        #expect(call.input["timeout"] == .int(120))

        let (_, cut) = try item("item.completed__tool_call_truncated")
        guard case .toolCall(let big) = cut.detail else { Issue.record("not tool_call"); return }
        #expect(big.output?.truncated == true && big.output?.totalBytes == 2_871_340)

        let (_, pixels) = try item("item.completed__tool_call_pixels")
        guard case .toolCall(let px) = pixels.detail else { Issue.record("not tool_call"); return }
        #expect(px.channel == .pixels && px.input == .emptyObject)

        let (_, plan) = try item("item.completed__unknown_kind")
        #expect(plan.kind == "plan" && plan.title == "Plan: 2 of 3 steps done")
        guard case .unknown(_, let fields) = plan.detail else { Issue.record("not unknown"); return }
        #expect(fields["steps"]?.arrayValue?.count == 3)
        #expect(plan.detail.finalText == nil)
    }

    @Test func eventsOfEveryArea() throws {
        func body(_ name: String) throws -> EventBody { try Fixtures.decode(Event.self, "events/\(name).json").body }

        guard case .approvalRequested(let push) = try body("approval.requested__push_default_branch") else {
            Issue.record("not approval.requested")
            return
        }
        #expect(push.kind == .pushDefaultBranch && push.itemID == "toolu_01Rw9g2" && push.expiresAt != nil)
        #expect(push.pushDetails?.ref == "refs/heads/main" && push.pushDetails?.oldSHA.count == 40)
        guard case .approvalRequested(let spend) = try body("approval.requested__spend") else {
            Issue.record("wrong body")
            return
        }
        #expect(spend.details["amount_usd_micros"] == .int(12_000_000) && spend.pushDetails == nil)

        guard case .approvalResolved(let resolved) = try body("approval.resolved__cancelled_turn_closed") else {
            Issue.record("wrong body")
            return
        }
        #expect(resolved.decision == .cancelled && resolved.by == .turnClosed)
        guard case .approvalResolved(let byUser) = try body("approval.resolved__denied_user") else {
            Issue.record("wrong body")
            return
        }
        #expect(byUser.decision == .denied && byUser.by == .user)

        guard case .artifactCreated(let video) = try body("artifact.created__video") else {
            Issue.record("wrong body")
            return
        }
        #expect(video.kind == .video && video.stored && video.durationMs == 18400 && video.mime == "video/mp4")
        #expect(video.expiresAt?.rfc3339 == "2027-01-02T22:11:58.000Z")
        guard case .artifactCreated(let pr) = try body("artifact.created__pull_request") else {
            Issue.record("wrong body")
            return
        }
        #expect(pr.kind == .pullRequest && !pr.stored && pr.url == "https://github.com/acme/web/pull/42")

        guard case .turnCompleted(let done) = try body("turn.completed__completed") else {
            Issue.record("wrong body")
            return
        }
        #expect(
            done.status == .completed && done.usage?.modelCostUSDMicros == 412_350 && done.harnessUsage?.modelCalls == 7
        )
        guard case .turnCompleted(let aborted) = try body("turn.completed__aborted_user") else {
            Issue.record("wrong body")
            return
        }
        #expect(aborted.status == .aborted && aborted.abortedBy == .user && aborted.error == nil)
        guard case .turnCompleted(let lost) = try body("turn.completed__failed_daemon_lost") else {
            Issue.record("wrong body")
            return
        }
        #expect(lost.error?.code == .daemonLost && lost.harnessUsage == nil)

        guard case .inputCancelled(let cancelled) = try body("input.cancelled__refused") else {
            Issue.record("wrong body")
            return
        }
        #expect(cancelled.reason == .refused)
        guard case .inputConsumed(let consumed) = try body("input.consumed__no_turn") else {
            Issue.record("wrong body")
            return
        }
        #expect(consumed.inputSeq == 51)
        guard case .notice(let notice) = try body("notice__model_retry") else { Issue.record("wrong body"); return }
        #expect(notice.level == .warning && notice.code == .modelRetry)
        guard case .triggerReceived(let ci) = try body("trigger.received__github_ci") else {
            Issue.record("wrong body")
            return
        }
        #expect(ci.source == .githubCI && !ci.ref.isEmpty)
        #expect(try Fixtures.decode(Event.self, "events/trigger.received__github_ci.json").isInput)
        guard case .gitPushed(let pushed) = try body("git.pushed__approved") else { Issue.record("wrong body"); return }
        #expect(pushed.approvalID == "0193a6c5-0f00-7a1b-9c2d-4e5f6a7b8c01")
        guard case .desktopState(let desktop) = try body("desktop.state__user_control") else {
            Issue.record("wrong body")
            return
        }
        #expect(desktop.control == .user)
        guard case .terminalOpened(let term) = try body("terminal.opened__user") else {
            Issue.record("wrong body")
            return
        }
        #expect(term == TerminalInfo(terminalID: "t_2", title: "bash", owner: .user, cols: 80, rows: 24))
        guard case .terminalClosed(let closed) = try body("terminal.closed__no_exit") else {
            Issue.record("wrong body")
            return
        }
        #expect(closed.exitCode == nil)
        guard case .threadState(let waking) = try body("thread.state__waking_capacity") else {
            Issue.record("wrong body")
            return
        }
        #expect(waking.state == .waking && waking.reason == .capacity)
        guard case .capsuleWritten(let capsule) = try body("capsule.written") else {
            Issue.record("wrong body")
            return
        }
        #expect(capsule.atSeq > 0)
        guard case .contextCompacted(let compacted) = try body("context.compacted") else {
            Issue.record("wrong body")
            return
        }
        #expect(compacted.tokensAfter < compacted.tokensBefore)
        guard case .messageUser(let steer) = try body("message.user__steer") else { Issue.record("wrong body"); return }
        #expect(steer.mode == .steer)
    }

    @Test func backgroundTasks() throws {
        func body(_ name: String) throws -> EventBody { try Fixtures.decode(Event.self, "events/\(name).json").body }

        let startedEvent = try Fixtures.decode(Event.self, "events/task.started.json")
        #expect(
            startedEvent.body
                == .taskStarted(
                    TaskStarted(
                        taskID: "task_1", title: "Test suite", command: "npm test -- --run", notify: true,
                        itemID: "toolu_01TaskStart")))
        #expect(startedEvent.turnID != nil)
        let noItem = try Fixtures.decode(Event.self, "events/task.started__no_item.json")
        guard case .taskStarted(let server) = noItem.body else { Issue.record("not task.started"); return }
        #expect(server.itemID == nil && !server.notify && noItem.turnID == nil)

        guard case .taskEnded(let exited) = try body("task.ended__exited") else { Issue.record("wrong body"); return }
        #expect(exited == TaskEnded(taskID: "task_1", status: .exited, exitCode: 1, durationMs: 223_706))
        #expect(exited.status.taskState == .exited)
        guard case .taskEnded(let byAgent) = try body("task.ended__stopped_agent") else {
            Issue.record("wrong body")
            return
        }
        #expect(byAgent.status == .stopped && byAgent.stoppedBy == .agent && byAgent.exitCode == nil)
        guard case .taskEnded(let byUser) = try body("task.ended__stopped_user") else {
            Issue.record("wrong body")
            return
        }
        #expect(byUser.stoppedBy == .user && byUser.durationMs == 60_000)
        guard case .taskEnded(let late) = try body("task.ended__timed_out") else { Issue.record("wrong body"); return }
        #expect(late.status == .timedOut && late.status.taskState == .timedOut)
        guard case .taskEnded(let lost) = try body("task.ended__lost") else { Issue.record("wrong body"); return }
        #expect(lost.status == .lost && lost.durationMs == 0 && lost.stoppedBy == nil)

        guard case .caughtUp(let c) = try Fixtures.decode(ServerMessage.self, "client/ws/server/caught_up__tasks.json")
        else {
            Issue.record("not caught_up")
            return
        }
        #expect(c.tasks.map(\.taskID) == ["task_1", "task_2"])
        #expect(c.tasks[0].state == .exited && c.tasks[0].exitCode == 1 && c.tasks[0].outputBytes == 402_114)
        #expect(c.tasks[0].endedAt?.rfc3339 == "2026-12-09T10:03:44.910Z")
        #expect(c.tasks[1].state == .running && c.tasks[1].endedAt == nil && c.tasks[1].exitCode == nil)
        // Absent reads as empty, and an empty list is not written.
        guard case .caughtUp(let plain) = try Fixtures.decode(ServerMessage.self, "client/ws/server/caught_up.json")
        else {
            Issue.record("not caught_up")
            return
        }
        #expect(plain.tasks.isEmpty)
        #expect(try JSONValue(encoding: ServerMessage.caughtUp(plain))["tasks"] == nil)

        let list = try Fixtures.decode(TaskList.self, "client/http/tasks.list.response.json")
        #expect(list.tasks == c.tasks)
        #expect(try Fixtures.decode(TaskList.self, "client/http/tasks.list.response__empty.json").tasks.isEmpty)

        let output = try Fixtures.decode(TaskOutput.self, "client/http/tasks.output.response.json")
        #expect(output.offset == 0 && output.nextOffset == 33 && output.totalBytes == 402_114)
        #expect(output.state == .exited && output.exitCode == 1 && output.text.hasPrefix("> web@1.0.0 test"))
        let tail = try Fixtures.decode(TaskOutput.self, "client/http/tasks.output.response__running.json")
        #expect(tail.state == .running && tail.exitCode == nil && tail.nextOffset == tail.totalBytes)

        let stopped = try Fixtures.decode(TaskStopped.self, "client/http/tasks.stop.response.json")
        #expect(stopped.task.taskID == "task_2" && stopped.task.state == .stopped && stopped.task.endedAt != nil)
    }

    @Test func subagentsAndStartedThreads() throws {
        func item(_ name: String) throws -> ToolCall {
            guard case .itemCompleted(let item) = try Fixtures.decode(Event.self, "events/\(name).json").body,
                case .toolCall(let call) = item.detail
            else { throw FixtureError("\(name) is not a completed tool call") }
            return call
        }
        let subagent = try item("item.completed__tool_call_agent")
        #expect(subagent.channel == .agent && subagent.tool == "run_subagent" && subagent.agentID == nil)
        #expect(subagent.input["context"]?.stringValue == "fresh")
        let child = try item("item.completed__tool_call_subagent_child")
        #expect(child.agentID == "toolu_01Subagent" && child.channel == .shell && child.terminalID == nil)

        guard case .threadSpawned(let spawned) = try Fixtures.decode(Event.self, "events/thread.spawned.json").body
        else {
            Issue.record("not thread.spawned")
            return
        }
        #expect(
            spawned
                == ThreadSpawned(
                    threadID: "0193b7d1-2c40-7a1e-9b22-6d7e8f9a0b12", title: "Upgrade the date library",
                    itemID: "toolu_01StartThread"))
        guard
            case .threadSpawned(let bare) = try Fixtures.decode(Event.self, "events/thread.spawned__no_item.json").body
        else {
            Issue.record("not thread.spawned")
            return
        }
        #expect(bare.itemID == nil)

        guard
            case .triggerReceived(let trigger) = try Fixtures.decode(Event.self, "events/trigger.received__thread.json")
                .body
        else {
            Issue.record("not trigger.received")
            return
        }
        #expect(trigger.source == .thread && trigger.source.isKnown)
        #expect(trigger.ref["parent_thread_id"]?.stringValue == threadID.rawValue)
        #expect(trigger.summary == "Started by \"Fix flaky login test\"")

        guard
            case .threadCreated(let created) = try Fixtures.decode(
                Event.self, "events/thread.created__with_parent.json"
            ).body
        else {
            Issue.record("not thread.created")
            return
        }
        #expect(created.parentThreadID == threadID)
        guard
            case .threadCreated(let plain) = try Fixtures.decode(Event.self, "events/thread.created__with_repo.json")
                .body
        else {
            Issue.record("not thread.created")
            return
        }
        #expect(plain.parentThreadID == nil)

        let child2 = try Fixtures.decode(NanodeThread.self, "client/http/thread__spawned.json")
        #expect(child2.parentThreadID == threadID)
        #expect(try Fixtures.decode(NanodeThread.self, "client/http/thread.json").parentThreadID == nil)
        // Not written when absent.
        #expect(
            try JSONValue(encoding: Fixtures.decode(NanodeThread.self, "client/http/thread.json"))["parent_thread_id"]
                == nil)
    }

    @Test func unknownEventKeepsItsDataVerbatim() throws {
        let raw = try Fixtures.data("events/zz_unknown.plan_updated.json")
        let event = try NanodeJSON.decode(Event.self, from: raw)
        #expect(event.type == "plan.updated")
        guard case .unknown(let type, let data) = event.body else { Issue.record("not unknown"); return }
        #expect(type == "plan.updated" && data == event.data)
        #expect(data["progress"] == .double(0.5))
        #expect(try JSONValue(encoding: event) == JSONValue(data: raw))
    }
}
