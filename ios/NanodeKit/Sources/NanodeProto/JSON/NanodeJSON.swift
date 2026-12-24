import Foundation

/// The encoder and decoder settings the protocol types are written for.
/// Every type spells out its own keys and dates, so default settings work
/// too; these only stop `/` from being escaped and sort keys for stable
/// output.
public enum NanodeJSON {
    public static func encoder() -> JSONEncoder {
        let e = JSONEncoder()
        e.outputFormatting = [.withoutEscapingSlashes, .sortedKeys]
        return e
    }

    public static func decoder() -> JSONDecoder {
        JSONDecoder()
    }

    /// Encode a value to JSON text.
    public static func encode(_ value: some Encodable) throws -> Data {
        try encoder().encode(value)
    }

    /// Decode a value from JSON text.
    public static func decode<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        try decoder().decode(type, from: data)
    }
}
