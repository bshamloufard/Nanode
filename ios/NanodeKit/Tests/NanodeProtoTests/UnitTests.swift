import Foundation
import Testing

@testable import NanodeProto

func json(_ text: String) throws -> Data { Data(text.utf8) }

// MARK: - text.rs

@Suite("text.rs")
struct TextTests {
    @Test func byteCutsFallOnScalarBoundaries() {
        // "é" is 2 bytes, "日" 3, "🦀" 4.
        let s = "aé日🦀b"
        #expect(s.utf8.count == 1 + 2 + 3 + 4 + 1)
        #expect(WireText.prefix(s, bytes: 0) == "")
        #expect(WireText.prefix(s, bytes: 1) == "a")
        #expect(WireText.prefix(s, bytes: 2) == "a")
        #expect(WireText.prefix(s, bytes: 3) == "aé")
        #expect(WireText.prefix(s, bytes: 5) == "aé")
        #expect(WireText.prefix(s, bytes: 6) == "aé日")
        #expect(WireText.prefix(s, bytes: 9) == "aé日")
        #expect(WireText.prefix(s, bytes: 10) == "aé日🦀")
        #expect(WireText.prefix(s, bytes: 100) == s)

        #expect(WireText.suffix(s, bytes: 0) == "")
        #expect(WireText.suffix(s, bytes: 1) == "b")
        #expect(WireText.suffix(s, bytes: 4) == "b")
        #expect(WireText.suffix(s, bytes: 5) == "🦀b")
        #expect(WireText.suffix(s, bytes: 8) == "日🦀b")
        #expect(WireText.suffix(s, bytes: 100) == s)
    }

    @Test func scalarCutsCountScalarValues() {
        let s = "aé日🦀b"
        #expect(WireText.scalarCount(s) == 5)
        #expect(WireText.prefix(s, scalars: 0) == "")
        #expect(WireText.prefix(s, scalars: 4) == "aé日🦀")
        #expect(WireText.prefix(s, scalars: 9) == s)
        #expect(WireText.suffix(s, scalars: 2) == "🦀b")
        #expect(WireText.suffix(s, scalars: 0) == "")
        #expect(WireText.suffix(s, scalars: 9) == s)
        #expect(WireText.dropPrefix(s, scalars: 3) == "🦀b")
    }

    @Test func scalarsAreNotGraphemesNorUTF16() {
        // A flag is one grapheme of two scalars; "e" plus a combining accent
        // is one grapheme of two scalars; scalars above U+FFFF are two UTF-16 units.
        let s = "🇫🇷e\u{301}🦀"
        #expect(s.count == 3)
        #expect((s as NSString).length == 8)
        #expect(WireText.scalarCount(s) == 5)
        #expect(WireText.prefix(s, scalars: 1) == "\u{1F1EB}")
        #expect(WireText.prefix(s, scalars: 3).unicodeScalars.count == 3)
    }

    @Test func streamWindowCountsCutScalars() {
        // 40 000 two-byte scalars: 80 000 bytes.
        let s = String(repeating: "é", count: 40_000)
        let (window, offset) = WireText.streamWindow(s)
        #expect(window.utf8.count == WireText.streamWindowBytes)
        #expect(Int(offset) + WireText.scalarCount(window) == 40_000)

        let short = "日本語"
        #expect(WireText.streamWindow(short) == (short, 0))
    }

    @Test func toolOutputKeepsHeadAndTail() {
        let short = "ok\n"
        #expect(WireText.truncateToolOutput(short) == (short, false))

        // Three-byte scalars never divide 8 KiB or 24 KiB evenly.
        let long = String(repeating: "日", count: 20_000) + String(repeating: "x", count: 10)
        let (text, truncated) = WireText.truncateToolOutput(long)
        #expect(truncated)
        #expect(text.utf8.count <= WireText.toolOutputCapBytes)
        #expect(text.hasPrefix("日"))
        #expect(text.hasSuffix("xxxxxxxxxx"))
        #expect(
            WireText.prefix(text, bytes: WireText.toolOutputHeadBytes).utf8.count == WireText.toolOutputHeadBytes - 2)
    }
}

// MARK: - time.rs

@Suite("time.rs")
struct TimeTests {
    struct T: Codable, Equatable {
        var at: Timestamp
        var until: Timestamp?
    }

