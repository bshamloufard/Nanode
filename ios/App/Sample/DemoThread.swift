import Foundation
import NanodeProto
import NanodeSync

/// A demo thread as the server would hold it: a log made of real events,
/// the text streaming into it, its tasks and its machine's state. The app's
/// own reducer and mapper draw it, so the demo shows what a real thread
/// shows. Written with the verbs below, as the agent and the world do
/// things; `clock` is when the next of them happens.
struct DemoThread {
    /// A name ("stripe"), which is also its `-demoScene`.
    let id: String
    var title: String
    var repo: RepoRef?
    var model = "claude-opus-5-5"
    var effort: String?
    var state = ThreadState.active
    var waitingForSlot = false
    var pausesAt: Date?
    var shutsDownAt: Date?
    /// What its machine has cost so far.
    var cents: Int64
    var unread = false
    var archived = false
    /// The name of the thread whose agent started it.
    var parent: String?
    var connection = ConnectionStatus.live

    private(set) var events: [Event] = []
    /// How many of its first events the phone has not loaded.
    var unloaded = 0
    var isLoadingOlder = false
    var streaming: [String: [DeltaKind: String]] = [:]
    var tasks: [BackgroundTask] = []
    var samples: [String: TaskSample] = [:]
    /// The files as it read them, and its edits of them.
    private var texts: [String: String] = [:]
    private var edits: [(path: String, change: TextChange)] = []
    /// The diffs read, by turn end.
    private var changes: [String: [RepoDiffState]] = [:]
    private(set) var thumbnails: [String: URL] = [:]

    private(set) var clock: Date
    private let createdAt: Date
    private var turn: (id: UUIDString, startedAt: Date)?
    private(set) var pendingApproval: UUIDString?
    /// The call that asked for it, which waits with it.
    private var asking: DemoCall?
    /// What was sent and not heard yet.
    private var waiting: [Int64] = []

    init(_ id: String, _ title: String, repo: String? = "northwind/api", ago seconds: TimeInterval, cents: Int64 = 20) {
        self.id = id
        self.title = title
        self.repo = repo.flatMap { name in
            let parts = name.split(separator: "/").map(String.init)
            return parts.count == 2 ? RepoRef(owner: parts[0], name: parts[1], baseBranch: "main") : nil
        }
        self.cents = cents
        clock = Date.now.addingTimeInterval(-seconds)
        createdAt = clock
    }

    var turnOpen: Bool { turn != nil }

    /// The whole text so far of each thing that is still going on.
    var words: [String: String] { streaming.compactMapValues { $0.values.first } }

    // MARK: Time

    mutating func pass(_ seconds: TimeInterval) { clock = clock.addingTimeInterval(seconds) }
    mutating func wind(ago seconds: TimeInterval) { clock = Date.now.addingTimeInterval(-seconds) }

    // MARK: What the thread is given

    /// A message, and the turn it starts.
    mutating func ask(_ text: String) {
        let seq = message(text)
        pass(1)
        startTurn(on: [seq])
    }

    @discardableResult
    mutating func message(_ text: String, mode: MessageMode = .queue) -> Int64 {
        let seq = add(
            .messageUser(MessageUser(clientMsgID: "\(id)-m\(events.count + 1)", text: text, mode: mode)), inTurn: false)
        waiting.append(seq)
        return seq
    }

    mutating func trigger(_ source: TriggerSource, _ summary: String, _ text: String, run url: String? = nil) {
        let seq = add(
            .triggerReceived(
                TriggerReceived(
                    triggerID: "\(id)-t\(events.count + 1)", source: source, text: text, summary: summary,
                    ref: url.map { ["run_url": .string($0)] } ?? [:])), inTurn: false)
        pass(1)
        startTurn(.trigger, on: [seq])
    }

    /// A turn starts with what was sent, or with the inputs given.
    mutating func startTurn(_ trigger: TurnTrigger = .user, on inputs: [Int64]? = nil) {
        let inputs = inputs ?? waiting
        turn = (.random(), clock)
        waiting.removeAll { inputs.contains($0) }
        add(.turnStarted(TurnStarted(trigger: trigger, inputSeqs: inputs)))
    }

