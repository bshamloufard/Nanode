/// The typed view of an event's `type` and `data`, one case per type in
/// events.md.
public enum EventBody: Hashable, Sendable {
    /// A user message was accepted. An input.
    case messageUser(MessageUser)
    /// A webhook, schedule or recovery woke the thread. An input.
    case triggerReceived(TriggerReceived)
    case turnStarted(TurnStarted)
    case inputConsumed(InputConsumed)
    case inputCancelled(InputCancelled)
    case turnCompleted(TurnCompleted)
    /// The item as known at the start (`data.item`).
    case itemStarted(Item)
    /// The item in its final form (`data.item`).
    case itemCompleted(Item)
    case contextCompacted(ContextCompacted)
    case approvalRequested(ApprovalRequested)
    case gitPushed(GitPushed)
    case approvalResolved(ApprovalResolved)
    case artifactCreated(ArtifactCreated)
    case notice(Notice)
    case threadCreated(ThreadCreated)
    case threadState(ThreadStateChanged)
    case capsuleWritten(CapsuleWritten)
    case threadRestored(ThreadRestored)
    case terminalOpened(TerminalInfo)
    case terminalClosed(TerminalClosed)
    case desktopState(DesktopState)
    /// A background task started.
    case taskStarted(TaskStarted)
    /// A background task ended. A second one for the same task is ignored
    /// (events.md).
    case taskEnded(TaskEnded)
    /// The agent started another thread from this one.
    case threadSpawned(ThreadSpawned)
    /// A type this build does not know, with its data as read. Store it and
    /// render nothing.
    case unknown(type: String, data: JSONValue)
    /// A known type whose data could not be read (only from ``Event/body``).
    case invalid(type: String, data: JSONValue, reason: String)

    /// Every type this build knows, in the order events.rs lists them.
    public static let knownTypes: [String] = [
        "message.user", "trigger.received", "turn.started", "input.consumed", "input.cancelled",
        "turn.completed", "item.started", "item.completed", "context.compacted", "approval.requested",
        "git.pushed", "approval.resolved", "artifact.created", "notice", "thread.created", "thread.state",
        "capsule.written", "thread.restored", "terminal.opened", "terminal.closed", "desktop.state",
        "task.started", "task.ended", "thread.spawned",
    ]

    /// Whether an event type is an input (events.md, Conversation).
    public static func isInputType(_ type: String) -> Bool {
        type == "message.user" || type == "trigger.received"
    }

    /// The event's `type`.
    public var type: String {
        switch self {
        case .messageUser: "message.user"
        case .triggerReceived: "trigger.received"
        case .turnStarted: "turn.started"
        case .inputConsumed: "input.consumed"
        case .inputCancelled: "input.cancelled"
        case .turnCompleted: "turn.completed"
        case .itemStarted: "item.started"
        case .itemCompleted: "item.completed"
        case .contextCompacted: "context.compacted"
        case .approvalRequested: "approval.requested"
        case .gitPushed: "git.pushed"
        case .approvalResolved: "approval.resolved"
        case .artifactCreated: "artifact.created"
        case .notice: "notice"
        case .threadCreated: "thread.created"
        case .threadState: "thread.state"
        case .capsuleWritten: "capsule.written"
        case .threadRestored: "thread.restored"
        case .terminalOpened: "terminal.opened"
        case .terminalClosed: "terminal.closed"
        case .desktopState: "desktop.state"
        case .taskStarted: "task.started"
        case .taskEnded: "task.ended"
        case .threadSpawned: "thread.spawned"
        case .unknown(let type, _), .invalid(let type, _, _): type
        }
    }

    /// Build the typed value from a type and its data. A known type whose
    /// data does not match is an error; an unknown type is not.
    public static func parse(type: String, data: JSONValue) throws -> EventBody {
        try parse(type: type, data: data, from: data.isNull ? .emptyObject : data)
    }

