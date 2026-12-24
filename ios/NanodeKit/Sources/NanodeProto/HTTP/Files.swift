import Foundation

// A thread's files and diff.

/// Query of `GET /v1/threads/{id}/files`.
public struct FilesQuery: Codable, Hashable, Sendable {
    /// The path to list or read; the workspace itself when omitted from the
    /// request.
    public var path: String

    public init(path: String) { self.path = path }

    public var queryItems: [URLQueryItem] { [URLQueryItem(name: "path", value: path)] }
}

/// `GET /v1/threads/{id}/files`: a directory listing or a file's contents,
/// told apart by the presence of `entries`.
public enum FilesResponse: Codable, Hashable, Sendable {
    case directory(DirectoryListing)
    case file(FileContents)

    enum Probe: String, CodingKey { case entries }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: Probe.self)
        if c.contains(.entries) {
            self = .directory(try DirectoryListing(from: decoder))
        } else {
            self = .file(try FileContents(from: decoder))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        switch self {
        case .directory(let d): try d.encode(to: encoder)
        case .file(let f): try f.encode(to: encoder)
        }
    }
}

/// A directory listing.
public struct DirectoryListing: Codable, Hashable, Sendable {
    /// Sorted by name; at most 2,000.
    public var entries: [DirEntry]
    /// Whether the directory holds more entries than were listed.
    public var truncated: Bool

    public init(entries: [DirEntry], truncated: Bool = false) {
        self.entries = entries
        self.truncated = truncated
    }

    enum CodingKeys: String, CodingKey { case entries, truncated }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        entries = try c.decode([DirEntry].self, forKey: .entries)
        truncated = try c.decodeIfPresent(Bool.self, forKey: .truncated) ?? false
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(entries, forKey: .entries)
        if truncated { try c.encode(true, forKey: .truncated) }
    }
}

/// What a directory entry is.
public struct FileKind: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let file: Self = "file"
    public static let directory: Self = "directory"
    public static let symlink: Self = "symlink"
    public static let other: Self = "other"

    public static let known: [Self] = [.file, .directory, .symlink, .other]
}

/// One entry of a directory.
public struct DirEntry: Codable, Hashable, Sendable {
    public var name: String
    public var kind: FileKind
    /// Omitted for a directory.
    public var bytes: Int64?

    public init(name: String, kind: FileKind, bytes: Int64? = nil) {
        self.name = name
        self.kind = kind
        self.bytes = bytes
    }
}

/// A file's contents.
public struct FileContents: Codable, Hashable, Sendable {
    public var path: String
    public var bytes: Int64
    /// Absent for a file that is not text.
    public var text: String?
    /// Whether `text` was cut.
    public var truncated: Bool

    public init(path: String, bytes: Int64, text: String? = nil, truncated: Bool = false) {
        self.path = path
        self.bytes = bytes
        self.text = text
        self.truncated = truncated
    }
}

/// `GET /v1/threads/{id}/diff`.
public struct DiffResponse: Codable, Hashable, Sendable {
    /// One per repository.
    public var repos: [RepoDiff]

    public init(repos: [RepoDiff]) { self.repos = repos }
}

/// One repository's diff against its base.
public struct RepoDiff: Codable, Hashable, Sendable {
    /// The repository's directory.
    public var path: String
    /// The base commit id (git's empty-tree id for a repository with no commit).
    public var base: String
    /// The unified diff.
    public var diff: String
    public var truncated: Bool

    public init(path: String, base: String, diff: String, truncated: Bool = false) {
        self.path = path
        self.base = base
        self.diff = diff
        self.truncated = truncated
    }
}
