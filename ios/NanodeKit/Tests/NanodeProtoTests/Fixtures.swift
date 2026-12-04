import Foundation
import Testing

@testable import NanodeProto

/// The fixtures of crates/nanode-proto, read where they are.
enum Fixtures {
    static let root: URL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()
        .appendingPathComponent("../../../../crates/nanode-proto/fixtures")
        .standardizedFileURL

    /// Every `.json` file under `client/` and `events/`, as (path relative
    /// to the fixtures directory, bytes), sorted by path.
    static func all() throws -> [(path: String, data: Data)] {
        var out: [(String, Data)] = []
        for area in ["client", "events"] {
            let dir = root.appendingPathComponent(area)
            guard let walker = FileManager.default.enumerator(at: dir, includingPropertiesForKeys: nil) else {
                throw FixtureError("cannot read \(dir.path)")
            }
            for case let url as URL in walker where url.pathExtension == "json" {
                let rel = String(url.standardizedFileURL.path.dropFirst(root.path.count + 1))
                out.append((rel, try Data(contentsOf: url)))
            }
        }
        return out.sorted { $0.0 < $1.0 }
    }

    /// One fixture by its path relative to the fixtures directory.
    static func data(_ path: String) throws -> Data {
        try Data(contentsOf: root.appendingPathComponent(path))
    }

    static func json(_ path: String) throws -> JSONValue {
        try JSONValue(data: data(path))
    }

    static func decode<T: Decodable>(_ type: T.Type, _ path: String) throws -> T {
        try NanodeJSON.decode(T.self, from: data(path))
    }
}

struct FixtureError: Error, CustomStringConvertible {
    var description: String
    init(_ description: String) { self.description = description }
}

/// Read `data` as `T`, write it back, and require the same JSON (key order
/// aside), as fixtures.rs's `roundtrip` does.
@discardableResult
func roundtrip<T: Codable>(_ type: T.Type, _ data: Data) throws -> T {
    let value = try NanodeJSON.decode(T.self, from: data)
    let back = try JSONValue(encoding: value)
    let original = try JSONValue(data: data)
    guard back == original else {
        throw FixtureError(
            "written back differently:\n  fixture: \(String(decoding: try original.jsonData(), as: UTF8.self))\n"
                + "  written: \(String(decoding: try back.jsonData(), as: UTF8.self))")
    }
    return value
}

/// Encode `value` and require the JSON of the fixture at `path`.
func expectEncodes(_ value: some Encodable, as path: String, sourceLocation: SourceLocation = #_sourceLocation)
    throws
{
    let written = try JSONValue(encoding: value)
    let fixture = try Fixtures.json(path)
    #expect(written == fixture, "\(path)", sourceLocation: sourceLocation)
}