    @Test func writtenWithMillisecondsAndZ() {
        let at = Timestamp(rfc3339: "2026-12-03T01:02:03Z")!
        #expect(at.rfc3339 == "2026-12-03T01:02:03.000Z")
        #expect(Timestamp(rfc3339: "2026-12-03T01:02:03.123456789Z")!.rfc3339 == "2026-12-03T01:02:03.123Z")
        #expect(Timestamp(at.date.addingTimeInterval(0.123456789)).rfc3339 == "2026-12-03T01:02:03.123Z")
        #expect(Timestamp(Date(timeIntervalSince1970: 1_764_723_723.123)).millisecondsSince1970 == 1_764_723_723_123)
    }

    @Test func anyOffsetReadsAsUTC() throws {
        let t = try NanodeJSON.decode(T.self, from: json(#"{"at": "2026-12-03T03:02:03.5+02:00"}"#))
        #expect(String(decoding: try NanodeJSON.encode(t), as: UTF8.self) == #"{"at":"2026-12-03T01:02:03.500Z"}"#)
        #expect(throws: (any Error).self) {
            try NanodeJSON.decode(T.self, from: json(#"{"at": "2026-12-03 01:02:03"}"#))
        }
        #expect(Timestamp(rfc3339: "2026-12-03T01:02:03-00:30")?.rfc3339 == "2026-12-03T01:32:03.000Z")
        #expect(Timestamp(rfc3339: "2026-12-03t01:02:03z") != nil)
        for bad in [
            "2026-13-03T01:02:03Z", "2026-02-30T01:02:03Z", "2026-12-03T24:00:00Z", "2026-12-03T01:02:03.Z", "x",
        ] {
            #expect(Timestamp(rfc3339: bad) == nil, "\(bad)")
        }
    }

    @Test func nullOptionalReadsAbsentAndIsNotWritten() throws {
        let t = try NanodeJSON.decode(T.self, from: json(#"{"at": "2026-12-03T01:02:03.123Z", "until": null}"#))
        #expect(t.until == nil)
        #expect(String(decoding: try NanodeJSON.encode(t), as: UTF8.self) == #"{"at":"2026-12-03T01:02:03.123Z"}"#)
    }

    @Test func calendarEdges() {
        #expect(Timestamp(millisecondsSince1970: 0).rfc3339 == "1970-01-01T00:00:00.000Z")
        #expect(Timestamp(millisecondsSince1970: -1).rfc3339 == "1969-12-31T23:59:59.999Z")
        #expect(Timestamp(rfc3339: "2024-02-29T12:00:00.000Z")!.rfc3339 == "2024-02-29T12:00:00.000Z")
        #expect(Timestamp(rfc3339: "2000-03-01T00:00:00Z")!.millisecondsSince1970 == 951_868_800_000)
        #expect(Timestamp(rfc3339: "1900-02-29T00:00:00Z") == nil)
        let now = Timestamp.now()
        #expect(Timestamp(rfc3339: now.rfc3339) == now)
    }
}

// MARK: - common.rs, codes.rs, basics

@Suite("common.rs and codes.rs")
struct CommonTests {
    @Test func unknownEnumValuesSurvive() throws {
        let state = try NanodeJSON.decode(ThreadState.self, from: json(#""hibernating""#))
        #expect(state == ThreadState(rawValue: "hibernating") && !state.isKnown)
        #expect(state.summary == nil)
        #expect(String(decoding: try NanodeJSON.encode(state), as: UTF8.self) == #""hibernating""#)

        let known = try NanodeJSON.decode(ThreadState.self, from: json(#""warm""#))
        #expect(known == .warm && known.summary == .warm)
        #expect(ThreadState(rawValue: "pausing") == .pausing)
        #expect(ThreadState.deleting.summary == nil)
        #expect(ThreadState.failed.summary == .cold)
    }

    @Test func aThreadIsAsleepWhileItsMachineIsPausedOrGone() {
        #expect(ThreadState.known.filter(\.isAsleep) == [.cold, .warm, .archiving])
        #expect(ThreadState.known.filter(\.isAsleepOrPausing) == [.cold, .pausing, .warm, .archiving])
    }

    @Test func switchOverAnOpenEnum() {
        func label(_ s: ThreadState) -> String {
            switch s {
            case .active: "running"
            case .cold, .failed: "asleep"
            default: "other"
            }
        }
        #expect(label(.active) == "running")
        #expect(label(.failed) == "asleep")
        #expect(label("hibernating") == "other")
    }

    @Test func opaqueIDs() {
        #expect(isValidOpaqueID("it_17"))
        #expect(isValidOpaqueID(String(repeating: "a", count: 64)))
        #expect(!isValidOpaqueID(String(repeating: "a", count: 65)))
        #expect(!isValidOpaqueID(""))
        #expect(!isValidOpaqueID("é"))
        #expect(isValidOpaqueID(newLowercasedUUID()))
    }

    @Test func uuidStrings() throws {
        let upperText = "0193A6C2-7B1E-7C3A-9F00-5B1D2C3E4F01"
        let upper = UUIDString(upperText)
        #expect(upper == threadID)
        #expect(upper?.rawValue == "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01")
        let bad = "not-a-uuid"
        #expect(UUIDString(bad) == nil)
        #expect(throws: (any Error).self) { try NanodeJSON.decode(UUIDString.self, from: json(#""nope""#)) }
        let decoded = try NanodeJSON.decode(UUIDString.self, from: json(#""0193A6C2-7B1E-7C3A-9F00-5B1D2C3E4F01""#))
        #expect(
            String(decoding: try NanodeJSON.encode(decoded), as: UTF8.self)
                == #""0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01""#)
        let fresh = UUIDString.random()
        #expect(fresh.rawValue == fresh.rawValue.lowercased())
        let made = newLowercasedUUID()
        #expect(made == made.lowercased() && UUID(uuidString: made) != nil)
        #expect(fresh.uuid.uuidString.lowercased() == fresh.rawValue)
    }

    @Test func abortReasonMapsToCancelReason() {
        #expect(CancelReason(AbortReason.noEvents) == .noEvents)
        #expect(CancelReason(AbortReason(rawValue: "later")) == CancelReason(rawValue: "later"))
    }

    @Test func codesAreDistinctAndKnown() {
        #expect(ErrorCode.known.count == 63)
        #expect(Set(ErrorCode.known).count == ErrorCode.known.count)
        #expect(ErrorCode.known.allSatisfy { $0.isKnown })
        #expect(ErrorCode.internal.rawValue == "internal")
    }

    @Test func statusesFollowTheTables() {
        #expect(ErrorCode.threadNotFound.httpStatus == 404)
        #expect(ErrorCode.payloadTooLarge.httpStatus == 413)
        #expect(ErrorCode.daemonLost.httpStatus == nil)
        #expect(ErrorCode.accountDeleting.httpStatus == 409)
        #expect(ErrorCode(rawValue: "future_code").httpStatus == nil)
    }

    @Test func closeCodes() {
        #expect(CloseCode.action(for: 4401) == .refreshThenReconnect)
        #expect(CloseCode.action(for: 4403) == .signOut)
        #expect(CloseCode.action(for: 4409) == .doNotReconnect)
        #expect(CloseCode.action(for: 4408) == .reconnectAndResubscribe)
        #expect(CloseCode.action(for: 1012) == .reconnectWithBackoff)
        #expect(CloseCode.action(for: 4429) == .reconnectWithBackoff)
        #expect(CloseCode.action(for: 4400) == .fixRequest)
        #expect(CloseCode.action(for: 1000) == .reconnect)
        #expect(CloseCode.action(for: 1006) == .reconnect)
    }

    @Test func secretsAreRedactedWhenPrinted() throws {
        let op = ClientMessage.auth(Auth(token: "nanode-dummy-access-token"))
        for printed in [
            "\(op)", String(reflecting: op),
            {
                var s = ""
                dump(op, to: &s)
                return s
            }(),
        ] {
            #expect(!printed.contains("nanode-dummy-access-token"), "\(printed)")
        }
        #expect("\(op)".contains("[redacted]"))
        #expect(try op.jsonString().contains("nanode-dummy-access-token"))
    }
}

// MARK: - JSONValue

@Suite("JSONValue")
struct JSONValueTests {
    @Test func keepsEveryKindOfValue() throws {
        let text = #"{"a":null,"b":true,"c":1764723723123,"d":0.5,"e":"s","f":[1,false],"g":{"h":-3}}"#
        let v = try JSONValue(data: json(text))
        #expect(v["a"] == .null && v["b"] == .bool(true) && v["c"] == .int(1_764_723_723_123))
        #expect(v["d"] == .double(0.5) && v["e"] == "s" && v["f"] == [1, false] && v["g"]?["h"] == .int(-3))
        #expect(v["f"]?[1]?.boolValue == false && v["f"]?[5] == nil)
        #expect(try JSONValue(data: v.jsonData()) == v)
        #expect(try JSONValue(data: json("1")) == .int(1))
        #expect(try JSONValue(data: json("true")) == .bool(true))
        #expect(JSONValue.double(3).int64Value == 3 && JSONValue.int(2).doubleValue == 2)
    }
}

// MARK: - events.rs

@Suite("events.rs")
struct EventTests {
    @Test func unknownEventTypeRoundTrips() throws {
        let raw: JSONValue = [
            "thread_id": "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01",
            "seq": 7,
            "ts": "2026-12-03T01:02:03.123Z",
            "type": "plan.updated",
            "turn_id": "0193a6c2-8000-7000-8000-00000000a001",
            "data": ["steps": [["title": "a", "done": false]], "n": 1.5],
        ]
        let event: Event = try raw.decode()
        let typed = try event.parse()
        guard case .unknown(let type, _) = typed else { Issue.record("not unknown"); return }
        #expect(type == "plan.updated")
        let rebuilt = try Event(
            threadID: event.threadID, seq: event.seq, ts: event.ts, turnID: event.turnID, body: typed)
        #expect(try JSONValue(encoding: rebuilt) == raw)
    }

    @Test func missingOrNullDataReadsAsEmptyObject() throws {
        let base: [String: JSONValue] = [
            "thread_id": "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01", "seq": 1, "ts": "2026-12-03T01:02:03.123Z",
            "type": "future",
        ]
        let a: Event = try JSONValue.object(base).decode()
        #expect(a.data == .emptyObject)
        var withNull = base
        withNull["data"] = .null
        withNull["turn_id"] = .null
        let b: Event = try JSONValue.object(withNull).decode()
        #expect(b.data == .emptyObject && b.turnID == nil)
        let written = try JSONValue(encoding: b)
        #expect(written["turn_id"] == nil, "absent optional field is omitted")
        #expect(written["data"] == .emptyObject, "data is always written")
    }

    @Test func unknownItemKindKeepsItsFields() throws {
        let raw: JSONValue = ["id": "it_9", "kind": "plan", "title": "Plan", "steps": ["a", "b"]]
        let item: Item = try raw.decode()
        #expect(item.kind == "plan" && item.title == "Plan")
        #expect(try JSONValue(encoding: item) == raw)
    }

    @Test func aKnownTypeWithBadDataIsKeptAndMarkedInvalid() throws {
        let raw: JSONValue = [
            "thread_id": "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01", "seq": 3, "ts": "2026-12-03T01:02:03.123Z",
            "type": "turn.started", "data": ["trigger": 5],
        ]
        let event: Event = try raw.decode()
        #expect(event.seq == 3)
        #expect(throws: (any Error).self) { try event.parse() }
        guard case .invalid(let type, let data, _) = event.body else { Issue.record("not invalid"); return }
        #expect(type == "turn.started" && data == raw["data"])
        #expect(try JSONValue(encoding: event) == raw)
    }

    @Test func unknownEnumValuesInsideEventsAreKept() throws {
        let data: JSONValue = ["status": "paused", "aborted_by": "cosmic_ray", "duration_ms": 1]
        guard case .turnCompleted(let t) = try EventBody.parse(type: "turn.completed", data: data) else {
            Issue.record("not turn.completed")
            return
        }
        #expect(t.status.rawValue == "paused" && t.abortedBy?.rawValue == "cosmic_ray")
        #expect(try EventBody.turnCompleted(t).parts().data == data)
    }

    @Test func aTaskEndOfAnUnknownStatusIsKept() throws {
        let data: JSONValue = ["task_id": "t", "status": "evicted", "stopped_by": "admin", "duration_ms": 5]
        guard case .taskEnded(let t) = try EventBody.parse(type: "task.ended", data: data) else {
            Issue.record("not task.ended")
            return
        }
        #expect(!t.status.isKnown && t.stoppedBy?.rawValue == "admin")
        // The status names the state it leaves the task in, known or not.
        #expect(t.status.taskState.rawValue == "evicted" && !t.status.taskState.isKnown)
        #expect(Set(TaskEndStatus.known.map(\.taskState)) == Set(TaskState.known).subtracting([.running]))
        #expect(try EventBody.taskEnded(t).parts().data == data)
    }

    @Test func toolOutputFromFull() {
        #expect(ToolOutput(full: "hi") == ToolOutput(text: "hi", truncated: false, totalBytes: 2))
        let big = ToolOutput(full: String(repeating: "x", count: 40_000))
        #expect(big.truncated && big.totalBytes == 40_000 && big.text.utf8.count == 32 * 1024)
    }

    @Test func pushDetailsRoundTrip() throws {
        let d = PushDefaultBranchDetails(repo: "acme/web", ref: "refs/heads/main", oldSHA: "1a2b", newSHA: "9c1e")
        #expect(try PushDefaultBranchDetails(details: d.details) == d)
    }

    @Test func eventsRoundTripThroughStorage() throws {
        // The app stores events and threads as JSON and reads them back.
        for (path, data) in try Fixtures.all() where path.hasPrefix("events/") {
            let event = try NanodeJSON.decode(Event.self, from: data)
            let stored = try NanodeJSON.encode(event)
            let back = try NanodeJSON.decode(Event.self, from: stored)
            #expect(back == event, "\(path)")
            #expect(back.data == (try JSONValue(data: data))["data"], "\(path): raw data kept")
            #expect(back.body == event.body, "\(path)")
        }
        let thread = try Fixtures.decode(NanodeThread.self, "client/http/thread.json")
        #expect(try NanodeJSON.decode(NanodeThread.self, from: NanodeJSON.encode(thread)) == thread)
    }

    @Test func bodiesBuildEvents() throws {
        let body = EventBody.itemCompleted(
            Item(id: "it", title: "Message", detail: .agentMessage(text: "Hello.")))
        let e = try Event(threadID: threadID, seq: 4, ts: Timestamp(millisecondsSince1970: 0), body: body)
        #expect(e.type == "item.completed")
        #expect(e.data == ["item": ["id": "it", "kind": "agent_message", "title": "Message", "text": "Hello."]])
        #expect(e.body == body)
    }
}

// MARK: - ws.rs and http.rs

@Suite("ws.rs and http.rs")
struct MessageTests {
    @Test func unknownOpRoundTrips() throws {
        let raw: JSONValue = ["op": "typing", "thread_id": "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01", "on": true]
        let op: ClientMessage = try raw.decode()
        guard case .unknown(let tag, _) = op else { Issue.record("not unknown"); return }
        #expect(tag == "typing")
        #expect(try JSONValue(encoding: op) == raw)
    }

    @Test func unknownFieldsAreIgnored() throws {
        let text =
            #"{"op": "ack", "client_msg_id": "m1", "seq": 4, "future": [1, 2], "thread_id": "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01"}"#
        let msg = try ServerMessage(jsonString: text)
        guard case .ack(let ack) = msg else { Issue.record("not an ack"); return }
        #expect(ack.seq == 4)
        #expect(try JSONValue(encoding: msg)["future"] == nil)
        let thread = try Fixtures.json("client/http/thread.json")
        guard case .object(var fields) = thread else { return }
        fields["new_field"] = ["x": 1]
        #expect(try JSONValue.object(fields).decode(as: NanodeThread.self).rev == 311)
    }

    @Test func missingTagIsAnError() {
        #expect(throws: (any Error).self) {
            try NanodeJSON.decode(ClientMessage.self, from: json(#"{"thread_id": "x"}"#))
        }
        #expect(throws: (any Error).self) { try NanodeJSON.decode(ClientMessage.self, from: json(#"{"op": 3}"#)) }
        #expect(throws: (any Error).self) { try ServerMessage(jsonString: #"{"seq": 1}"#) }
    }

    @Test func aKnownOpWithAWrongPayloadIsAnError() {
        #expect(throws: (any Error).self) {
            try NanodeJSON.decode(ClientMessage.self, from: json(#"{"op": "subscribe"}"#))
        }
        #expect(throws: (any Error).self) { try ServerMessage(jsonString: #"{"op": "ack"}"#) }
    }

    @Test func eventsQueryResolution() {
        #expect(EventsQuery().resolve() == .success(.after(0, limit: 500)))
        #expect(EventsQuery(beforeSeq: 97, limit: 5000).resolve() == .success(.before(97, limit: 2000)))
        #expect(EventsQuery(afterSeq: 1, limit: 0).resolve() == .success(.after(1, limit: 1)))
        #expect(EventsQuery(afterSeq: 1, beforeSeq: 9).resolve() == .failure(.invalidRequest))
    }

    @Test func limitsFromAnOlderServerDoNotDeleteTheSignInUser() throws {
        let limits = try NanodeJSON.decode(Limits.self, from: json(#"{"max_active_threads": 10}"#))
        #expect(!limits.deletesSignIn)
    }

    @Test func settingsRanges() {
        let limits = Limits(maxActiveThreads: 10)
        #expect(SettingsPatch(idleToWarmSecs: 60, maxActiveThreads: 10).checkRanges(limits: limits) == nil)
        for bad in [
            SettingsPatch(idleToWarmSecs: 59), SettingsPatch(warmToColdSecs: 2_592_001),
            SettingsPatch(maxActiveThreads: 0),
            SettingsPatch(maxActiveThreads: 11), SettingsPatch(maxTurnSecs: 299),
            SettingsPatch(monthlyBudgetUSDMicros: -1),
        ] {
            #expect(bad.checkRanges(limits: limits) == .settingOutOfRange, "\(bad)")
        }
        var settings = Settings(defaultModel: "claude-opus-5-5")
        SettingsPatch(maxTurnSecs: 900, notify: NotifyPatch(artifact: false)).apply(to: &settings)
        #expect(settings.maxTurnSecs == 900)
        #expect(settings.notify == Notify(turnDone: true, needsInput: true, artifact: false))
    }

    @Test func secretNames() {
        #expect(SecretName.isValid("NPM_TOKEN"))
        #expect(SecretName.isValid("_X"))
        #expect(SecretName.isValid("A" + String(repeating: "B", count: 63)))
        #expect(!SecretName.isValid("A" + String(repeating: "B", count: 64)))
        for bad in ["", "1ABC", "npm_token", "A-B"] { #expect(!SecretName.isValid(bad), "\(bad)") }
        for name in [
            "PATH", "HTTPS_PROXY", "NODE_OPTIONS", "NANODE_HOME", "PI_X", "LD_PRELOAD", "BASH_ENV", "PROMPT_COMMAND",
            "SSL_CERT_FILE", "GIT_SSH_COMMAND", "GIT_CONFIG_COUNT",
        ] {
            #expect(SecretName.isReserved(name), "\(name)")
        }
        for name in ["NPM_TOKEN", "PATHS", "MY_HTTPS_PROXY", "API_KEY", "GIT_TOKEN", "ENVIRONMENT"] {
            #expect(!SecretName.isReserved(name), "\(name)")
        }
    }
}

// MARK: - frame.rs: terminal frames

@Suite("Terminal frames")
struct FrameTests {
    @Test func termFrameRoundTrip() throws {
        let frame = TermFrame(kind: .output, channel: 0x0102, data: Data("ls\r\n".utf8))
        let bytes = frame.encode()
        #expect(Array(bytes) == [2, 1, 2, 0x6C, 0x73, 0x0D, 0x0A])
        #expect(try TermFrame.decode(bytes) == frame)

        let empty = TermFrame(kind: .input, channel: 1, data: Data())
        #expect(try TermFrame.decode(empty.encode()) == empty)
        // A slice whose indices do not start at 0.
        let padded = Data([9, 9] + Array(bytes))
        #expect(try TermFrame.decode(padded.dropFirst(2)) == frame)
    }

    @Test func termFrameRejections() {
        #expect(throws: FrameError.tooShort(length: 0, minimum: 3)) { try TermFrame.decode(Data()) }
        #expect(throws: FrameError.tooShort(length: 2, minimum: 3)) { try TermFrame.decode(Data([1, 0])) }
        #expect(throws: FrameError.unknownKind(0)) { try TermFrame.decode(Data([0, 0, 1])) }
        #expect(throws: FrameError.unknownKind(3)) { try TermFrame.decode(Data([3, 0, 1, 9])) }
    }

    @Test func inputIsSplitAt64KiB() {
        let data = Data(repeating: 0x61, count: 64 * 1024 * 2 + 5)
        let frames = TermFrame.inputFrames(channel: 7, data: data)
        #expect(frames.map(\.data.count) == [65_536, 65_536, 5])
        #expect(frames.allSatisfy { $0.kind == .input && $0.channel == 7 && $0.isWithinPayloadCap })
        #expect(frames.reduce(Data()) { $0 + $1.data } == data)
        #expect(TermFrame.inputFrames(channel: 1, data: Data()).count == 1)
        #expect(!TermFrame(kind: .input, channel: 1, data: Data(count: 65_537)).isWithinPayloadCap)
    }
}
