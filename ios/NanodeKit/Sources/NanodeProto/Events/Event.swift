// The durable event envelope (docs/contracts/events.md; nanode-proto's
// events.rs). The other files of this folder hold what is in it.

/// A durable event as it is stored and forwarded (events.md, Envelope).
///
/// `data` is kept verbatim as JSON, so an event of a type this build does
/// not know, or whose data this build cannot read, is still stored and
/// applied (it advances the log). ``body`` is the typed view, read once with
/// the event: the log, the timeline and the screen all use it. Two events are
/// equal when what was received is.
public struct Event: Codable, Hashable, Sendable {
    /// The thread the event belongs to.
    public var threadID: UUIDString
    /// Position in the thread's log, from 1, with no gaps.
    public var seq: Int64
    /// When the event happened at its origin. Not used for ordering.
    public var ts: Timestamp
    /// Dotted type name, such as `item.completed`.
    public var type: String { didSet { body = .read(type: type, data: data, from: data) } }
    /// The agent turn the event belongs to.
    public var turnID: UUIDString?
    /// Type-specific object, as received. Always present; `null` or absent
    /// reads as `{}`.
    public var data: JSONValue { didSet { body = .read(type: type, data: data, from: data) } }
    /// The typed view of `type` and `data`. An unknown type is
    /// ``EventBody/unknown(type:data:)``; a known type whose data cannot be
    /// read is ``EventBody/invalid(type:data:reason:)``.
    public private(set) var body: EventBody

    public init(
        threadID: UUIDString, seq: Int64, ts: Timestamp, type: String, turnID: UUIDString? = nil,
        data: JSONValue = .emptyObject
    ) {
        self.threadID = threadID
        self.seq = seq
        self.ts = ts
        self.type = type
        self.turnID = turnID
        self.data = data.isNull ? .emptyObject : data
        body = .read(type: type, data: self.data, from: self.data)
    }

    /// An event built from its typed body.
    public init(threadID: UUIDString, seq: Int64, ts: Timestamp, turnID: UUIDString? = nil, body: EventBody) throws {
        let (type, data) = try body.parts()
        self.init(threadID: threadID, seq: seq, ts: ts, type: type, turnID: turnID, data: data)
    }

    /// The typed view; throws when a known type's data cannot be read.
    public func parse() throws -> EventBody {
        try EventBody.parse(type: type, data: data)
    }

    /// Whether this is one of the two input types (`message.user`, `trigger.received`).
    public var isInput: Bool { EventBody.isInputType(type) }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case seq, ts, type
        case turnID = "turn_id"
        case data
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        threadID = try c.decode(UUIDString.self, forKey: .threadID)
        seq = try c.decode(Int64.self, forKey: .seq)
        ts = try c.decode(Timestamp.self, forKey: .ts)
        type = try c.decode(String.self, forKey: .type)
        turnID = try c.decodeIfPresent(UUIDString.self, forKey: .turnID)
        if let received = try c.decodeIfPresent(JSONValue.self, forKey: .data) {
            data = received
            body = .read(type: type, data: data, from: ReceivedEventData(event: c))
        } else {
            data = .emptyObject
            body = .read(type: type, data: data, from: data)
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(threadID, forKey: .threadID)
        try c.encode(seq, forKey: .seq)
        try c.encode(ts, forKey: .ts)
        try c.encode(type, forKey: .type)
        try c.encodeIfPresent(turnID, forKey: .turnID)
        try c.encode(data, forKey: .data)
    }

    public static func == (a: Event, b: Event) -> Bool {
        a.seq == b.seq && a.threadID == b.threadID && a.ts == b.ts && a.type == b.type && a.turnID == b.turnID
            && a.data == b.data
    }

    public func hash(into hasher: inout Hasher) {
        hasher.combine(threadID)
        hasher.combine(seq)
        hasher.combine(ts)
        hasher.combine(type)
        hasher.combine(turnID)
        hasher.combine(data)
    }
}

/// What an event's typed body is read from.
protocol EventDataSource {
    func decode<T: Decodable>(as type: T.Type) throws -> T
}

extension EventDataSource {
    func decode<T: Decodable>() throws -> T { try decode(as: T.self) }
}

/// The data as a value.
extension JSONValue: EventDataSource {}

/// The data in the JSON being decoded: read from there, it is not written
/// out and parsed a second time.
private struct ReceivedEventData: EventDataSource {
    let event: KeyedDecodingContainer<Event.CodingKeys>

    func decode<T: Decodable>(as type: T.Type) throws -> T { try event.decode(type, forKey: .data) }
}