    /// The same, never failing: data that does not match is
    /// ``invalid(type:data:reason:)``.
    static func read(type: String, data: JSONValue, from source: some EventDataSource) -> EventBody {
        do {
            return try parse(type: type, data: data, from: source)
        } catch {
            return .invalid(type: type, data: data, reason: String(describing: error))
        }
    }

    private static func parse(type: String, data: JSONValue, from source: some EventDataSource) throws -> EventBody {
        switch type {
        case "message.user": return .messageUser(try source.decode())
        case "trigger.received": return .triggerReceived(try source.decode())
        case "turn.started": return .turnStarted(try source.decode())
        case "input.consumed": return .inputConsumed(try source.decode())
        case "input.cancelled": return .inputCancelled(try source.decode())
        case "turn.completed": return .turnCompleted(try source.decode())
        case "item.started": return .itemStarted(try source.decode(as: ItemEnvelope.self).item)
        case "item.completed": return .itemCompleted(try source.decode(as: ItemEnvelope.self).item)
        case "context.compacted": return .contextCompacted(try source.decode())
        case "approval.requested": return .approvalRequested(try source.decode())
        case "git.pushed": return .gitPushed(try source.decode())
        case "approval.resolved": return .approvalResolved(try source.decode())
        case "artifact.created": return .artifactCreated(try source.decode())
        case "notice": return .notice(try source.decode())
        case "thread.created": return .threadCreated(try source.decode())
        case "thread.state": return .threadState(try source.decode())
        case "capsule.written": return .capsuleWritten(try source.decode())
        case "thread.restored": return .threadRestored(try source.decode())
        case "terminal.opened": return .terminalOpened(try source.decode())
        case "terminal.closed": return .terminalClosed(try source.decode())
        case "desktop.state": return .desktopState(try source.decode())
        case "task.started": return .taskStarted(try source.decode())
        case "task.ended": return .taskEnded(try source.decode())
        case "thread.spawned": return .threadSpawned(try source.decode())
        default: return .unknown(type: type, data: data)
        }
    }

    /// The type and data, for writing.
    public func parts() throws -> (type: String, data: JSONValue) {
        let data: JSONValue
        switch self {
        case .messageUser(let v): data = try JSONValue(encoding: v)
        case .triggerReceived(let v): data = try JSONValue(encoding: v)
        case .turnStarted(let v): data = try JSONValue(encoding: v)
        case .inputConsumed(let v): data = try JSONValue(encoding: v)
        case .inputCancelled(let v): data = try JSONValue(encoding: v)
        case .turnCompleted(let v): data = try JSONValue(encoding: v)
        case .itemStarted(let v), .itemCompleted(let v): data = try JSONValue(encoding: ItemEnvelope(item: v))
        case .contextCompacted(let v): data = try JSONValue(encoding: v)
        case .approvalRequested(let v): data = try JSONValue(encoding: v)
        case .gitPushed(let v): data = try JSONValue(encoding: v)
        case .approvalResolved(let v): data = try JSONValue(encoding: v)
        case .artifactCreated(let v): data = try JSONValue(encoding: v)
        case .notice(let v): data = try JSONValue(encoding: v)
        case .threadCreated(let v): data = try JSONValue(encoding: v)
        case .threadState(let v): data = try JSONValue(encoding: v)
        case .capsuleWritten(let v): data = try JSONValue(encoding: v)
        case .threadRestored(let v): data = try JSONValue(encoding: v)
        case .terminalOpened(let v): data = try JSONValue(encoding: v)
        case .terminalClosed(let v): data = try JSONValue(encoding: v)
        case .desktopState(let v): data = try JSONValue(encoding: v)
        case .taskStarted(let v): data = try JSONValue(encoding: v)
        case .taskEnded(let v): data = try JSONValue(encoding: v)
        case .threadSpawned(let v): data = try JSONValue(encoding: v)
        case .unknown(_, let raw), .invalid(_, let raw, _): data = raw
        }
        return (type, data)
    }
}

struct ItemEnvelope: Codable {
    var item: Item
}
