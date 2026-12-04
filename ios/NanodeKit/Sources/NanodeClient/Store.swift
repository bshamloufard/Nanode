import Foundation
import NanodeProto

/// A thread's row in the store.
public struct StoredThread: Sendable, Hashable {
    public var id: UUIDString
    /// The newest `Thread` seen (highest `rev`); `nil` when only a position
    /// is stored.
    public var thread: NanodeThread?
    /// The last `seq` stored (the top of the stored range).
    public var lastApplied: Int64?
    /// The lowest `seq` stored (the bottom of the range).
    public var lowSeq: Int64?
}

/// The on-device store: one SQLite file per server and user, under
/// Application Support, excluded from backup, protected "complete until
/// first user authentication".
///
/// Tables: `threads` (id, raw JSON, rev, last_applied, low_seq), `events`
/// (thread_id, seq, type, raw JSON), `outbox`, `account` (key, JSON).
///
/// - A thread's stored events are one contiguous range
///   `low_seq…last_applied`. ``apply(event:lastApplied:)`` writes an event
///   and the new `last_applied` in one transaction and refuses one that
///   would not continue the range; ``prepend(threadID:events:positionIfEmpty:)``
///   extends it downwards only when the page ends at `low_seq - 1`.
/// - Never stored: deltas and partial text, tokens, signed URLs, terminal
///   bytes, secret values.
///
/// Calls are synchronous and safe from any thread (one lock).
public final class Store: @unchecked Sendable {
    /// The database file (`nil` for a store in memory).
    public let url: URL?
    private let lock = NSLock()
    private var db: SQLiteDatabase?
    /// Tests: fail between writing an event and its position.
    var failAfterEventInsert = false
    /// Tests: fail after the first row of ``updateOutbox(_:)-([OutboxRow])``.
    var failAfterFirstOutboxUpdate = false

    /// Tests: run raw SQL.
    func execForTests(_ sql: String) throws {
        try locked { try $0.exec(sql) }
    }

    /// The default root: `Application Support/Nanode/stores`.
    public static func defaultRoot() throws -> URL {
        try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
            .appendingPathComponent("Nanode", isDirectory: true)
            .appendingPathComponent("stores", isDirectory: true)
    }

    /// The store of `userID` on the server of `config`, under `root`
    /// (default ``defaultRoot()``): `<root>/<cacheKey>/<user_id>.sqlite`.
    public static func open(config: ServerConfig, userID: UUIDString, root: URL? = nil) throws -> Store {
        let base = try root ?? defaultRoot()
        let dir = base.appendingPathComponent(config.cacheKey, isDirectory: true)
        try makeDirectory(base)
        try makeDirectory(dir)
        return try Store(url: dir.appendingPathComponent("\(userID.rawValue).sqlite"))
    }

