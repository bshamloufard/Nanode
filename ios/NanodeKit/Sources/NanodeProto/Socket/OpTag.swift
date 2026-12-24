// Reading and writing the `op` that tags every message of the socket.

private struct OpKey: CodingKey {
    var stringValue: String { "op" }
    var intValue: Int? { nil }
    init() {}
    init?(stringValue: String) { guard stringValue == "op" else { return nil } }
    init?(intValue: Int) { nil }
}

func decodeOp(_ decoder: any Decoder) throws -> String {
    try decoder.container(keyedBy: OpKey.self).decode(String.self, forKey: OpKey())
}

func unknownFields(_ decoder: any Decoder) throws -> [String: JSONValue] {
    var fields = try decoder.singleValueContainer().decode([String: JSONValue].self)
    fields.removeValue(forKey: "op")
    return fields
}

func encodeTagged(_ payload: some Encodable, op: String, to encoder: any Encoder) throws {
    var fields = try JSONValue(encoding: payload).objectValue ?? [:]
    fields["op"] = .string(op)
    var c = encoder.singleValueContainer()
    try c.encode(fields)
}

func encodeUnknown(_ fields: [String: JSONValue], op: String, to encoder: any Encoder) throws {
    var all = fields
    all["op"] = .string(op)
    var c = encoder.singleValueContainer()
    try c.encode(all)
}
