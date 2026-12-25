import Foundation
import NanodeProto
import NanodeSync

/// A thread's log made of real events (the package's own types), read by
/// the package's own reducer, for the mapper's tests. Events are a second
/// apart unless a test says otherwise.
struct ThreadLogBuilder {
    static let threadID: UUIDString = "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01"
    static let turnID: UUIDString = "0193a6c4-1a00-7d2e-8b11-3c4d5e6f7a01"
    static let start = Date(timeIntervalSince1970: 1_800_000_000)

    private(set) var events: [Event] = []
    /// When the last event happened.
    private(set) var now = start
    /// When the turn started, once it has.
    private(set) var turnStartedAt: Date?

    var timeline: ThreadTimeline { ThreadTimeline(events: events) }

    /// A tool call as the agent makes it.
    struct Call {
        var id: String
        var title: String
        var tool = "bash"
        var channel: ToolChannel = .shell
        var input: JSONValue
        var agent: String?

        static func shell(_ id: String, _ command: String, agent: String? = nil) -> Call {
            Call(id: id, title: command, input: ["command": .string(command)], agent: agent)
        }

        static func edit(_ id: String, _ path: String, from old: String, to new: String) -> Call {
            Call(
                id: id, title: path, tool: "Edit", channel: .files,
                input: ["file_path": .string(path), "old_string": .string(old), "new_string": .string(new)])
        }

        static func subagent(_ id: String, title: String, prompt: String, context: String? = nil) -> Call {
            var input: [String: JSONValue] = ["title": .string(title), "prompt": .string(prompt)]
            if let context { input["context"] = .string(context) }
            return Call(id: id, title: title, tool: "run_subagent", channel: .agent, input: .object(input))
        }

        static func startThread(_ id: String, title: String) -> Call {
            Call(
                id: id, title: "Start thread: \(title)", tool: "start_thread", channel: .nanode,
                input: ["title": .string(title), "prompt": .string("p")])
        }

        static func taskStart(_ id: String, title: String, command: String) -> Call {
            Call(
                id: id, title: title, tool: "task_start", channel: .nanode,
                input: ["command": .string(command), "title": .string(title)])
        }
    }

    @discardableResult
    mutating func add(_ body: EventBody, inTurn: Bool = true, after seconds: TimeInterval = 1) throws -> Int64 {
        now = now.addingTimeInterval(seconds)
        let seq = Int64(events.count) + 1
        events.append(
            try Event(
                threadID: Self.threadID, seq: seq, ts: Timestamp(now), turnID: inTurn ? Self.turnID : nil, body: body))
        return seq
    }

    /// A message from the user, and the turn it starts.
    mutating func startTurn(_ text: String = "Run the tests") throws {
        let seq = try userMessage(text)
        try add(.turnStarted(TurnStarted(trigger: .user, inputSeqs: [seq])))
        turnStartedAt = now
    }

    @discardableResult
    mutating func userMessage(_ text: String, mode: MessageMode = .queue) throws -> Int64 {
        try add(
            .messageUser(MessageUser(clientMsgID: "msg-\(events.count + 1)", text: text, mode: mode)), inTurn: false)
    }

    /// The agent takes a message into the turn it is in.
    mutating func hear(_ seq: Int64) throws {
        try add(.inputConsumed(InputConsumed(inputSeq: seq)))
    }

    mutating func endTurn() throws {
        try add(.turnCompleted(TurnCompleted(status: .completed, durationMs: 1000)))
    }

    /// An agent message, started and completed.
    mutating func say(_ id: String, _ text: String, after seconds: TimeInterval = 1) throws {
        try add(.itemStarted(Item(id: id, title: "Message", detail: .agentMessage(text: ""))), after: seconds)
        try add(.itemCompleted(Item(id: id, title: "Message", detail: .agentMessage(text: text))))
    }

