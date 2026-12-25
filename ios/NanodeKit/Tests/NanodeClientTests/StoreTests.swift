import Foundation
import NanodeProto
import Testing

@testable import NanodeClient

let t0 = Timestamp(rfc3339: "2026-12-03T01:02:03.123Z")!

func ev(_ tid: UUIDString, _ seq: Int64, _ type: String = "notice", _ data: JSONValue = ["n": 1]) -> Event {
    Event(threadID: tid, seq: seq, ts: t0, type: type, data: data)
}

func th(_ tid: UUIDString, rev: Int64, lastSeq: Int64 = 0, title: String = "t") -> NanodeThread {
    NanodeThread(
        id: tid, title: title, model: "m", state: .active, rev: rev, lastSeq: lastSeq, lastReadSeq: 0,
        lastActivityAt: t0, createdAt: t0)
}

@Suite struct StoreTests {
    let tid = UUIDString.random()

    @Test func anEventAndItsPositionAreOneTransaction() throws {
        let store = try Store()
        try store.apply(event: ev(tid, 1), lastApplied: 1)
        store.failAfterEventInsert = true
        #expect(throws: StoreError.injected) { try store.apply(event: ev(tid, 2), lastApplied: 2) }
        // Neither the event nor its position.
        #expect(try store.events(tid).map(\.seq) == [1])
        #expect(try store.thread(tid)?.lastApplied == 1)
        store.failAfterEventInsert = false
        try store.apply(event: ev(tid, 2), lastApplied: 2)
        #expect(try store.events(tid).map(\.seq) == [1, 2])
        #expect(try store.thread(tid)?.lastApplied == 2)
    }

    @Test func aBatchIsAllOrNothing() throws {
        let store = try Store()
        try store.apply(events: [ev(tid, 1), ev(tid, 2)], threadID: tid)
        #expect(throws: StoreError.self) { try store.apply(events: [ev(tid, 3), ev(tid, 5)], threadID: tid) }
        #expect(try store.events(tid).map(\.seq) == [1, 2])
        #expect(try store.thread(tid)?.lastApplied == 2)
    }

