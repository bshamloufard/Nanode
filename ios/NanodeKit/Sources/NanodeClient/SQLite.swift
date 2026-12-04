import Foundation
import SQLite3

/// A thin wrapper over the system SQLite. Not thread-safe by itself: the
/// ``Store`` holds the lock around every use.
final class SQLiteDatabase {
    private(set) var handle: OpaquePointer?
    private var statements: [String: OpaquePointer] = [:]

    private static let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)

    init(path: String) throws {
        var flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX
        #if os(iOS)
            // Complete until first user authentication: readable for a
            // reconnect in the background, not before the first unlock.
            flags |= SQLITE_OPEN_FILEPROTECTION_COMPLETEUNTILFIRSTUSERAUTHENTICATION
        #endif
        var db: OpaquePointer?
        let rc = sqlite3_open_v2(path, &db, flags, nil)
        guard rc == SQLITE_OK, let db else {
            let message = db.map { String(cString: sqlite3_errmsg($0)) } ?? "cannot open"
            if let db { sqlite3_close_v2(db) }
            throw StoreError.sqlite(code: rc, message: message)
        }
        handle = db
        sqlite3_busy_timeout(db, 5000)
    }

    deinit { close() }

    func close() {
        for (_, statement) in statements { sqlite3_finalize(statement) }
        statements.removeAll()
        if let handle { sqlite3_close_v2(handle) }
        handle = nil
    }

    private func check(_ rc: Int32) throws {
        guard rc == SQLITE_OK || rc == SQLITE_DONE || rc == SQLITE_ROW else { throw failure(rc) }
    }

    private func failure(_ rc: Int32) -> StoreError {
        let message = handle.map { String(cString: sqlite3_errmsg($0)) } ?? "closed"
        return .sqlite(code: rc, message: message)
    }

    func exec(_ sql: String) throws {
        guard let handle else { throw StoreError.closed }
        try check(sqlite3_exec(handle, sql, nil, nil, nil))
    }

    /// The values a statement binds, by position.
    enum Value {
        case int(Int64)
        case text(String)
        case null
    }

    /// One row of a result, read by column.
    struct Row {
        fileprivate let statement: OpaquePointer

        func int(_ i: Int32) -> Int64? {
            sqlite3_column_type(statement, i) == SQLITE_NULL ? nil : sqlite3_column_int64(statement, i)
        }

        func text(_ i: Int32) -> String? {
            guard let p = sqlite3_column_text(statement, i) else { return nil }
            return String(cString: p)
        }
    }

    private func prepared(_ sql: String) throws -> OpaquePointer {
        guard let handle else { throw StoreError.closed }
        if let s = statements[sql] {
            sqlite3_reset(s)
            sqlite3_clear_bindings(s)
            return s
        }
        var s: OpaquePointer?
        try check(sqlite3_prepare_v2(handle, sql, -1, &s, nil))
        guard let s else { throw failure(SQLITE_ERROR) }
        statements[sql] = s
        return s
    }

    private func bind(_ s: OpaquePointer, _ values: [Value]) throws {
        for (i, v) in values.enumerated() {
            let index = Int32(i + 1)
            switch v {
            case .int(let n): try check(sqlite3_bind_int64(s, index, n))
            case .text(let t): try check(sqlite3_bind_text(s, index, t, -1, Self.transient))
            case .null: try check(sqlite3_bind_null(s, index))
            }
        }
    }

    /// Run a statement that returns no rows; the number of rows changed.
    @discardableResult
    func run(_ sql: String, _ values: [Value] = []) throws -> Int {
        let s = try prepared(sql)
        defer { sqlite3_reset(s) }
        try bind(s, values)
        let rc = sqlite3_step(s)
        guard rc == SQLITE_DONE || rc == SQLITE_ROW else { throw failure(rc) }
        return Int(sqlite3_changes(handle))
    }

    /// Run a query; `body` is called for each row.
    func query(_ sql: String, _ values: [Value] = [], _ body: (Row) throws -> Void) throws {
        let s = try prepared(sql)
        defer { sqlite3_reset(s) }
        try bind(s, values)
        while true {
            let rc = sqlite3_step(s)
            if rc == SQLITE_DONE { return }
            guard rc == SQLITE_ROW else { throw failure(rc) }
            try body(Row(statement: s))
        }
    }

    /// `body` in one transaction: all of it or none of it.
    func transaction<T>(_ body: () throws -> T) throws -> T {
        try exec("BEGIN IMMEDIATE")
        do {
            let result = try body()
            try exec("COMMIT")
            return result
        } catch {
            try? exec("ROLLBACK")
            throw error
        }
    }
}