    /// The agent takes what was sent into the turn it is in.
    mutating func hear() {
        for seq in waiting { add(.inputConsumed(InputConsumed(inputSeq: seq))) }
        waiting = []
    }

    // MARK: What the agent does

    mutating func think(_ text: String, _ seconds: TimeInterval = 3) {
        let item = open(.reasoning(text: ""))
        pass(seconds)
        close(item, .reasoning(text: text))
    }

    mutating func say(_ text: String) {
        let item = open(.agentMessage(text: ""))
        pass(2)
        close(item, .agentMessage(text: text))
    }

    /// An item that has begun: a thought or a message being written.
    mutating func open(_ detail: ItemDetail) -> String {
        let item = "\(id)-i\(events.count + 1)"
        add(.itemStarted(Item(id: item, title: "", detail: detail)))
        return item
    }

    mutating func close(_ item: String, _ detail: ItemDetail) {
        streaming[item] = nil
        add(.itemCompleted(Item(id: item, title: "", detail: detail)))
    }

    /// Calls made one after another.
    mutating func run(_ calls: DemoCall...) {
        for call in calls {
            begin(call)
            pass(call.seconds)
            finish(call)
            pass(0.6)
        }
    }

    mutating func begin(_ call: DemoCall) {
        add(.itemStarted(item(call, .running)))
    }

    mutating func finish(_ call: DemoCall) {
        streaming[call.id] = nil
        add(.itemCompleted(item(call, call.status)))
        guard call.status == .ok, let path = call.file else { return }
        switch call.tool {
        case "Read": texts[path] = StepEvidence.withoutNumbers(call.output).text
        case "Write": edits.append((path, TextChange(old: "", new: call.input["content"]?.stringValue ?? "")))
        case "Edit":
            edits.append(
                (
                    path,
                    TextChange(
                        old: call.input["old_string"]?.stringValue ?? "",
                        new: call.input["new_string"]?.stringValue ?? "")
                ))
        default: break
        }
    }

    /// The call as the log has it: its files are in the thread's repository
    /// on the machine, its command in the agent's terminal.
    private func item(_ call: DemoCall, _ status: ToolStatus) -> Item {
        let over = status != .running
        var input = call.input
        if let file = call.file { input["file_path"] = .string("/workspace/\(repoName)/\(file)") }
        return Item(
            id: call.id, title: call.title,
            detail: .toolCall(
                ToolCall(
                    tool: call.tool, channel: call.channel, input: .object(input), status: status,
                    output: over ? ToolOutput(full: call.output) : nil, exitCode: over ? call.exit : nil,
                    terminalID: call.channel == .shell ? "agent" : nil,
                    durationMs: over ? Int64(call.seconds * 1000) : nil,
                    agentID: call.agent)))
    }

    mutating func compact(from before: Int64, to after: Int64) {
        add(.contextCompacted(ContextCompacted(tokensBefore: before, tokensAfter: after, summaryChars: 6_200)))
    }

    mutating func approval(
        _ name: String, _ kind: NanodeProto.ApprovalKind = .other, _ summary: String, _ details: [String: JSONValue]
    ) {
        let approval = UUIDString(demo: name)
        let call = DemoCall.nanode("request_approval", ["kind": .string(kind.rawValue), "summary": .string(summary)])
        pendingApproval = approval
        asking = call
        begin(call)
        add(
            .approvalRequested(
                ApprovalRequested(
                    approvalID: approval, kind: kind, summary: summary, details: details, itemID: call.id)))
    }

    mutating func resolve(_ decision: ApprovalDecision, by: ResolvedBy = .user) {
        guard let approval = pendingApproval else { return }
        pendingApproval = nil
        add(.approvalResolved(ApprovalResolved(approvalID: approval, decision: decision, by: by)))
        if let asking { finish(asking) }
        asking = nil
    }

    mutating func pushed(_ branch: String, from old: String? = nil, to new: String) {
        func sha(_ short: String) -> String { short + String(repeating: "0", count: 40 - short.count) }
        add(
            .gitPushed(GitPushed(repo: repoName, ref: "refs/heads/\(branch)", oldSHA: sha(old ?? ""), newSHA: sha(new)))
        )
    }

