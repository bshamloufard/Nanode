// Deltas and the snapshot of open items: sent, never stored.

/// An ephemeral delta (events.md, Ephemeral deltas; the `delta` op). Never
/// stored.
public struct Delta: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    /// The item it extends.
    public var itemID: String
    public var kind: DeltaKind
    /// Unicode scalars of this item and kind before `text`.
    public var offset: Int64
    public var text: String

    public init(threadID: UUIDString, itemID: String, kind: DeltaKind, offset: Int64, text: String) {
        self.threadID = threadID
        self.itemID = itemID
        self.kind = kind
        self.offset = offset
        self.text = text
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case itemID = "item_id"
        case kind, offset, text
    }
}

/// The snapshot of one open item in `caught_up`.
public struct OpenItem: Codable, Hashable, Sendable {
    public var itemID: String
    /// The delta kind.
    public var kind: DeltaKind
    /// The text held (the tail of it when long).
    public var text: String
    /// Unicode scalars before `text`; 0 unless the window cut the start off.
    public var textOffset: Int64

    public init(itemID: String, kind: DeltaKind, text: String, textOffset: Int64 = 0) {
        self.itemID = itemID
        self.kind = kind
        self.text = text
        self.textOffset = textOffset
    }

    enum CodingKeys: String, CodingKey {
        case itemID = "item_id"
        case kind, text
        case textOffset = "text_offset"
    }
}