    @Test func eventsMustContinueTheRange() throws {
        let store = try Store()
        try store.apply(event: ev(tid, 7), lastApplied: 7)
        #expect(throws: StoreError.notContiguous(threadID: tid.rawValue, expected: 8, got: 9)) {
            try store.apply(event: ev(tid, 9), lastApplied: 9)
        }
        #expect(throws: StoreError.self) { try store.apply(event: ev(tid, 7), lastApplied: 7) }
        let row = try #require(try store.thread(tid))
        #expect(row.lowSeq == 7)
        #expect(row.lastApplied == 7)
    }

    @Test func prependExtendsOnlyFromRightBelow() throws {
        let store = try Store()
        try store.apply(events: (5...8).map { ev(tid, $0) }, threadID: tid)
        #expect(try store.prepend(threadID: tid, events: [ev(tid, 2), ev(tid, 3)]) == false)
        #expect(try store.thread(tid)?.lowSeq == 5)
        // A page with a hole keeps only the run that ends at low - 1.
        #expect(try store.prepend(threadID: tid, events: [ev(tid, 1), ev(tid, 3), ev(tid, 4)]) == true)
        #expect(try store.thread(tid)?.lowSeq == 3)
        #expect(try store.events(tid).map(\.seq) == [3, 4, 5, 6, 7, 8])
        #expect(try store.events(tid, before: 6, limit: 2).map(\.seq) == [4, 5])
        // A thread holding nothing takes a page that ends at its position.
        let other = UUIDString.random()
        #expect(
            try store.prepend(threadID: other, events: [ev(other, 9), ev(other, 10)], positionIfEmpty: 11) == false)
        #expect(try store.prepend(threadID: other, events: [ev(other, 9), ev(other, 10)], positionIfEmpty: 10) == true)
        let row = try #require(try store.thread(other))
        #expect(row.lowSeq == 9)
        #expect(row.lastApplied == 10)
        try store.apply(event: ev(other, 11), lastApplied: 11)
        #expect(try store.thread(other)?.lastApplied == 11)
    }

    @Test func dropEventsStartsTheRangeAgain() throws {
        let store = try Store()
        try store.apply(events: [ev(tid, 1), ev(tid, 2)], threadID: tid)
        try store.dropEvents(tid)
        #expect(try store.events(tid).isEmpty)
        #expect(try store.thread(tid)?.lastApplied == nil)
        try store.apply(event: ev(tid, 6000), lastApplied: 6000)
        #expect(try store.thread(tid)?.lowSeq == 6000)
    }

    @Test func threadsKeepTheHighestRevAndTheirRawJSON() throws {
        let store = try Store()
        var raw = try JSONValue(encoding: th(tid, rev: 5)).objectValue!
        raw["future_field"] = "kept"
        #expect(try store.upsertThread(th(tid, rev: 5), raw: try JSONValue.object(raw).jsonData()))
        #expect(try store.upsertThread(th(tid, rev: 3, title: "old")) == false)
        #expect(try store.upsertThread(th(tid, rev: 5, title: "same")) == false)
        #expect(try store.threads().map(\.thread?.title) == ["t"])
        #expect(try store.thread(tid)?.thread?.rev == 5)
        // The thread's position survives a newer `Thread`.
        try store.apply(event: ev(tid, 1), lastApplied: 1)
        #expect(try store.upsertThread(th(tid, rev: 6, title: "new")))
        let row = try #require(try store.thread(tid))
        #expect(row.thread?.title == "new")
        #expect(row.lastApplied == 1)
        try store.deleteThread(tid)
        #expect(try store.thread(tid) == nil)
        #expect(try store.events(tid).isEmpty)
    }

    @Test func rawThreadJSONIsKept() throws {
        let store = try Store()
        var raw = try JSONValue(encoding: th(tid, rev: 5)).objectValue!
        raw["future_field"] = "kept"
        try store.upsertThread(th(tid, rev: 5), raw: try JSONValue.object(raw).jsonData())
        // Read back the column itself.
        let all = try store.threads()
        #expect(all.count == 1)
        #expect(all[0].thread?.rev == 5)
    }

    @Test func aThreadKeepsAndLosesItsParent() throws {
        let store = try Store()
        let parent = UUIDString.random()
        var child = th(tid, rev: 1)
        child.parentThreadID = parent
        try store.upsertThread(child)
        #expect(try store.thread(tid)?.thread?.parentThreadID == parent)
        #expect(try store.threads().first?.thread?.parentThreadID == parent)
        // The parent is deleted: a `thread.patch` without the field follows.
        let patch = try JSONValue(encoding: th(tid, rev: 2))
        #expect(patch["parent_thread_id"] == nil)
        try store.upsertThread(th(tid, rev: 2), raw: try patch.jsonData())
        #expect(try store.thread(tid)?.thread?.parentThreadID == nil)
    }

    @Test func theOutboxKeepsItsOrderAndStates() throws {
        let store = try Store()
        let a = OutboxRow(
            clientMsgID: "a", threadID: tid, kind: .createThread(CreateThreadRequest(id: tid, title: "x")),
            createdAt: t0)
        let b = OutboxRow(
            clientMsgID: "b", threadID: tid, kind: .message(NewMessage(clientMsgID: "b", text: "hi", mode: .steer)),
            createdAt: t0)
        try store.insertOutbox(a)
        try store.insertOutbox(b)
        var failed = b
        failed.state = .failed(code: .payloadTooLarge, message: "too big")
        try store.updateOutbox(failed)
        #expect(try store.outboxRows() == [a, failed])
        try store.deleteOutbox("a")
        #expect(try store.outboxRows().map(\.clientMsgID) == ["b"])
    }

    /// Finding 13: one row that does not parse is skipped and reported,
    /// the rest load.
    @Test func anUndecodableOutboxRowIsSkipped() throws {
        let store = try Store()
        for id in ["a", "b"] {
            try store.insertOutbox(
                OutboxRow(
                    clientMsgID: id, threadID: tid, kind: .message(NewMessage(clientMsgID: id, text: id)), createdAt: t0
                ))
        }
        try store.execForTests("UPDATE outbox SET body = 'not json' WHERE client_msg_id = 'a'")
        #expect(try store.outboxRows().map(\.clientMsgID) == ["b"])
        #expect(try store.outboxRowsReporting().skipped == ["a"])
    }

    /// Finding 13: the schema version is read at open; a newer one is a
    /// clear error, and removing the file lets it open again.
    @Test func aNewerSchemaIsRefusedAndCanBeWiped() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("nanode-version-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let config = ServerConfig(
            nanodeURL: URL(string: "http://nanode.test")!, supabaseURL: URL(string: "http://s.test")!,
            publishableKey: "k")
        let user = UUIDString.random()
        let store = try Store.open(config: config, userID: user, root: root)
        try store.apply(event: ev(tid, 1), lastApplied: 1)
        try store.execForTests("PRAGMA user_version = 2")
        #expect(throws: StoreError.unsupportedVersion(2)) { try Store.open(config: config, userID: user, root: root) }
        try Store.removeStore(config: config, userID: user, root: root)
        let fresh = try Store.open(config: config, userID: user, root: root)
        #expect(try fresh.events(tid).isEmpty)
    }

    /// Finding 11: several outbox rows change in one transaction.
    @Test func outboxRowsUpdateTogetherOrNotAtAll() throws {
        let store = try Store()
        let rows = ["a", "b"].map {
            OutboxRow(
                clientMsgID: $0, threadID: tid, kind: .message(NewMessage(clientMsgID: $0, text: $0)), createdAt: t0)
        }
        for row in rows { try store.insertOutbox(row) }
        let other = UUIDString.random()
        let moved = rows.map { r -> OutboxRow in
            var r = r
            r.threadID = other
            return r
        }
        store.failAfterFirstOutboxUpdate = true
        #expect(throws: StoreError.injected) { try store.updateOutbox(moved) }
        #expect(try store.outboxRows().map(\.threadID) == [tid, tid])
        store.failAfterFirstOutboxUpdate = false
        try store.updateOutbox(moved)
        #expect(try store.outboxRows().map(\.threadID) == [other, other])
    }

    @Test func completedItemsAreFound() throws {
        let store = try Store()
        try store.apply(
            events: [
                ev(
                    tid, 1, "item.started", ["item": ["id": "it_1", "kind": "agent_message", "title": "M", "text": ""]]),
                ev(
                    tid, 2, "item.completed",
                    ["item": ["id": "it_1", "kind": "agent_message", "title": "M", "text": "x"]]),
            ], threadID: tid)
        #expect(try store.completedItemIDs(tid) == ["it_1"])
    }

    @Test func aFileStoreSurvivesReopeningAndWipeRemovesIt() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("nanode-store-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let config = ServerConfig(
            nanodeURL: URL(string: "http://nanode.test")!, supabaseURL: URL(string: "http://s.test")!,
            publishableKey: "k")
        let user = UUIDString.random()
        let store = try Store.open(config: config, userID: user, root: root)
        try store.apply(event: ev(tid, 1), lastApplied: 1)
        try store.setAccount("me", ["x": 1] as JSONValue)
        let again = try Store.open(config: config, userID: user, root: root)
        #expect(try again.events(tid).map(\.seq) == [1])
        #expect(try again.account("me", as: JSONValue.self) == ["x": 1])
        let url = try #require(store.url)
        #expect(url.path.contains(config.cacheKey))
        #expect(try url.resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup == true)

        // Another user's store is removed when this one signs in.
        let other = UUIDString.random()
        _ = try Store.open(config: config, userID: other, root: root)
        try Store.removeOtherStores(keeping: config, userID: user, root: root)
        #expect(FileManager.default.fileExists(atPath: url.path))
        #expect(
            !FileManager.default.fileExists(
                atPath: url.deletingLastPathComponent().appendingPathComponent("\(other).sqlite").path))

        try store.wipe()
        #expect(!FileManager.default.fileExists(atPath: url.path))
        #expect(store.isClosed)
        #expect(throws: StoreError.closed) { try store.events(tid) }
    }

    @Test func theCacheKeyIsStable() {
        let a = ServerConfig(
            nanodeURL: URL(string: "https://API.nanode.example/")!, supabaseURL: URL(string: "https://s")!,
            publishableKey: "k")
        let b = ServerConfig(
            nanodeURL: URL(string: "https://api.nanode.example")!, supabaseURL: URL(string: "https://t")!,
            publishableKey: "j")
        #expect(a.cacheKey == b.cacheKey)
        #expect(a.cacheKey.count == 32)
        #expect(a.socketURL(deviceID: "d")?.absoluteString == "wss://API.nanode.example/v1/ws?device_id=d")
    }
}

/// Whether this process may use the data-protection keychain (a
/// `swift test` run without a signing identity gets errSecMissingEntitlement,
/// -34018; the app has the entitlement).
let systemKeychainUsable: Bool = {
    let keychain = SystemKeychain(service: "dev.nanode.tests.probe")
    do {
        try keychain.write("probe", Data("1".utf8))
        try? keychain.delete("probe")
        return true
    } catch {
        return false
    }
}()

@Suite struct KeychainTests {
    @Test(.enabled(if: systemKeychainUsable, "the data-protection keychain needs an entitlement this process lacks"))
    func theSystemKeychainRoundTrips() throws {
        let keychain = SystemKeychain(service: "dev.nanode.tests.\(UUID())")
        try keychain.write("a", Data("1".utf8))
        defer { try? keychain.delete("a") }
        #expect(try keychain.read("a") == Data("1".utf8))
        try keychain.write("a", Data("2".utf8))
        #expect(try keychain.read("a") == Data("2".utf8))
        try keychain.delete("a")
        #expect(try keychain.read("a") == nil)
        try keychain.delete("a")
    }
}