    mutating func made(
        _ name: String, _ kind: NanodeProto.ArtifactKind, _ title: String, bytes: Int64? = nil, seconds: Int64? = nil,
        link: String? = nil, expired: Bool = false
    ) {
        let artifact = UUIDString(demo: name)
        thumbnails[artifact.rawValue] = SampleArtifacts.thumbnail(for: name)
        add(
            .artifactCreated(
                ArtifactCreated(
                    artifactID: artifact, kind: kind, title: title, bytes: bytes, durationMs: seconds.map { $0 * 1000 },
                    url: link, stored: link == nil,
                    expiresAt: expired ? Timestamp(Date.now.addingTimeInterval(-60)) : nil)))
    }

    /// A background task, from the call that started it or by itself.
    mutating func startTask(
        _ task: String, _ title: String, _ command: String, notify: Bool = true, byCall: Bool = true
    ) {
        var item: String?
        if byCall {
            let call = DemoCall.task(title, command)
            run(call)
            item = call.id
        }
        tasks.append(
            BackgroundTask(
                info: TaskInfo(
                    taskID: task, title: title, command: command, state: .running, notify: notify,
                    startedAt: Timestamp(clock), outputBytes: 4_096),
                itemID: item))
        add(.taskStarted(TaskStarted(taskID: task, title: title, command: command, notify: notify, itemID: item)))
    }

    mutating func endTask(
        _ task: String, _ status: TaskEndStatus, exit: Int? = nil, by: TaskStoppedBy? = nil, after ms: Int64? = nil
    ) {
        guard let i = tasks.firstIndex(where: { $0.id == task && $0.isRunning }) else { return }
        let ran = ms ?? Int64(clock.timeIntervalSince(tasks[i].info.startedAt.date) * 1000)
        let end = TaskEnded(taskID: task, status: status, exitCode: exit, stoppedBy: by, durationMs: ran)
        tasks[i].info.state = status.taskState
        tasks[i].info.exitCode = exit
        tasks[i].info.endedAt = Timestamp(clock)
        tasks[i].end = end
        samples[task] = nil
        add(.taskEnded(end), inTurn: false)
    }

    mutating func spawned(_ thread: String, _ title: String) {
        let call = DemoCall.thread(title)
        run(call)
        add(.threadSpawned(ThreadSpawned(threadID: UUIDString(demo: thread), title: title, itemID: call.id)))
    }

    // MARK: How a turn ends

    mutating func endTurn(
        _ status: TurnStatus = .completed, cents: Int64 = 0, error: ErrorInfo? = nil, by: AbortReason? = nil
    ) {
        guard let turn else { return }
        let dropped = waiting
        waiting = []
        streaming = [:]
        add(
            .turnCompleted(
                TurnCompleted(
                    status: status, error: error, abortedBy: by,
                    usage: cents > 0 ? TurnUsage(modelCostUSDMicros: cents * 10_000) : nil,
                    durationMs: Int64(clock.timeIntervalSince(turn.startedAt) * 1000))))
        self.turn = nil
        if !dropped.isEmpty {
            add(
                .inputCancelled(InputCancelled(inputSeqs: dropped, reason: by == .user ? .user : .turnClosed)),
                inTurn: false)
        }
    }

    /// The user's stop: what waited for an answer goes with the turn.
    mutating func stop() {
        resolve(.cancelled, by: .turnClosed)
        endTurn(.aborted, by: .user)
    }

    mutating func notice(_ level: NanodeProto.NoticeLevel, _ text: String) {
        add(.notice(Notice(level: level, code: "demo", message: text)))
    }

    /// The machine's state moves, and the log says so.
    mutating func machine(_ state: ThreadState, _ reason: ThreadStateReason = .idle) {
        self.state = state
        add(.threadState(ThreadStateChanged(state: state, reason: reason)), inTurn: false)
    }

    @discardableResult
    private mutating func add(_ body: EventBody, inTurn: Bool = true) -> Int64 {
        let seq = Int64(events.count) + 1
        guard
            let event = try? Event(
                threadID: serverID, seq: seq, ts: Timestamp(clock), turnID: inTurn ? turn?.id : nil, body: body)
        else { return seq }
        events.append(event)
        return seq
    }