    /// Delete the store file of `userID` on the server of `config` (for
    /// ``StoreError/unsupportedVersion(_:)``: wipe and resync).
    public static func removeStore(config: ServerConfig, userID: UUIDString, root: URL? = nil) throws {
        let base = try root ?? defaultRoot()
        let file = base.appendingPathComponent(config.cacheKey, isDirectory: true)
            .appendingPathComponent("\(userID.rawValue).sqlite")
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let path = file.path + suffix
            if FileManager.default.fileExists(atPath: path) { try FileManager.default.removeItem(atPath: path) }
        }
    }

    /// Remove every other server's and user's store under `root`: the cache
    /// is wiped when the server or the user changes.
    public static func removeOtherStores(keeping config: ServerConfig, userID: UUIDString, root: URL? = nil) throws {
        let base = try root ?? defaultRoot()
        let fm = FileManager.default
        guard let servers = try? fm.contentsOfDirectory(at: base, includingPropertiesForKeys: nil) else { return }
        for server in servers {
            guard server.lastPathComponent == config.cacheKey else {
                try? fm.removeItem(at: server)
                continue
            }
            let files = (try? fm.contentsOfDirectory(at: server, includingPropertiesForKeys: nil)) ?? []
            for file in files where !file.lastPathComponent.hasPrefix(userID.rawValue) {
                try? fm.removeItem(at: file)
            }
        }
    }

    private static func makeDirectory(_ dir: URL) throws {
        var attributes: [FileAttributeKey: Any] = [:]
        #if os(iOS)
            attributes[.protectionKey] = FileProtectionType.completeUntilFirstUserAuthentication
        #endif
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true, attributes: attributes)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        var mutable = dir
        try? mutable.setResourceValues(values)
    }

    /// A store in the file at `url` (made when missing).
    public init(url: URL) throws {
        self.url = url
        db = try SQLiteDatabase(path: url.path)
        try migrate()
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        var mutable = url
        try? mutable.setResourceValues(values)
    }

    /// A store in memory, for tests and previews.
    public init() throws {
        url = nil
        db = try SQLiteDatabase(path: ":memory:")
        try migrate()
    }

    /// The schema version this build writes (`PRAGMA user_version`).
    public static let schemaVersion: Int64 = 1

    private func migrate() throws {
        try locked { db in
            if url != nil { try db.exec("PRAGMA journal_mode=WAL") }
            var version: Int64 = 0
            try db.query("PRAGMA user_version") { version = $0.int(0) ?? 0 }
            switch version {
            case 0, 1:
                // 0: a new file. 1: this schema (the statements below are
                // idempotent). A later version adds its steps here.
                break
            default:
                // Written by a newer build: the app wipes it and resyncs.
                throw StoreError.unsupportedVersion(version)
            }
            try db.exec(
                """
                CREATE TABLE IF NOT EXISTS threads (
                    id TEXT PRIMARY KEY,
                    json TEXT,
                    rev INTEGER NOT NULL DEFAULT -1,
                    last_applied INTEGER,
                    low_seq INTEGER
                );
                CREATE TABLE IF NOT EXISTS events (
                    thread_id TEXT NOT NULL,
                    seq INTEGER NOT NULL,
                    type TEXT NOT NULL,
                    json TEXT NOT NULL,
                    PRIMARY KEY (thread_id, seq)
                ) WITHOUT ROWID;
                CREATE TABLE IF NOT EXISTS outbox (
                    ord INTEGER PRIMARY KEY AUTOINCREMENT,
                    client_msg_id TEXT NOT NULL UNIQUE,
                    thread_id TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    body TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    state TEXT NOT NULL DEFAULT 'pending',
                    error_code TEXT,
                    error_message TEXT
                );
                CREATE TABLE IF NOT EXISTS account (
                    key TEXT PRIMARY KEY,
                    json TEXT NOT NULL
                );
                PRAGMA user_version = 1;
                """)
        }
    }

    private func locked<T>(_ body: (SQLiteDatabase) throws -> T) throws -> T {
        lock.lock()
        defer { lock.unlock() }
        guard let db else { throw StoreError.closed }
        return try body(db)
    }

    private static func json(_ value: some Encodable) throws -> String {
        String(decoding: try NanodeJSON.encode(value), as: UTF8.self)
    }

    private static func decode<T: Decodable>(_ type: T.Type, _ text: String?) throws -> T {
        guard let text else { throw StoreError.corrupt("\(T.self) is NULL") }
        do {
            return try NanodeJSON.decode(T.self, from: Data(text.utf8))
        } catch {
            throw StoreError.corrupt("\(T.self)")
        }
    }

    // MARK: - Threads

    /// Every thread with a `Thread` stored.
    public func threads() throws -> [StoredThread] {
        try locked { db in
            var out: [StoredThread] = []
            try db.query("SELECT id, json, last_applied, low_seq FROM threads WHERE json IS NOT NULL") { row in
                guard let id = row.text(0).flatMap(UUIDString.init) else { return }
                let thread = try? Self.decode(NanodeThread.self, row.text(1))
                out.append(StoredThread(id: id, thread: thread, lastApplied: row.int(2), lowSeq: row.int(3)))
            }
            return out
        }
    }

    /// One thread's row, also when only its position is stored.
    public func thread(_ id: UUIDString) throws -> StoredThread? {
        try locked { db in
            var out: StoredThread?
            try db.query("SELECT json, last_applied, low_seq FROM threads WHERE id = ?", [.text(id.rawValue)]) { row in
                let thread = row.text(0).flatMap { try? Self.decode(NanodeThread.self, $0) }
                out = StoredThread(id: id, thread: thread, lastApplied: row.int(1), lowSeq: row.int(2))
            }
            return out
        }
    }

    /// Keep `thread` when its `rev` is higher than the one stored. `raw` is
    /// its JSON as received (unknown fields survive); when `nil` it is
    /// encoded from `thread`. Returns whether it was kept.
    @discardableResult
    public func upsertThread(_ thread: NanodeThread, raw: Data? = nil) throws -> Bool {
        let text = try raw.map { String(decoding: $0, as: UTF8.self) } ?? Self.json(thread)
        return try locked { db in
            try db.run(
                """
                INSERT INTO threads (id, json, rev) VALUES (?, ?, ?)
                ON CONFLICT(id) DO UPDATE SET json = excluded.json, rev = excluded.rev
                WHERE excluded.rev > threads.rev OR threads.json IS NULL
                """, [.text(thread.id.rawValue), .text(text), .int(thread.rev)]) > 0
        }
    }

    /// Remove a thread: its row, its events and (unless `keepOutbox`) its
    /// outbox rows.
    public func deleteThread(_ id: UUIDString, keepOutbox: Bool = false) throws {
        try locked { db in
            try db.transaction {
                try db.run("DELETE FROM events WHERE thread_id = ?", [.text(id.rawValue)])
                try db.run("DELETE FROM threads WHERE id = ?", [.text(id.rawValue)])
                if !keepOutbox { try db.run("DELETE FROM outbox WHERE thread_id = ?", [.text(id.rawValue)]) }
            }
        }
    }

    // MARK: - Events

    private func position(_ db: SQLiteDatabase, _ id: UUIDString) throws -> (last: Int64?, low: Int64?) {
        var out: (Int64?, Int64?) = (nil, nil)
        try db.query("SELECT last_applied, low_seq FROM threads WHERE id = ?", [.text(id.rawValue)]) { row in
            out = (row.int(0), row.int(1))
        }
        return out
    }

    private func insert(_ db: SQLiteDatabase, _ event: Event, orIgnore: Bool = false) throws {
        try db.run(
            "INSERT \(orIgnore ? "OR IGNORE " : "")INTO events (thread_id, seq, type, json) VALUES (?, ?, ?, ?)",
            [.text(event.threadID.rawValue), .int(event.seq), .text(event.type), .text(try Self.json(event))])
    }

    /// Store an applied event and the thread's new `last_applied` (which is
    /// `event.seq`; given to say so) in one transaction. Refused unless it
    /// continues the stored range (any `seq` starts an empty one).
    public func apply(event: Event, lastApplied: Int64) throws {
        guard lastApplied == event.seq else {
            throw StoreError.notContiguous(threadID: event.threadID.rawValue, expected: lastApplied, got: event.seq)
        }
        try apply(events: [event], threadID: event.threadID)
    }

    /// Store applied events, in order, and the new `last_applied`, in one
    /// transaction (all or none).
    public func apply(events: [Event], threadID: UUIDString) throws {
        guard !events.isEmpty else { return }
        try locked { db in
            try db.transaction {
                try db.run("INSERT OR IGNORE INTO threads (id) VALUES (?)", [.text(threadID.rawValue)])
                var (last, low) = try position(db, threadID)
                for event in events {
                    guard event.threadID == threadID else {
                        throw StoreError.corrupt("an event of another thread")
                    }
                    if let last, event.seq != last + 1 {
                        throw StoreError.notContiguous(threadID: threadID.rawValue, expected: last + 1, got: event.seq)
                    }
                    try insert(db, event)
                    if failAfterEventInsert { throw StoreError.injected }
                    last = event.seq
                    if low == nil { low = event.seq }
                }
                try db.run(
                    "UPDATE threads SET last_applied = ?, low_seq = ? WHERE id = ?",
                    [last.map { .int($0) } ?? .null, low.map { .int($0) } ?? .null, .text(threadID.rawValue)])
            }
        }
    }

    /// Older events, ascending, that end right below the stored range (or,
    /// when the thread holds nothing, at `positionIfEmpty`, which then
    /// becomes `last_applied`). Only the contiguous run ending there is
    /// kept. Returns whether anything was stored.
    @discardableResult
    public func prepend(threadID: UUIDString, events: [Event], positionIfEmpty: Int64? = nil) throws -> Bool {
        let sorted = events.filter { $0.threadID == threadID }.sorted { $0.seq < $1.seq }
        guard let top = sorted.last else { return false }
        var run: [Event] = [top]
        for event in sorted.dropLast().reversed() {
            guard event.seq == run[0].seq - 1 else { break }
            run.insert(event, at: 0)
        }
        return try locked { db in
            try db.transaction {
                try db.run("INSERT OR IGNORE INTO threads (id) VALUES (?)", [.text(threadID.rawValue)])
                let (last, low) = try position(db, threadID)
                if let low {
                    guard top.seq == low - 1 else { return false }
                } else {
                    guard last == nil, let position = positionIfEmpty, top.seq == position else { return false }
                }
                for event in run { try insert(db, event, orIgnore: true) }
                try db.run(
                    "UPDATE threads SET low_seq = ?, last_applied = COALESCE(last_applied, ?) WHERE id = ?",
                    [.int(run[0].seq), .int(top.seq), .text(threadID.rawValue)])
                return true
            }
        }
    }

    /// The newest `limit` stored events below `before` (all when `nil`), in
    /// ascending order.
    public func events(_ threadID: UUIDString, before: Int64? = nil, limit: Int = 400) throws -> [Event] {
        try locked { db in
            var out: [Event] = []
            try db.query(
                "SELECT json FROM events WHERE thread_id = ? AND seq < ? ORDER BY seq DESC LIMIT ?",
                [.text(threadID.rawValue), .int(before ?? Int64.max), .int(Int64(limit))]
            ) { row in
                out.append(try Self.decode(Event.self, row.text(0)))
            }
            return out.reversed()
        }
    }

    /// Every stored event of a thread, ascending (for ``SyncEngine/verify(_:)``).
    public func allEvents(_ threadID: UUIDString) throws -> [Event] {
        try locked { db in
            var out: [Event] = []
            try db.query("SELECT json FROM events WHERE thread_id = ? ORDER BY seq", [.text(threadID.rawValue)]) {
                out.append(try Self.decode(Event.self, $0.text(0)))
            }
            return out
        }
    }

    /// The ids of the items whose `item.completed` is stored.
    public func completedItemIDs(_ threadID: UUIDString) throws -> Set<String> {
        try locked { db in
            var out: Set<String> = []
            try db.query(
                "SELECT json_extract(json, '$.data.item.id') FROM events WHERE thread_id = ? AND type = 'item.completed'",
                [.text(threadID.rawValue)]
            ) { row in
                if let id = row.text(0) { out.insert(id) }
            }
            return out
        }
    }

    /// Drop a thread's stored events (a gap too large to fetch): its range
    /// starts again with the next event stored.
    public func dropEvents(_ threadID: UUIDString) throws {
        try locked { db in
            try db.transaction {
                try db.run("DELETE FROM events WHERE thread_id = ?", [.text(threadID.rawValue)])
                try db.run(
                    "UPDATE threads SET last_applied = NULL, low_seq = NULL WHERE id = ?", [.text(threadID.rawValue)])
            }
        }
    }

    // MARK: - Outbox

    private static func encodeKind(_ kind: OutboxRow.Kind) throws -> (String, String) {
        switch kind {
        case .message(let m): ("message", try json(m))
        case .createThread(let c): ("create_thread", try json(c))
        }
    }

    /// Add a row at the end of the outbox.
    public func insertOutbox(_ row: OutboxRow) throws {
        let (kind, body) = try Self.encodeKind(row.kind)
        try locked { db in
            _ = try db.run(
                """
                INSERT INTO outbox (client_msg_id, thread_id, kind, body, created_at, state, error_code, error_message)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                """,
                [.text(row.clientMsgID), .text(row.threadID.rawValue), .text(kind), .text(body),
                 .int(row.createdAt.millisecondsSince1970)] + Self.stateValues(row.state))
        }
    }

    private static func stateValues(_ state: OutboxRow.State) -> [SQLiteDatabase.Value] {
        switch state {
        case .pending, .sending: [.text("pending"), .null, .null]
        case .failed(let code, let message): [.text("failed"), .text(code.rawValue), .text(message)]
        }
    }

    /// Replace a row's thread, body and state, keeping its place.
    public func updateOutbox(_ row: OutboxRow) throws {
        let (kind, body) = try Self.encodeKind(row.kind)
        try locked { db in
            _ = try db.run(
                """
                UPDATE outbox SET thread_id = ?, kind = ?, body = ?, state = ?, error_code = ?, error_message = ?
                WHERE client_msg_id = ?
                """,
                [.text(row.threadID.rawValue), .text(kind), .text(body)] + Self.stateValues(row.state)
                    + [.text(row.clientMsgID)])
        }
    }

    /// Replace several rows in one transaction (all or none).
    public func updateOutbox(_ rows: [OutboxRow]) throws {
        let encoded = try rows.map { row in (row, try Self.encodeKind(row.kind)) }
        try locked { db in
            try db.transaction {
                for (i, (row, (kind, body))) in encoded.enumerated() {
                    if i > 0 && failAfterFirstOutboxUpdate { throw StoreError.injected }
                    _ = try db.run(
                        """
                        UPDATE outbox SET thread_id = ?, kind = ?, body = ?, state = ?, error_code = ?, error_message = ?
                        WHERE client_msg_id = ?
                        """,
                        [.text(row.threadID.rawValue), .text(kind), .text(body)] + Self.stateValues(row.state)
                            + [.text(row.clientMsgID)])
                }
            }
        }
    }

    /// Remove a row (acknowledged, or discarded).
    public func deleteOutbox(_ clientMsgID: String) throws {
        try locked { db in _ = try db.run("DELETE FROM outbox WHERE client_msg_id = ?", [.text(clientMsgID)]) }
    }

    /// Every row, in the order written. A row that does not parse is left
    /// out (see ``outboxRowsReporting()``).
    public func outboxRows() throws -> [OutboxRow] {
        try outboxRowsReporting().rows
    }

    /// Every row that parses, in the order written, and the ids of those
    /// that do not (kept in the table, never sent).
    public func outboxRowsReporting() throws -> (rows: [OutboxRow], skipped: [String]) {
        try locked { db in
            var out: [OutboxRow] = []
            var skipped: [String] = []
            try db.query(
                """
                SELECT client_msg_id, thread_id, kind, body, created_at, state, error_code, error_message
                FROM outbox ORDER BY ord
                """
            ) { row in
                let id = row.text(0) ?? ""
                guard let thread = row.text(1).flatMap(UUIDString.init) else {
                    skipped.append(id)
                    return
                }
                let kind: OutboxRow.Kind
                switch row.text(2) {
                case "message":
                    guard let m = try? Self.decode(NewMessage.self, row.text(3)) else {
                        skipped.append(id)
                        return
                    }
                    kind = .message(m)
                case "create_thread":
                    guard let c = try? Self.decode(CreateThreadRequest.self, row.text(3)) else {
                        skipped.append(id)
                        return
                    }
                    kind = .createThread(c)
                default:
                    skipped.append(id)
                    return
                }
                let state: OutboxRow.State =
                    row.text(5) == "failed"
                    ? .failed(code: ErrorCode(rawValue: row.text(6) ?? "unknown"), message: row.text(7) ?? "")
                    : .pending
                out.append(
                    OutboxRow(
                        clientMsgID: id, threadID: thread, kind: kind,
                        createdAt: Timestamp(millisecondsSince1970: row.int(4) ?? 0), state: state))
            }
            return (out, skipped)
        }
    }

    // MARK: - Account

    /// A cached account value (`me`, `models`, `github_repos`, `usage`).
    public func account<T: Decodable>(_ key: String, as type: T.Type = T.self) throws -> T? {
        try locked { db in
            var text: String?
            try db.query("SELECT json FROM account WHERE key = ?", [.text(key)]) { text = $0.text(0) }
            return try text.map { try Self.decode(T.self, $0) }
        }
    }

    public func setAccount(_ key: String, _ value: some Encodable) throws {
        let text = try Self.json(value)
        try locked { db in
            _ = try db.run(
                "INSERT INTO account (key, json) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET json = excluded.json",
                [.text(key), .text(text)])
        }
    }

    // MARK: - Wipe

    /// Close the store and delete its file (sign-out, account deleted).
    /// Every later call throws ``StoreError/closed``.
    public func wipe() throws {
        lock.lock()
        defer { lock.unlock() }
        if let db {
            try? db.exec("DELETE FROM events; DELETE FROM threads; DELETE FROM outbox; DELETE FROM account;")
            db.close()
        }
        db = nil
        guard let url else { return }
        let fm = FileManager.default
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let file = URL(fileURLWithPath: url.path + suffix)
            if fm.fileExists(atPath: file.path) { try fm.removeItem(at: file) }
        }
    }

    /// Whether ``wipe()`` was called.
    public var isClosed: Bool {
        lock.lock()
        defer { lock.unlock() }
        return db == nil
    }
}