    mutating func think(_ id: String, _ text: String) throws {
        try add(.itemStarted(Item(id: id, title: "Thinking", detail: .reasoning(text: ""))))
        try add(.itemCompleted(Item(id: id, title: "Thinking", detail: .reasoning(text: text))))
    }

    mutating func begin(_ call: Call) throws {
        try add(.itemStarted(item(call, status: .running, output: nil, durationMs: nil)))
    }

    mutating func finish(
        _ call: Call, status: ToolStatus = .ok, output: String = "ok", durationMs: Int64 = 200
    ) throws {
        try add(.itemCompleted(item(call, status: status, output: output, durationMs: durationMs)))
    }

    /// A call started and completed.
    mutating func run(_ call: Call, output: String = "ok") throws {
        try begin(call)
        try finish(call, output: output)
    }

    mutating func taskStarted(
        _ id: String, title: String, notify: Bool = true, item: String? = nil, inTurn: Bool = true
    ) throws {
        try add(
            .taskStarted(TaskStarted(taskID: id, title: title, command: "npm test", notify: notify, itemID: item)),
            inTurn: inTurn)
    }

    mutating func taskEnded(
        _ id: String, _ status: TaskEndStatus, exitCode: Int? = nil, by: TaskStoppedBy? = nil, durationMs: Int64
    ) throws {
        try add(
            .taskEnded(
                TaskEnded(taskID: id, status: status, exitCode: exitCode, stoppedBy: by, durationMs: durationMs)),
            inTurn: false)
    }

    func item(_ call: Call, status: ToolStatus, output: String?, durationMs: Int64?) -> Item {
        Item(
            id: call.id, title: call.title,
            detail: .toolCall(
                ToolCall(
                    tool: call.tool, channel: call.channel, input: call.input, status: status,
                    output: output.map { ToolOutput(full: $0) }, durationMs: durationMs, agentID: call.agent)))
    }
}

// MARK: - Threads and tasks

extension ThreadLogBuilder {
    static func thread(
        _ id: UUIDString = ThreadLogBuilder.threadID, title: String = "Fix flaky login test",
        state: ThreadState = .active, parent: UUIDString? = nil, activeAt: Date = ThreadLogBuilder.start
    ) -> NanodeThread {
        NanodeThread(
            id: id, title: title, model: "claude", state: state, rev: 1, lastSeq: 1, lastReadSeq: 1,
            lastActivityAt: Timestamp(activeAt), createdAt: Timestamp(Self.start), parentThreadID: parent)
    }

    /// A task as the machine reports it, started `startedAfter` seconds into the log.
    static func task(
        _ id: String, title: String = "Test suite", state: TaskState = .running, exitCode: Int? = nil,
        notify: Bool = true, startedAfter: TimeInterval = 0, ranFor: TimeInterval? = nil, bytes: Int64 = 0,
        item: String? = nil, end: TaskEnded? = nil
    ) -> BackgroundTask {
        let started = start.addingTimeInterval(startedAfter)
        let info = TaskInfo(
            taskID: id, title: title, command: "npm test", state: state, exitCode: exitCode, notify: notify,
            startedAt: Timestamp(started), endedAt: ranFor.map { Timestamp(started.addingTimeInterval($0)) },
            outputBytes: bytes)
        return BackgroundTask(info: info, itemID: item, end: end)
    }

    /// What the mapper is given for this log.
    func inputs(
        thread: NanodeThread? = ThreadLogBuilder.thread(), tasks: [BackgroundTask] = [],
        samples: [String: TaskSample] = [:], threads: [NanodeThread]? = nil, connection: ConnectionStatus = .live,
        streaming: [String: [DeltaKind: String]] = [:]
    ) -> ThreadInputs {
        ThreadInputs(
            threadID: Self.threadID.rawValue, thread: thread, timeline: timeline, streaming: streaming, pending: [],
            connection: connection, isLoadingOlder: false, hasOlder: false,
            tasks: tasks, taskSamples: samples, threads: threads ?? thread.map { [$0] } ?? [])
    }
}