    // MARK: Drawn

    private var serverID: UUIDString { UUIDString(demo: id) }
    /// What its edits have changed, as git shows it.
    var diff: String {
        var paths: [String] = [], hunks: [String: [String]] = [:]
        for (path, change) in edits {
            if hunks[path] == nil { paths.append(path) }
            let lines = LineDiff.lines([change]).map(\.text)
            let before = texts[path].flatMap { text in text.range(of: change.old).map { text[..<$0.lowerBound] } }
            let line = (before ?? "").count { $0 == "\n" } + 1
            let old = lines.count { !$0.hasPrefix("+") }, new = lines.count { !$0.hasPrefix("-") }
            hunks[path, default: []] += ["@@ -\(old == 0 ? 0 : line),\(old) +\(line),\(new) @@"] + lines
        }
        return paths.map { path in
            let lines = hunks[path, default: []]
            let isNew = lines.first?.hasPrefix("@@ -0,0 ") == true
            let before = isNew ? ["new file mode 100644", "--- /dev/null"] : ["--- a/\(path)"]
            return (["diff --git a/\(path) b/\(path)"] + before + ["+++ b/\(path)"] + lines).joined(separator: "\n")
        }.joined(separator: "\n")
    }
    var workspaceDiff: [RepoDiffState] {
        [DiffParser.repo(.init(path: repo?.name ?? "api", base: "8f3a2c1d9e0b", diff: diff))]
    }
    var repoName: String { repo.map { "\($0.owner)/\($0.name)" } ?? "northwind/api" }

    mutating func readChanges(after turnEndID: String) { changes[turnEndID] = workspaceDiff }

    /// Its row in the thread list, as the server sends it.
    var listed: NanodeThread {
        NanodeThread(
            id: serverID, title: title, repo: repo, model: model, effort: effort, state: state, harness: .claudeCode,
            rev: 1, lastSeq: unread ? 1 : 0, lastReadSeq: 0, lastActivityAt: Timestamp(clock),
            createdAt: Timestamp(createdAt),
            archived: archived, waitingForSlot: waitingForSlot, pausesAt: pausesAt.map(Timestamp.init),
            shutsDownAt: shutsDownAt.map(Timestamp.init), usage: Usage(sandboxCostUSDMicros: cents * 10_000),
            parentThreadID: parent.map(UUIDString.init(demo:)))
    }

    func screen(among threads: [NanodeThread], needsDecision: Set<String>, shutsDownAfterSecs: Int64?)
        -> ThreadScreenState
    {
        var screen = ThreadMapper.screen(
            ThreadInputs(
                threadID: id, thread: listed, timeline: ThreadTimeline(events: Array(events.dropFirst(unloaded))),
                streaming: streaming, pending: [], connection: connection, isLoadingOlder: isLoadingOlder,
                hasOlder: unloaded > 0, thumbnails: thumbnails, shutsDownAfterSecs: shutsDownAfterSecs,
                models: SampleData.models,
                tasks: tasks, taskSamples: samples, threads: threads, needsDecision: needsDecision))
        screen.entries = ThreadMapper.withChanges(
            screen.entries, read: changes, mayAsk: state == .active && !screen.turnOpen)
        return screen
    }
}

/// A tool call as the harness makes it: Claude Code's own tools, and
/// Nanode's.
struct DemoCall {
    var id = "c-\(UUID().uuidString.prefix(8))"
    var tool: String
    var channel: ToolChannel
    var input: [String: JSONValue] = [:]
    /// The file it is about, in the thread's repository.
    var file: String?
    var title = ""
    var output = ""
    var exit: Int?
    var seconds: TimeInterval = 0.4
    /// The subagent that made it.
    var agent: String?

    var status: ToolStatus { exit.map { $0 == 0 ? .ok : .error } ?? .ok }

    func by(_ agent: String) -> DemoCall {
        var call = self
        call.agent = agent
        return call
    }

