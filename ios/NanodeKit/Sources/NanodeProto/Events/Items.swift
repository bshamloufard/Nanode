/// One visible step of a turn (events.md, Items).
public struct Item: Codable, Hashable, Sendable {
    /// Unique within the thread; an opaque id.
    public var id: String
    /// One line for the UI. A reader that does not know the kind shows this.
    public var title: String
    /// `kind` and the fields that go with it.
    public var detail: ItemDetail

    public init(id: String, title: String, detail: ItemDetail) {
        self.id = id
        self.title = title
        self.detail = detail
    }

    /// The item's `kind`.
    public var kind: String { detail.kind }

    enum CodingKeys: String, CodingKey, CaseIterable {
        case id, kind, title
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        title = try c.decode(String.self, forKey: .title)
        detail = try ItemDetail(kind: try c.decode(String.self, forKey: .kind), from: decoder)
    }

    public func encode(to encoder: any Encoder) throws {
        var object = try detail.fields()
        object["id"] = .string(id)
        object["kind"] = .string(kind)
        object["title"] = .string(title)
        var c = encoder.singleValueContainer()
        try c.encode(object)
    }
}

/// An item's `kind` and its extra fields. An unknown kind keeps its fields
/// and renders as a generic step under the item's `title`.
public enum ItemDetail: Hashable, Sendable {
    /// Text from the model. Title `Message`. Empty in `item.started`.
    case agentMessage(text: String)
    /// A summary of the model's thinking. Title `Thinking`.
    case reasoning(text: String)
    /// A tool call. Title chosen per tool.
    case toolCall(ToolCall)
    /// A kind this build does not know, with its fields as read (without
    /// `id`, `kind` and `title`).
    case unknown(kind: String, fields: [String: JSONValue])

    public static let knownKinds = ["agent_message", "reasoning", "tool_call"]

    public var kind: String {
        switch self {
        case .agentMessage: "agent_message"
        case .reasoning: "reasoning"
        case .toolCall: "tool_call"
        case .unknown(let kind, _): kind
        }
    }

    /// The final text of an item, per delta kind, as `item.completed` gives it.
    public var finalText: (kind: DeltaKind, text: String)? {
        switch self {
        case .agentMessage(let text): (.text, text)
        case .reasoning(let text): (.reasoning, text)
        case .toolCall(let call): call.output.map { (.toolOutput, $0.text) }
        case .unknown: nil
        }
    }

    /// The delta kind this item streams, when it streams one.
    public var deltaKind: DeltaKind? {
        switch self {
        case .agentMessage: .text
        case .reasoning: .reasoning
        case .toolCall: .toolOutput
        case .unknown: nil
        }
    }

    /// Read the fields that go with `kind` from the item they are part of.
    init(kind: String, from item: any Decoder) throws {
        switch kind {
        case "agent_message": self = .agentMessage(text: try TextFields(from: item).text)
        case "reasoning": self = .reasoning(text: try TextFields(from: item).text)
        case "tool_call": self = .toolCall(try ToolCall(from: item))
        default:
            var fields = try item.singleValueContainer().decode([String: JSONValue].self)
            for key in Item.CodingKeys.allCases { fields[key.rawValue] = nil }
            self = .unknown(kind: kind, fields: fields)
        }
    }

    func fields() throws -> [String: JSONValue] {
        switch self {
        case .agentMessage(let text), .reasoning(let text): ["text": .string(text)]
        case .toolCall(let call): try JSONValue(encoding: call).objectValue ?? [:]
        case .unknown(_, let fields): fields
        }
    }
}

struct TextFields: Codable {
    var text: String
}

/// The fields of a `tool_call` item.
public struct ToolCall: Codable, Hashable, Sendable {
    /// The tool's name.
    public var tool: String
    public var channel: ToolChannel
    /// Its input, as given to the tool.
    public var input: JSONValue
    /// `running` in `item.started`.
    public var status: ToolStatus
    /// Absent in `item.started`.
    public var output: ToolOutput?
    public var exitCode: Int?
    /// The terminal the command ran in.
    public var terminalID: String?
    /// How long it ran; on completion.
    public var durationMs: Int64?
    /// The subagent that made the call: the id of the `run_subagent` item
    /// (channel `agent`) that owns it. Nil for the main agent's own calls.
    public var agentID: String?

    public init(
        tool: String, channel: ToolChannel, input: JSONValue, status: ToolStatus, output: ToolOutput? = nil,
        exitCode: Int? = nil, terminalID: String? = nil, durationMs: Int64? = nil, agentID: String? = nil
    ) {
        self.tool = tool
        self.channel = channel
        self.input = input
        self.status = status
        self.output = output
        self.exitCode = exitCode
        self.terminalID = terminalID
        self.durationMs = durationMs
        self.agentID = agentID
    }

    enum CodingKeys: String, CodingKey {
        case tool, channel, input, status, output
        case exitCode = "exit_code"
        case terminalID = "terminal_id"
        case durationMs = "duration_ms"
        case agentID = "agent_id"
    }
}

/// A tool's output as an event carries it: at most 32 KiB, the first 8 KiB
/// joined directly to the last 24 KiB.
public struct ToolOutput: Codable, Hashable, Sendable {
    public var text: String
    /// Whether text was cut.
    public var truncated: Bool
    /// The real size of the whole output, in bytes.
    public var totalBytes: Int64

    public init(text: String, truncated: Bool, totalBytes: Int64) {
        self.text = text
        self.truncated = truncated
        self.totalBytes = totalBytes
    }

    /// The event form of a whole output.
    public init(full: String) {
        let (text, truncated) = WireText.truncateToolOutput(full)
        self.init(text: text, truncated: truncated, totalBytes: Int64(full.utf8.count))
    }

    enum CodingKeys: String, CodingKey {
        case text, truncated
        case totalBytes = "total_bytes"
    }
}
