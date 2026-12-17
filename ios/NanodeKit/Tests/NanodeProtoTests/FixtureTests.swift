import Foundation
import Testing

@testable import NanodeProto

// Every fixture under crates/nanode-proto/fixtures/{client,events}, decoded
// as its real type, written back and compared, as fixtures.rs does.
//
// File naming (fixtures.rs): `<tag>[__<variant>].json`, where `<tag>` is the
// message's `op`, the event `type`, or the HTTP body's name in
// `client/http`; error bodies are named by their code; files starting
// `zz_unknown` hold a tag this build does not know.

/// The HTTP body names of fixtures.rs's `http_table!`, with their types.
let httpBodies: [String: @Sendable (Data) throws -> Void] = [
    "thread": { try roundtrip(NanodeThread.self, $0) },
    "threads.create.request": { try roundtrip(CreateThreadRequest.self, $0) },
    "threads.list.query": { try roundtrip(ListThreadsQuery.self, $0) },
    "threads.list.response": { try roundtrip(ThreadList.self, $0) },
    "threads.patch.request": { try roundtrip(PatchThreadRequest.self, $0) },
    "threads.read.request": { try roundtrip(MarkReadRequest.self, $0) },
    "events.query": { try roundtrip(EventsQuery.self, $0) },
    "events.page": {
        let page = try roundtrip(EventsPage.self, $0)
        for event in page.events { try checkEventData(event) }
    },
    "messages.post.request": { try roundtrip(NewMessage.self, $0) },
    "messages.post.response": { try roundtrip(MessageAccepted.self, $0) },
    "approvals.decide.request": { try roundtrip(DecideApprovalRequest.self, $0) },
    "artifacts.url.response": { try roundtrip(SignedURL.self, $0) },
    "usage": { try roundtrip(Usage.self, $0) },
    "files.query": { try roundtrip(FilesQuery.self, $0) },
    "files.response": { try roundtrip(FilesResponse.self, $0) },
    "diff.response": { try roundtrip(DiffResponse.self, $0) },
    "tasks.list.response": { try roundtrip(TaskList.self, $0) },
    "tasks.output.query": { try roundtrip(TaskOutputQuery.self, $0) },
    "tasks.output.response": { try roundtrip(TaskOutput.self, $0) },
    "tasks.stop.response": { try roundtrip(TaskStopped.self, $0) },
    "desktop.live_view.response": { try roundtrip(LiveView.self, $0) },
    "desktop.control.request": { try roundtrip(DesktopControlRequest.self, $0) },
    "me": { try roundtrip(Me.self, $0) },
    "settings": { try roundtrip(Settings.self, $0) },
    "settings.patch.request": { try roundtrip(SettingsPatch.self, $0) },
    "usage.query": { try roundtrip(UsageQuery.self, $0) },
    "usage.report": { try roundtrip(UsageReport.self, $0) },
    "models.response": { try roundtrip(ModelList.self, $0) },
    "devices.register.request": { try roundtrip(RegisterDeviceRequest.self, $0) },
    "devices.activity.request": { try roundtrip(RegisterLiveActivityRequest.self, $0) },
    "live.news": { try roundtrip(LiveNews.self, $0) },
    "secrets.list.response": { try roundtrip(SecretList.self, $0) },
    "secrets.put.request": { try roundtrip(PutSecretRequest.self, $0) },
    "github.repos.response": { try roundtrip(GitHubRepos.self, $0) },
    "github.install_url.response": { try roundtrip(InstallURL.self, $0) },
    "github.link.request": { try roundtrip(GitHubLinkRequest.self, $0) },
    "model_accounts.list.response": { try roundtrip(ProviderAccountList.self, $0) },
    "model_accounts.account": { try roundtrip(ProviderAccount.self, $0) },
    "model_accounts.api_key.request": { try roundtrip(PutAPIKeyRequest.self, $0) },
    "model_accounts.chatgpt.start.request": { try roundtrip(ChatGPTSignInRequest.self, $0) },
    "model_accounts.chatgpt.start.response": { try roundtrip(ChatGPTSignInStart.self, $0) },
    "model_accounts.chatgpt.finish.request": { try roundtrip(ChatGPTSignInFinish.self, $0) },
    "model_accounts.claude_plan.request": { try roundtrip(PutClaudePlanRequest.self, $0) },
    "healthz.response": { try roundtrip(Health.self, $0) },
    "push.payload": { try roundtrip(PushPayload.self, $0) },
]

/// The typed view of an event must read, and write back the same type and data.
@discardableResult
func checkEventData(_ event: Event) throws -> EventBody {
    let body = try event.parse()
    let (type, data) = try body.parts()
    guard type == event.type, data == event.data else {
        throw FixtureError("typed \(event.type) written back differently: \(data)")
    }
    if case .invalid = event.body { throw FixtureError("body is invalid") }
    return body
}

/// A tool output's `total_bytes` is its text's length unless the text was cut.
func checkToolOutput(_ body: EventBody) throws {
    switch body {
    case .itemStarted(let item), .itemCompleted(let item): try checkToolOutput(item)
    default: break
    }
}

func checkToolOutput(_ item: Item) throws {
    guard case .toolCall(let call) = item.detail, let out = call.output else { return }
    let len = Int64(out.text.utf8.count)
    let consistent = out.truncated ? out.totalBytes > len : out.totalBytes == len
    if !consistent {
        throw FixtureError("output text is \(len) bytes, total_bytes \(out.totalBytes) (truncated \(out.truncated))")
    }
}