    static func bash(
        _ command: String, _ note: String, _ output: String = "", exit: Int = 0, took seconds: TimeInterval = 1
    ) -> DemoCall {
        DemoCall(
            tool: "Bash", channel: .shell, input: ["command": .string(command), "description": .string(note)],
            title: note, output: output, exit: exit, seconds: seconds)
    }

    static func read(_ path: String, _ text: String = "") -> DemoCall {
        // Numbered, as the tool gives it.
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false).enumerated()
        return DemoCall(
            tool: "Read", channel: .files, file: path, title: path,
            output: lines.map { "\(String($0 + 1).leftPadded(to: 6))→\($1)" }.joined(separator: "\n"), seconds: 0.2)
    }

    static func grep(_ pattern: String, in path: String? = nil, _ output: String = "") -> DemoCall {
        var input: [String: JSONValue] = ["pattern": .string(pattern)]
        if let path { input["path"] = .string(path) }
        return DemoCall(tool: "Grep", channel: .files, input: input, title: pattern, output: output, seconds: 0.3)
    }

    static func edit(_ path: String, _ old: String, _ new: String) -> DemoCall {
        DemoCall(
            tool: "Edit", channel: .files, input: ["old_string": .string(old), "new_string": .string(new)],
            file: path, title: path, output: "The file has been updated.")
    }

    static func write(_ path: String, _ text: String) -> DemoCall {
        DemoCall(
            tool: "Write", channel: .files, input: ["content": .string(text)], file: path, title: path,
            output: "File created.")
    }

    static func browser(_ tool: String, _ input: [String: JSONValue] = [:], took seconds: TimeInterval = 0.8)
        -> DemoCall
    {
        DemoCall(tool: "browser_\(tool)", channel: .browser, input: input, title: tool, seconds: seconds)
    }

    static func nanode(
        _ tool: String, _ input: [String: JSONValue], _ output: String = "", took seconds: TimeInterval = 0.6
    ) -> DemoCall {
        DemoCall(tool: tool, channel: .nanode, input: input, title: tool, output: output, seconds: seconds)
    }

    static func fetch(_ url: String, _ output: String) -> DemoCall {
        DemoCall(
            tool: "WebFetch", channel: .other, input: ["url": .string(url), "prompt": "What changed?"], title: url,
            output: output, seconds: 2.4)
    }

    static func task(_ title: String, _ command: String) -> DemoCall {
        nanode("task_start", ["title": .string(title), "command": .string(command)], "Started.", took: 0.3)
    }

    static func thread(_ title: String) -> DemoCall {
        nanode("start_thread", ["title": .string(title), "prompt": .string(title)])
    }

    static func subagent(_ id: String, _ title: String, _ prompt: String, forked: Bool = false) -> DemoCall {
        var input: [String: JSONValue] = ["title": .string(title), "prompt": .string(prompt)]
        if forked { input["context"] = "fork" }
        return DemoCall(id: id, tool: "run_subagent", channel: .agent, input: input, title: title)
    }

    /// The same call, over: what it printed, how it ended and how long it took.
    func done(_ output: String, exit: Int? = nil, took seconds: TimeInterval? = nil) -> DemoCall {
        var call = self
        call.output = output
        call.exit = exit ?? call.exit
        call.seconds = seconds ?? call.seconds
        return call
    }
}

extension UUIDString {
    /// A demo's name as an id: its letters are the id's bytes.
    init(demo name: String) {
        var bytes = Array(name.utf8.prefix(16))
        bytes += Array(repeating: 0, count: 16 - bytes.count)
        self.init(bytes.withUnsafeBytes { UUID(uuid: $0.loadUnaligned(as: uuid_t.self)) })
    }

    /// The name an id was made from; anything else as it is.
    static func demoName(_ id: String) -> String {
        guard let uuid = UUID(uuidString: id) else { return id }
        let bytes = withUnsafeBytes(of: uuid.uuid) { Array($0.prefix { $0 != 0 }) }
        return String(bytes: bytes, encoding: .utf8) ?? id
    }
}

private extension String {
    func leftPadded(to width: Int) -> String {
        String(repeating: " ", count: max(0, width - count)) + self
    }
}