func tagOf(_ stem: String) -> String {
    String(stem.components(separatedBy: "__")[0])
}

func expectTag(_ actual: String, _ stem: String) throws {
    if !stem.hasPrefix("zz_unknown"), actual != tagOf(stem) {
        throw FixtureError("file name says `\(tagOf(stem))`, message is `\(actual)`")
    }
}

func expectUnknown(_ isUnknown: Bool, _ stem: String) throws {
    if isUnknown != stem.hasPrefix("zz_unknown") {
        throw FixtureError(isUnknown ? "read as an unknown tag" : "a `zz_unknown` fixture read as a known tag")
    }
}

func check(path: String, data: Data) throws {
    guard let slash = path.lastIndex(of: "/") else { throw FixtureError("fixture outside an area directory") }
    let dir = String(path[..<slash])
    let stem = String(path[path.index(after: slash)...].dropLast(".json".count))
    switch dir {
    case "events":
        let event = try roundtrip(Event.self, data)
        try expectTag(event.type, stem)
        let body = try checkEventData(event)
        try checkToolOutput(body)
        if case .unknown = body { try expectUnknown(true, stem) } else { try expectUnknown(false, stem) }
    case "client/ws/client":
        let op = try roundtrip(ClientMessage.self, data)
        try expectTag(op.op, stem)
        if case .unknown = op { try expectUnknown(true, stem) } else { try expectUnknown(false, stem) }
    case "client/ws/server":
        let msg = try roundtrip(ServerMessage.self, data)
        try expectTag(msg.op, stem)
        if case .event(let e) = msg { try checkEventData(e) }
        if case .unknown = msg { try expectUnknown(true, stem) } else { try expectUnknown(false, stem) }
    case "client/http":
        guard let check = httpBodies[tagOf(stem)] else { throw FixtureError("no body type is named `\(tagOf(stem))`") }
        try check(data)
    case "client/errors":
        let body = try roundtrip(ErrorResponse.self, data)
        if body.error.code.rawValue != tagOf(stem) || !body.error.code.isKnown {
            throw FixtureError("file name and known code differ: \(body.error.code)")
        }
    default:
        throw FixtureError("unknown fixture directory `\(dir)`")
    }
}

@Suite("Fixtures")
struct FixtureTests {
    @Test("every fixture decodes as its type and round-trips")
    func everyFixtureRoundTrips() throws {
        let fixtures = try Fixtures.all()
        #expect(fixtures.count > 200, "fixtures missing: found \(fixtures.count)")
        var failures: [String] = []
        for (path, data) in fixtures {
            do {
                try check(path: path, data: data)
            } catch {
                failures.append("\(path): \(error)")
            }
        }
        #expect(failures.isEmpty, "\(failures.count) fixture(s) failed:\n\(failures.joined(separator: "\n"))")
    }

    @Test("every HTTP body has a fixture")
    func everyBodyHasAFixture() throws {
        let names = Set(try Fixtures.all().map(\.path))
        for body in httpBodies.keys {
            let has = names.contains { $0 == "client/http/\(body).json" || $0.hasPrefix("client/http/\(body)__") }
            #expect(has, "client/http/\(body)")
        }
        for dir in ["events", "client/ws/client", "client/ws/server"] {
            #expect(names.contains { $0.hasPrefix("\(dir)/zz_unknown") }, "\(dir)/zz_unknown…")
        }
    }

    @Test("every event type, item kind and op this build knows has a fixture")
    func everyTagHasAFixture() throws {
        var eventTypes: Set<String> = []
        var itemKinds: Set<String> = []
        var clientOps: Set<String> = []
        var serverOps: Set<String> = []
        for (path, data) in try Fixtures.all() {
            if path.hasPrefix("events/") {
                let event = try NanodeJSON.decode(Event.self, from: data)
                eventTypes.insert(event.type)
                switch event.body {
                case .itemStarted(let item), .itemCompleted(let item): itemKinds.insert(item.kind)
                default: break
                }
            } else if path.hasPrefix("client/ws/client/") {
                clientOps.insert(try NanodeJSON.decode(ClientMessage.self, from: data).op)
            } else if path.hasPrefix("client/ws/server/") {
                serverOps.insert(try NanodeJSON.decode(ServerMessage.self, from: data).op)
            }
        }
        #expect(Set(EventBody.knownTypes).subtracting(eventTypes).isEmpty)
        #expect(Set(ItemDetail.knownKinds).subtracting(itemKinds).isEmpty)
        #expect(Set(ClientMessage.knownOps).subtracting(clientOps).isEmpty)
        #expect(Set(ServerMessage.knownOps).subtracting(serverOps).isEmpty)
    }

    @Test("every known error code has a fixture body or appears in a turn or notice")
    func everyClientCodeIsSeen() throws {
        var seen: Set<String> = []
        for (path, data) in try Fixtures.all() {
            let json = try JSONValue(data: data)
            if path.hasPrefix("client/errors/") { seen.insert(json["error"]?["code"]?.stringValue ?? "") }
            if path.hasPrefix("events/") {
                if let code = json["data"]?["code"]?.stringValue { seen.insert(code) }
                if let code = json["data"]?["error"]?["code"]?.stringValue { seen.insert(code) }
            }
        }
        // The client protocol's codes (codes.rs lists the daemon's after `ci_trigger_limit`).
        let clientCodes = ErrorCode.known.prefix { $0 != .unknownMethod }
        for code in clientCodes {
            #expect(seen.contains(code.rawValue), "\(code)")
        }
    }
}
